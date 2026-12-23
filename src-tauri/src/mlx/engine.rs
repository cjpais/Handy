//! Client for the MLX Python sidecar (`scripts/mlx/mlx_engine.py`).
//!
//! One [`MlxSession`] owns one child process loaded with one model directory.
//! The wire protocol is the one the sidecar implements: a request is
//! `[u32 LE json_len][json][u32 LE pcm_len][f32 LE pcm]`, a response is
//! `[u32 LE json_len][json]`. JSON is used (not a binary format) because the
//! sidecar is Python and the payloads are small.

use serde::{Deserialize, Serialize};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use transcribe_cpp::{RunOptions, Segment, Task, TimestampKind, Transcript};

/// Refuse frames larger than this, mirroring the worker protocol's guard: a
/// garbage length must not become a gigabyte allocation.
const MAX_SECTION_BYTES: usize = 1 << 30;

/// What the sidecar reports once the model is loaded: its engine, its
/// architecture, the languages it hears and which run features it supports.
#[derive(Debug, Clone)]
pub struct MlxLoaded {
    pub engine: String,
    pub arch: String,
    pub languages: Vec<String>,
    pub supports_translate: bool,
    pub supports_language_detect: bool,
    pub supports_vocabulary: bool,
    pub supports_initial_prompt: bool,
    pub supports_long_form: bool,
}

