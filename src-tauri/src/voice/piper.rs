//! Local Piper TTS binary/model resolution and raw-PCM streaming synthesizer.

use crate::settings::AppSettings;
use regex::Regex;
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        LazyLock, Mutex,
    },
};

pub const DEFAULT_PIPER_SAMPLE_RATE: u32 = 22_050;
const READ_CHUNK_BYTES: usize = 8192;

#[derive(Clone, Debug)]
pub struct PcmChunk {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PiperConfig {
    pub binary: PathBuf,
    pub model: PathBuf,
    pub sample_rate: u32,
    pub length_scale: f32,
    pub volume: f32,
}

/// Cooperative + OS-level cancellation token for an in-flight synthesis subprocess.
#[derive(Default)]
pub struct CancelToken {
    cancelled: AtomicBool,
    child_pid: Mutex<Option<u32>>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub fn set_pid(&self, pid: Option<u32>) {
        let mut guard = self.child_pid.lock().unwrap_or_else(|e| e.into_inner());
        *guard = pid;
        if let Some(pid) = pid {
            if self.is_cancelled() {
                terminate_pid(pid);
            }
        }
    }

    /// Immediately marks the token cancelled and terminates any running child process.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        let pid = *self.child_pid.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pid) = pid {
            terminate_pid(pid);
        }
    }
}

#[cfg(unix)]
fn terminate_pid(pid: u32) {
    if let Ok(pid_i32) = i32::try_from(pid) {
        if pid_i32 > 0 {
            // SAFETY: pid_i32 is a positive PID owned by this process's spawned child.
            unsafe {
                libc::kill(pid_i32, libc::SIGKILL);
            }
        }
    }
}

#[cfg(not(unix))]
fn terminate_pid(_pid: u32) {}

pub trait SpeechSynthesizer: Send + Sync {
    fn synthesize_sentence(
        &self,
        text: &str,
        cancel: &CancelToken,
        on_chunk: &mut dyn FnMut(PcmChunk) -> bool,
    ) -> Result<(), String>;
}

pub struct PiperSynthesizer {
    config: PiperConfig,
}

impl PiperSynthesizer {
    pub fn new(config: PiperConfig) -> Self {
        Self { config }
    }
}

impl SpeechSynthesizer for PiperSynthesizer {
    fn synthesize_sentence(
        &self,
        text: &str,
        cancel: &CancelToken,
        on_chunk: &mut dyn FnMut(PcmChunk) -> bool,
    ) -> Result<(), String> {
        if cancel.is_cancelled() {
            return Ok(());
        }

        let mut command = Command::new(&self.config.binary);
        command
            .arg("-m")
            .arg(&self.config.model)
            .arg("--output-raw")
            .arg("--length-scale")
            .arg(format!("{:.3}", self.config.length_scale))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = command.spawn().map_err(|error| {
            format!(
                "Failed to spawn piper binary '{}': {error}",
                self.config.binary.display()
            )
        })?;
        cancel.set_pid(Some(child.id()));

        let write_result = if let Some(mut stdin) = child.stdin.take() {
            let payload = format!("{text}\n");
            let res = stdin.write_all(payload.as_bytes());
            drop(stdin);
            res
        } else {
            Ok(())
        };

        if let Err(error) = write_result {
            let _ = child.kill();
            let _ = child.wait();
            cancel.set_pid(None);
            if cancel.is_cancelled() {
                return Ok(());
            }
            return Err(format!("Failed to write text to piper stdin: {error}"));
        }

        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Piper stdout pipe unavailable".to_string())?;
        let mut stderr = child.stderr.take();

        let mut buf = [0u8; READ_CHUNK_BYTES];
        let mut leftover: Option<u8> = None;
        let mut read_error: Option<String> = None;

        loop {
            if cancel.is_cancelled() {
                break;
            }
            match stdout.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if cancel.is_cancelled() {
                        break;
                    }
                    let samples = decode_i16_le_pcm(&buf[..n], &mut leftover);
                    if !samples.is_empty()
                        && !on_chunk(PcmChunk {
                            samples,
                            sample_rate: self.config.sample_rate,
                        })
                    {
                        break;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    if !cancel.is_cancelled() {
                        read_error = Some(format!("Failed reading piper audio output: {error}"));
                    }
                    break;
                }
            }
        }