#[derive(Debug, Serialize)]
struct TranscribeRequest<'a> {
    cmd: &'static str,
    language: Option<&'a str>,
    task: &'static str,
    prompt: Option<&'a str>,
    vocabulary: &'a [String],
    temperature: Option<f32>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct ReadyFrame {
    ok: bool,
    #[serde(default)]
    languages: Vec<String>,
    #[serde(default)]
    engine: String,
    #[serde(default)]
    arch: String,
    #[serde(default = "default_true")]
    supports_translate: bool,
    #[serde(default = "default_true")]
    supports_language_detect: bool,
    #[serde(default = "default_true")]
    supports_vocabulary: bool,
    #[serde(default = "default_true")]
    supports_initial_prompt: bool,
    #[serde(default = "default_true")]
    supports_long_form: bool,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct MlxSegment {
    #[serde(default)]
    t0_ms: i64,
    #[serde(default)]
    t1_ms: i64,
    #[serde(default)]
    text: String,
}

#[derive(Debug, Deserialize)]
struct TranscribeFrame {
    ok: bool,
    #[serde(default)]
    text: String,
    #[serde(default)]
    language: Option<String>,
    #[serde(default)]
    segments: Vec<MlxSegment>,
    #[serde(default)]
    error: Option<String>,
}

/// The live sidecar process.
struct MlxEngine {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    loaded: MlxLoaded,
}

impl Drop for MlxEngine {
    fn drop(&mut self) {
        // Ask the sidecar to stop, then make sure it does.
        let _ = self.write_frame(&ShutdownRequest { cmd: "shutdown" }, None);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Debug, Serialize)]
struct ShutdownRequest {
    cmd: &'static str,
}

impl MlxEngine {
    fn spawn(python: &Path, script: &Path, model_dir: &Path) -> Result<Self, String> {
        let mut child = Command::new(python)
            .arg(script)
            .arg("--model")
            .arg(model_dir)
            .arg("--parent-pid")
            .arg(std::process::id().to_string())
            .env("HF_HUB_OFFLINE", "1")
            .env("PYTHONUNBUFFERED", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // The sidecar logs to stderr; the worker's stderr is re-logged by
            // the supervisor (and kept for crash reports).
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| {
                format!(
                    "Failed to start the MLX engine ({}): {}",
                    python.display(),
                    e
                )
            })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "MLX engine has no stdin".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "MLX engine has no stdout".to_string())?;
        let mut engine = Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            loaded: MlxLoaded {
                engine: String::new(),
                arch: String::new(),
                languages: Vec::new(),
                supports_translate: true,
                supports_language_detect: true,
                supports_vocabulary: true,
                supports_initial_prompt: true,
                supports_long_form: true,
            },
        };
        let ready: ReadyFrame = engine
            .read_json()
            .map_err(|e| format!("MLX engine exited before the model was loaded: {e}"))?;
        if !ready.ok {
            return Err(ready
                .error
                .unwrap_or_else(|| "MLX engine failed to load the model".to_string()));
        }
        engine.loaded = MlxLoaded {
            engine: ready.engine,
            arch: ready.arch,
            languages: ready.languages,
            supports_translate: ready.supports_translate,
            supports_language_detect: ready.supports_language_detect,
            supports_vocabulary: ready.supports_vocabulary,
            supports_initial_prompt: ready.supports_initial_prompt,
            supports_long_form: ready.supports_long_form,
        };
        Ok(engine)
    }

    fn write_frame<T: Serialize>(&mut self, message: &T, pcm: Option<&[f32]>) -> io::Result<()> {
        let json = serde_json::to_vec(message).map_err(io::Error::other)?;
        if json.len() > MAX_SECTION_BYTES {
            return Err(io::Error::other("MLX request JSON too large"));
        }
        let pcm = pcm.unwrap_or(&[]);
        let pcm_len = pcm.len() * 4;
        if pcm_len > MAX_SECTION_BYTES {
            return Err(io::Error::other("MLX request audio too large"));
        }
        let mut frame = Vec::with_capacity(8 + json.len() + pcm_len);
        frame.extend_from_slice(&(json.len() as u32).to_le_bytes());
        frame.extend_from_slice(&json);
        frame.extend_from_slice(&(pcm_len as u32).to_le_bytes());
        for sample in pcm {
            frame.extend_from_slice(&sample.to_le_bytes());
        }
        self.stdin.write_all(&frame)?;
        self.stdin.flush()
    }

    fn read_json<T: for<'de> Deserialize<'de>>(&mut self) -> io::Result<T> {
        let mut len_buf = [0u8; 4];
        self.stdout.read_exact(&mut len_buf)?;
        let len = u32::from_le_bytes(len_buf) as usize;
        if len > MAX_SECTION_BYTES {
            return Err(io::Error::other(format!(
                "MLX response too large: {len} bytes"
            )));
        }
        let mut json = vec![0u8; len];
        self.stdout.read_exact(&mut json)?;
        serde_json::from_slice(&json).map_err(io::Error::other)
    }

    fn transcribe(&mut self, pcm: &[f32], options: &RunOptions) -> Result<Transcript, String> {
        let request = TranscribeRequest {
            cmd: "transcribe",
            language: options.language.as_deref(),
            task: match options.task {
                Task::Translate => "translate",
                _ => "transcribe",
            },
            prompt: options.prompt.as_deref(),
            vocabulary: &options.vocabulary,
            temperature: None,
        };
        self.write_frame(&request, Some(pcm))
            .map_err(|e| format!("MLX engine write failed: {e}"))?;
        let frame: TranscribeFrame = self
            .read_json()
            .map_err(|e| format!("MLX engine read failed: {e}"))?;
        if !frame.ok {
            return Err(frame
                .error
                .unwrap_or_else(|| "MLX transcription failed".to_string()));
        }
        let timestamp_kind = if frame.segments.is_empty() {
            TimestampKind::None
        } else {
            TimestampKind::Segment
        };
        Ok(Transcript {
            raw_text: frame.text.clone(),
            text: frame.text,
            language: frame.language,
            timestamp_kind,
            segments: frame
                .segments
                .into_iter()
                .map(|s| Segment {
                    t0_ms: s.t0_ms,
                    t1_ms: s.t1_ms,
                    text: s.text,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        })
    }
}

/// One MLX model loaded in a sidecar process. A sidecar that dies (or wedges
/// past the point of usefulness) is restarted once per request from the same
/// model directory.
pub struct MlxSession {
    python: PathBuf,
    script: PathBuf,
    model_dir: PathBuf,
    engine: Option<MlxEngine>,
}

impl MlxSession {
    /// Start the sidecar for `model_dir` and wait until the model is loaded.
    pub fn load(model_dir: &Path) -> Result<(Self, MlxLoaded), String> {
        let (python, script) = crate::mlx::engine_paths()?;
        let engine = MlxEngine::spawn(&python, &script, model_dir)?;
        let loaded = engine.loaded.clone();
        Ok((
            Self {
                python,
                script,
                model_dir: model_dir.to_path_buf(),
                engine: Some(engine),
            },
            loaded,
        ))
    }

    /// Transcribe 16 kHz mono PCM. Retries once on a fresh sidecar if the
    /// running one has died or its pipes broke.
    pub fn transcribe(&mut self, pcm: &[f32], options: &RunOptions) -> Result<Transcript, String> {
        let had_engine = self.engine.is_some();
        if self.engine.is_none() {
            let engine = MlxEngine::spawn(&self.python, &self.script, &self.model_dir)?;
            self.engine = Some(engine);
        }
        let attempt = self
            .engine
            .as_mut()
            .expect("engine was just ensured")
            .transcribe(pcm, options);
        match attempt {
            Ok(transcript) => Ok(transcript),
            Err(e) if !had_engine => Err(e),
            // A broken pipe means the sidecar is gone; a reported transcription
            // error (bad audio, model refused) is the model's answer, not a
            // dead process, so only retry when the sidecar is actually dead.
            Err(e) => {
                let dead = self
                    .engine
                    .as_mut()
                    .map(|engine| engine.child.try_wait().ok().flatten().is_some())
                    .unwrap_or(true);
                if !dead {
                    return Err(e);
                }
                self.engine = None;
                let mut engine = MlxEngine::spawn(&self.python, &self.script, &self.model_dir)?;
                let result = engine.transcribe(pcm, options);
                self.engine = Some(engine);
                result
            }
        }
    }
}