        drop(stdout);
        if cancel.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            cancel.set_pid(None);
            return Ok(());
        }

        let status = child
            .wait()
            .map_err(|error| format!("Failed waiting for piper process: {error}"))?;
        cancel.set_pid(None);

        if let Some(error) = read_error {
            return Err(error);
        }

        if !status.success() {
            let mut err_text = String::new();
            if let Some(mut err_pipe) = stderr.take() {
                let _ = err_pipe.read_to_string(&mut err_text);
            }
            let detail = err_text.trim();
            return Err(if detail.is_empty() {
                format!("Piper exited with status {status}")
            } else {
                format!("Piper exited with status {status}: {detail}")
            });
        }

        Ok(())
    }
}

/// Convert raw little-endian signed 16-bit PCM bytes into normalized f32 samples,
/// carrying over any trailing odd byte to the next read call.
pub fn decode_i16_le_pcm(bytes: &[u8], leftover: &mut Option<u8>) -> Vec<f32> {
    if bytes.is_empty() {
        return Vec::new();
    }

    let mut samples = Vec::with_capacity((bytes.len() + usize::from(leftover.is_some())) / 2);
    let mut slice = bytes;

    if let Some(prev) = leftover.take() {
        let sample = i16::from_le_bytes([prev, slice[0]]);
        samples.push(sample as f32 / 32768.0);
        slice = &slice[1..];
    }

    let (chunks, remainder) = slice.as_chunks::<2>();
    for &pair in chunks {
        let sample = i16::from_le_bytes(pair);
        samples.push(sample as f32 / 32768.0);
    }

    if let Some(&rem) = remainder.first() {
        *leftover = Some(rem);
    }

    samples
}

pub fn read_model_sample_rate(model_path: &Path) -> u32 {
    let json_path = PathBuf::from(format!("{}.json", model_path.display()));
    let Ok(raw) = fs::read_to_string(json_path) else {
        return DEFAULT_PIPER_SAMPLE_RATE;
    };
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return DEFAULT_PIPER_SAMPLE_RATE;
    };
    parsed
        .get("audio")
        .and_then(|audio| audio.get("sample_rate"))
        .and_then(|rate| rate.as_u64())
        .and_then(|rate| u32::try_from(rate).ok())
        .filter(|rate| (8_000..=96_000).contains(rate))
        .unwrap_or(DEFAULT_PIPER_SAMPLE_RATE)
}

pub fn find_piper_binary(configured: Option<&str>) -> Option<PathBuf> {
    if let Some(path) = configured.map(str::trim).filter(|p| !p.is_empty()) {
        let candidate = PathBuf::from(path);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        let bin_name = if cfg!(windows) { "piper.exe" } else { "piper" };
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(bin_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let mut fallbacks = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        fallbacks.push(home.join(".local/bin/piper"));
        fallbacks.push(home.join(".local/share/uv/tools/piper-tts/bin/piper"));
    }
    fallbacks.push(PathBuf::from("/opt/homebrew/bin/piper"));
    fallbacks.push(PathBuf::from("/usr/local/bin/piper"));

    fallbacks.into_iter().find(|path| path.is_file())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeechLanguage {
    Russian,
    English,
}

pub fn detect_speech_language(text: &str) -> Option<SpeechLanguage> {
    static CYRILLIC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[\p{Cyrillic}&&\p{Alphabetic}]").expect("valid Cyrillic alphabet regex")
    });
    static LATIN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[\p{Latin}&&\p{Alphabetic}]").expect("valid Latin alphabet regex")
    });

    let cyrillic = CYRILLIC.find_iter(text).count();
    let latin = LATIN.find_iter(text).count();
    match (cyrillic, latin) {
        (0, 0) => None,
        _ if cyrillic >= latin => Some(SpeechLanguage::Russian),
        _ => Some(SpeechLanguage::English),
    }
}

fn installed_piper_models(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "onnx") && path.is_file())
}

pub fn resolve_piper_model_for_text(
    piper_dir: Option<&Path>,
    configured_model: Option<&Path>,
    text: &str,
) -> Option<PathBuf> {
    let configured_model = configured_model.filter(|model| model.is_file());
    let configured_dir = configured_model.and_then(Path::parent).map(|dir| {
        if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        }
    });

    if let Some(language) = detect_speech_language(text) {
        let prefixes = match language {
            SpeechLanguage::Russian => ["ru_", "ru-"],
            SpeechLanguage::English => ["en_", "en-"],
        };
        let matches_language = |path: &Path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| prefixes.iter().any(|prefix| name.starts_with(prefix)))
        };
        if let Some(model) = configured_model.filter(|path| matches_language(path)) {
            return Some(model.to_path_buf());
        }
        if let Some(model) = [piper_dir, configured_dir]
            .into_iter()
            .flatten()
            .flat_map(installed_piper_models)
            .filter(|path| matches_language(path))
            .min()
        {
            return Some(model);
        }
    }

    configured_model
        .map(Path::to_path_buf)
        .or_else(|| piper_dir.and_then(|dir| installed_piper_models(dir).min()))
}

pub fn find_piper_model(
    app_data_dir: Option<&Path>,
    configured: Option<&str>,
    override_model: Option<&str>,
) -> Option<PathBuf> {
    let piper_dir = app_data_dir.map(|dir| dir.join("tts").join("piper"));

    let resolve_candidate = |raw: &str| -> Option<PathBuf> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let direct = PathBuf::from(trimmed);
        if direct.is_file() {
            return Some(direct);
        }
        if let Some(dir) = &piper_dir {
            let with_ext = if trimmed.ends_with(".onnx") {
                dir.join(trimmed)
            } else {
                dir.join(format!("{trimmed}.onnx"))
            };
            if with_ext.is_file() {
                return Some(with_ext);
            }
        }
        None
    };

    if let Some(override_path) = override_model {
        return resolve_candidate(override_path);
    }
    if let Some(configured_path) = configured {
        if let Some(found) = resolve_candidate(configured_path) {
            return Some(found);
        }
    }

    installed_piper_models(&piper_dir?).min()
}

pub fn resolve_piper_config(
    app_data_dir: Option<&Path>,
    settings: &AppSettings,
    override_model: Option<&str>,
    override_length_scale: Option<f32>,
) -> Result<PiperConfig, String> {
    let binary = find_piper_binary(settings.voice_tts_piper_path.as_deref()).ok_or_else(|| {
        "Local Piper binary not found. Install piper-tts (`uv tool install piper-tts`) or set voice_tts_piper_path."
            .to_string()
    })?;
    let model = find_piper_model(
        app_data_dir,
        settings.voice_tts_model_path.as_deref(),
        override_model,
    )
    .ok_or_else(|| {
        let dir_hint = app_data_dir
            .map(|d| d.join("tts/piper").display().to_string())
            .unwrap_or_else(|| "<app_data_dir>/tts/piper".to_string());
        format!(
            "No Piper .onnx voice model found. Place a voice model in '{dir_hint}' or set voice_tts_model_path."
        )
    })?;
    let sample_rate = read_model_sample_rate(&model);
    let length_scale = override_length_scale
        .unwrap_or(settings.voice_tts_length_scale)
        .clamp(0.5, 2.0);
    let volume = settings.voice_tts_volume.clamp(0.0, 2.0);

    Ok(PiperConfig {
        binary,
        model,
        sample_rate,
        length_scale,
        volume,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_the_dominant_alphabet() {
        use SpeechLanguage::{English, Russian};

        assert_eq!(detect_speech_language("Привет, ёж!"), Some(Russian));
        assert_eq!(detect_speech_language("Hello, café!"), Some(English));
        assert_eq!(detect_speech_language("Проверяем Piper"), Some(Russian));
        assert_eq!(
            detect_speech_language("Hello from London, да!"),
            Some(English)
        );
        assert_eq!(detect_speech_language("aя"), Some(Russian));
        assert_eq!(detect_speech_language("123.45!?"), None);
        assert_eq!(detect_speech_language("日本語"), None);
    }

    #[test]
    fn matches_installed_models_and_preserves_fallbacks() {
        let app_dir = tempfile::tempdir().unwrap();
        let configured_dir = tempfile::tempdir().unwrap();
        let configured = configured_dir.path().join("custom.onnx");
        let english = configured_dir.path().join("en_US-voice.onnx");
        let russian = app_dir.path().join("ru-voice.onnx");
        let other_russian = app_dir.path().join("ru_RU-voice.onnx");
        for path in [&configured, &english, &russian, &other_russian] {
            fs::write(path, b"model").unwrap();
        }
        let resolve =
            |text| resolve_piper_model_for_text(Some(app_dir.path()), Some(&configured), text);

        assert_eq!(resolve("Привет"), Some(russian.clone()));
        assert_eq!(resolve("Hello"), Some(english.clone()));
        fs::remove_file(english).unwrap();
        assert_eq!(resolve("Hello"), Some(configured.clone()));
        assert_eq!(resolve("42"), Some(configured.clone()));
        assert_eq!(
            resolve_piper_model_for_text(Some(app_dir.path()), None, "42"),
            Some(russian)
        );
    }

    #[test]
    fn prefers_configured_voice_for_its_language() {
        let dir = tempfile::tempdir().unwrap();
        let configured = dir.path().join("en_US-z.onnx");
        let earlier_english = dir.path().join("en_US-a.onnx");
        let russian = dir.path().join("ru_RU-a.onnx");
        for path in [&configured, &earlier_english, &russian] {
            fs::write(path, b"model").unwrap();
        }
        let resolve =
            |text| resolve_piper_model_for_text(Some(dir.path()), Some(&configured), text);

        assert_eq!(resolve("Hello"), Some(configured.clone()));
        assert_eq!(resolve("Привет"), Some(russian));
    }

    #[test]
    fn decode_i16_le_pcm_preserves_odd_byte_across_chunks() {
        let expected: Vec<i16> = vec![0, 16384, -16384, 32767, -32768];
        let bytes: Vec<u8> = expected.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut leftover = None;
        let mut out = Vec::new();
        out.extend(decode_i16_le_pcm(&bytes[..3], &mut leftover));
        assert!(leftover.is_some());
        out.extend(decode_i16_le_pcm(&bytes[3..], &mut leftover));
        assert!(leftover.is_none());
        assert_eq!(out.len(), expected.len());
        for (actual, exp) in out.iter().zip(expected.iter()) {
            assert!((actual - (*exp as f32 / 32768.0)).abs() < 1e-6);
        }
    }

    #[test]
    fn reads_sample_rate_from_sibling_json_or_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("ru_RU-dmitri-medium.onnx");
        fs::write(&model, b"fake").unwrap();
        assert_eq!(read_model_sample_rate(&model), DEFAULT_PIPER_SAMPLE_RATE);

        let json = dir.path().join("ru_RU-dmitri-medium.onnx.json");
        fs::write(&json, r#"{"audio":{"sample_rate":16000}}"#).unwrap();
        assert_eq!(read_model_sample_rate(&model), 16_000);
    }

    #[test]
    fn discovers_model_by_short_name_or_directory_scan() {
        let dir = tempfile::tempdir().unwrap();
        let piper_dir = dir.path().join("tts").join("piper");
        fs::create_dir_all(&piper_dir).unwrap();
        let model_a = piper_dir.join("en_US-lessac-medium.onnx");
        let model_b = piper_dir.join("ru_RU-dmitri-medium.onnx");
        fs::write(&model_a, b"a").unwrap();
        fs::write(&model_b, b"b").unwrap();

        assert_eq!(
            find_piper_model(Some(dir.path()), None, None),
            Some(model_a)
        );
        assert_eq!(
            find_piper_model(Some(dir.path()), None, Some("ru_RU-dmitri-medium")),
            Some(model_b)
        );
    }

    #[test]
    fn real_piper_streams_pcm_and_cancels_under_50ms_when_installed() {
        let Some(binary) = find_piper_binary(None) else {
            return;
        };
        let app_data = std::env::var_os("HOME")
            .map(PathBuf::from)
            .map(|h| h.join("Library/Application Support/com.pais.handy"));
        let Some(model) = find_piper_model(app_data.as_deref(), None, None) else {
            return;
        };
        let sample_rate = read_model_sample_rate(&model);
        let synth = PiperSynthesizer::new(PiperConfig {
            binary,
            model,
            sample_rate,
            length_scale: 1.0,
            volume: 1.0,
        });

        let cancel = CancelToken::new();
        let mut total_samples = 0usize;
        let mut chunk_count = 0usize;
        synth
            .synthesize_sentence(
                "Привет, проверяем потоковый синтез.",
                &cancel,
                &mut |chunk| {
                    assert_eq!(chunk.sample_rate, sample_rate);
                    total_samples += chunk.samples.len();
                    chunk_count += 1;
                    true
                },
            )
            .unwrap();
        assert!(chunk_count > 0, "expected streamed PCM chunks from Piper");
        assert!(
            total_samples > 4_000,
            "expected >4000 PCM samples, got {total_samples}"
        );

        // Prove immediate cancellation on a longer utterance completes well under 50ms.
        let cancel_mid = std::sync::Arc::new(CancelToken::new());
        let cancel_trigger = std::sync::Arc::clone(&cancel_mid);
        let started_cancel = std::sync::Arc::new(Mutex::new(None::<std::time::Instant>));
        let started_cancel_inner = std::sync::Arc::clone(&started_cancel);
        synth
            .synthesize_sentence(
                "Это достаточно длинное предложение, чтобы гарантированно успеть прервать синтез локальной модели на первом же аудио чанке без ожидания завершения.",
                &cancel_mid,
                &mut |_chunk| {
                    *started_cancel_inner.lock().unwrap() = Some(std::time::Instant::now());
                    cancel_trigger.cancel();
                    false
                },
            )
            .unwrap();
        let elapsed = started_cancel
            .lock()
            .unwrap()
            .expect("cancel callback should fire on first chunk")
            .elapsed();
        assert!(
            elapsed.as_millis() < 50,
            "Piper cancel took {:?}, expected <50ms",
            elapsed
        );
    }
}
