//! TinyASR (`dkaraush/tinyasr`) integration: metadata probing, lazy `.tzf.gz`
//! caching, word joining, candidate language selection, and batch/streaming
//! runtime wrappers.

use crate::engine_supervisor::LoadedInfo;
use crate::managers::model::canonical_language_code;
use flate2::read::GzDecoder;
use log::{info, warn};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use transcribe_cpp::{
    Capabilities, RunOptions, StreamText, StreamUpdate, TimestampKind, Transcript,
};

pub const TINYASR_ARCH: &str = "tinyasr";
pub const SUPPORT_DIR_NAME: &str = "tinyasr";
pub const CACHE_DIR_NAME: &str = ".cache";
pub const VAD_FILENAME: &str = "silero_vad.onnx";
pub const LID_FILENAME: &str = "tinylid.bin";
pub const PARA_FILENAME: &str = "tinypar.tpar";

const MAX_HEADER_ENTRIES: usize = 10_000;
const MAX_HEADER_STRING_BYTES: usize = 16_384;
const LEGACY_V2_LANGS: [&str; 9] = ["en", "ru", "uk", "es", "it", "pt", "uz", "fa", "km"];

/// Metadata extracted cheaply from the header of a `.tzf` / `.tzf.gz` model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TinyAsrMeta {
    pub languages: Vec<String>,
}

pub fn is_tinyasr_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| tinyasr_stem(name).is_some())
}

pub fn tinyasr_stem(filename: &str) -> Option<&str> {
    let stem = filename
        .strip_suffix(".tzf.gz")
        .or_else(|| filename.strip_suffix(".tzf"))?;
    (!stem.is_empty()).then_some(stem)
}

pub fn support_dir_for_model(model_path: &Path) -> PathBuf {
    model_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(SUPPORT_DIR_NAME)
}

pub fn has_tinylid(models_dir: &Path) -> bool {
    models_dir
        .join(SUPPORT_DIR_NAME)
        .join(LID_FILENAME)
        .is_file()
}

fn read_u16_le(r: &mut impl Read) -> Result<usize, String> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b)
        .map_err(|e| format!("model header truncated: {e}"))?;
    Ok(u16::from_le_bytes(b) as usize)
}

fn read_u32_le(r: &mut impl Read) -> Result<usize, String> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)
        .map_err(|e| format!("model header truncated: {e}"))?;
    Ok(u32::from_le_bytes(b) as usize)
}

fn read_i32_le(r: &mut impl Read) -> Result<i32, String> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)
        .map_err(|e| format!("model header truncated: {e}"))?;
    Ok(i32::from_le_bytes(b))
}

fn read_header_string(r: &mut impl Read) -> Result<String, String> {
    let len = read_u16_le(r)?;
    if len > MAX_HEADER_STRING_BYTES {
        return Err(format!("model header string too large: {len}"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)
        .map_err(|e| format!("model header truncated: {e}"))?;
    String::from_utf8(buf).map_err(|_| "model header contains invalid UTF-8".to_string())
}

fn parse_tzf_header(r: &mut impl Read) -> Result<TinyAsrMeta, String> {
    let mut magic = [0u8; 4];
    r.read_exact(&mut magic)
        .map_err(|e| format!("model header truncated: {e}"))?;
    let has_text_map = match &magic {
        b"TZF1" | b"TZF2" => false,
        b"TZF3" | b"TZF4" | b"TZF5" | b"TZF6" | b"TZF7" => true,
        _ => return Err("not a TinyASR model file (expected TZF1..TZF7)".to_string()),
    };

    let cfg_count = read_u32_le(r)?;
    if cfg_count > MAX_HEADER_ENTRIES {
        return Err(format!("model header cfg count too large: {cfg_count}"));
    }
    let mut cfg = BTreeMap::new();
    for _ in 0..cfg_count {
        let key = read_header_string(r)?;
        let value = read_i32_le(r)?;
        cfg.insert(key, value);
    }

    let mut text = BTreeMap::new();
    if has_text_map {
        let text_count = read_u32_le(r)?;
        if text_count > MAX_HEADER_ENTRIES {
            return Err(format!("model header text count too large: {text_count}"));
        }
        for _ in 0..text_count {
            let key = read_header_string(r)?;
            let value = read_header_string(r)?;
            text.insert(key, value);
        }
    }

    let n_langs = cfg
        .get("n_langs")
        .copied()
        .ok_or_else(|| "model header missing n_langs".to_string())?;
    if !(1..=256).contains(&n_langs) {
        return Err(format!("model header n_langs out of range: {n_langs}"));
    }
    let n_langs = n_langs as usize;

    let languages = if !has_text_map {
        if cfg.contains_key("lang.0") {
            (0..n_langs)
                .map(|k| {
                    let idx = cfg
                        .get(&format!("lang.{k}"))
                        .copied()
                        .ok_or_else(|| format!("model header missing lang.{k}"))?;
                    LEGACY_V2_LANGS
                        .get(idx as usize)
                        .map(|code| (*code).to_string())
                        .ok_or_else(|| format!("model header unknown legacy lang index: {idx}"))
                })
                .collect::<Result<Vec<_>, _>>()?
        } else {
            match n_langs {
                3 => vec!["en", "ru", "uk"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
                4 => vec!["en", "es", "it", "pt"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
                _ => return Err("model header unknown legacy language set".to_string()),
            }
        }
    } else {
        (0..n_langs)
            .map(|k| {
                text.get(&format!("lang.{k}"))
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .ok_or_else(|| format!("model header missing lang.{k}"))
            })
            .collect::<Result<Vec<_>, _>>()?
    };

    Ok(TinyAsrMeta { languages })
}

pub fn probe_tinyasr_metadata(path: &Path) -> Result<TinyAsrMeta, String> {
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "invalid model path".to_string())?;
    let file =
        File::open(path).map_err(|e| format!("cannot open model {}: {e}", path.display()))?;
    let reader = BufReader::new(file);
    if filename.ends_with(".tzf.gz") {
        let mut decoder = GzDecoder::new(reader);
        parse_tzf_header(&mut decoder)
    } else if filename.ends_with(".tzf") {
        let mut reader = reader;
        parse_tzf_header(&mut reader)
    } else {
        Err(format!("not a TinyASR model file: {filename}"))
    }
}

fn source_fingerprint(path: &Path) -> Result<String, String> {
    let meta = fs::metadata(path).map_err(|e| format!("cannot stat {}: {e}", path.display()))?;
    let modified_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Ok(format!("{}:{modified_ns}", meta.len()))
}

fn cache_paths(cache_dir: &Path, stem: &str) -> (PathBuf, PathBuf) {
    (
        cache_dir.join(format!("{stem}.tzf")),
        cache_dir.join(format!("{stem}.tzf.meta")),
    )
}

pub fn ensure_uncompressed_tzf(path: &Path, cache_dir: &Path) -> Result<PathBuf, String> {
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "invalid model path".to_string())?;
    if filename.ends_with(".tzf") {
        return Ok(path.to_path_buf());
    }
    let Some(stem) = filename.strip_suffix(".tzf.gz").filter(|s| !s.is_empty()) else {
        return Err(format!("not a TinyASR model file: {filename}"));
    };

    let (cached_path, meta_path) = cache_paths(cache_dir, stem);
    let fingerprint = source_fingerprint(path)?;
    if cached_path.is_file()
        && fs::read_to_string(&meta_path)
            .ok()
            .is_some_and(|saved| saved.trim() == fingerprint)
    {
        return Ok(cached_path);
    }

    fs::create_dir_all(cache_dir).map_err(|e| {
        format!(
            "cannot create TinyASR cache dir {}: {e}",
            cache_dir.display()
        )
    })?;
    let tmp_path = cache_dir.join(format!("{stem}.tzf.tmp.{}", std::process::id()));
    let decompress_result = (|| -> Result<(), String> {
        let src = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        let mut decoder = GzDecoder::new(BufReader::new(src));
        let dst = File::create(&tmp_path)
            .map_err(|e| format!("cannot create temp cache {}: {e}", tmp_path.display()))?;
        let mut writer = io::BufWriter::new(dst);
        io::copy(&mut decoder, &mut writer)
            .map_err(|e| format!("failed to decompress {}: {e}", path.display()))?;
        writer
            .flush()
            .map_err(|e| format!("failed to flush {}: {e}", tmp_path.display()))?;
        Ok(())
    })();
    if let Err(err) = decompress_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(e) = fs::rename(&tmp_path, &cached_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to move decompressed model to {}: {e}",
            cached_path.display()
        ));
    }
    let _ = fs::write(&meta_path, format!("{fingerprint}\n"));
    Ok(cached_path)
}

pub fn remove_cached_tzf(models_dir: &Path, filename: &str) {
    let Some(stem) = filename.strip_suffix(".tzf.gz").filter(|s| !s.is_empty()) else {
        return;
    };
    let cache_dir = models_dir.join(SUPPORT_DIR_NAME).join(CACHE_DIR_NAME);
    let (cached_path, meta_path) = cache_paths(&cache_dir, stem);
    let _ = fs::remove_file(cached_path);
    let _ = fs::remove_file(meta_path);
}

pub fn select_candidates(model_langs: &[String], requested: Option<&[String]>) -> Vec<String> {
    let Some(requested) = requested.filter(|list| !list.is_empty()) else {
        return model_langs.to_vec();
    };
    let mut selected = Vec::new();
    for req in requested {
        let req_id = canonical_language_code(&req.to_ascii_lowercase()).to_string();
        if let Some(code) = model_langs
            .iter()
            .find(|m| canonical_language_code(&m.to_ascii_lowercase()) == req_id)
        {
            if !selected.iter().any(|existing| existing == code) {
                selected.push(code.clone());
            }
        }
    }
    if selected.is_empty() {
        model_langs.to_vec()
    } else {
        selected
    }
}

pub fn join_words(words: &[tinyasr::Word]) -> String {
    let mut out = String::new();
    append_words(&mut out, words);
    out
}

pub fn append_words(target: &mut String, words: &[tinyasr::Word]) {
    for word in words {
        if word.text.is_empty() {
            continue;
        }
        let is_break = word.text == "\n" || word.text == "\n\n";
        if !is_break && !target.is_empty() && !target.ends_with('\n') && !word.join {
            target.push(' ');
        }
        target.push_str(&word.text);
    }
}

/// Minimum VAD-detected speech before running `tinylid` mid-stream (~0.8 s).
pub const LID_MIN_SPEECH_SAMPLES: usize = 12_800;
/// Fallback wall-audio length before running `tinylid` when any speech exists (~2.5 s).
pub const LID_FALLBACK_AUDIO_SAMPLES: usize = 40_000;
/// Hard cap on pre-detection buffering so noisy/silent rooms never stall live preview (~4.0 s).
pub const LID_MAX_BUFFER_SAMPLES: usize = 64_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingDecision {
    Wait,
    Detect,
    Fallback,
}

pub fn pending_buffer_decision(
    buffered_samples: usize,
    speech_samples: usize,
    is_final: bool,
) -> PendingDecision {
    if is_final {
        return PendingDecision::Detect;
    }
    if speech_samples >= LID_MIN_SPEECH_SAMPLES {
        return PendingDecision::Detect;
    }
    if buffered_samples >= LID_FALLBACK_AUDIO_SAMPLES && speech_samples > 0 {
        return PendingDecision::Detect;
    }
    if buffered_samples >= LID_MAX_BUFFER_SAMPLES {
        return PendingDecision::Fallback;
    }
    PendingDecision::Wait
}

pub fn default_candidate_language(candidates: &[String]) -> String {
    if let Some(en) = candidates
        .iter()
        .find(|code| canonical_language_code(&code.to_ascii_lowercase()) == "en")
    {
        return en.clone();
    }
    candidates
        .first()
        .cloned()
        .unwrap_or_else(|| "en".to_string())
}

const LID_VAD_STRIDE_SAMPLES: usize = 2_560; // 160 ms

fn resolve_initial_stream_language(
    model_langs: &[String],
    requested: Option<&str>,
    candidates: &[String],
    has_lid: bool,
) -> Option<String> {
    if let Some(language) = resolve_explicit_or_single_language(model_langs, requested) {
        return Some(language);
    }
    if candidates.len() == 1 {
        return Some(candidates[0].clone());
    }
    if !has_lid {
        return Some(default_candidate_language(candidates));
    }
    None
}

fn should_run_lid_vad(buffered_len: usize, last_vad_len: usize) -> bool {
    buffered_len.saturating_sub(last_vad_len) >= LID_VAD_STRIDE_SAMPLES
        || buffered_len >= LID_FALLBACK_AUDIO_SAMPLES
}

pub fn resolve_explicit_or_single_language(
    model_langs: &[String],
    requested: Option<&str>,
) -> Option<String> {
    if let Some(req) = requested
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "auto")
    {
        let req_id = canonical_language_code(&req.to_ascii_lowercase()).to_string();
        if let Some(code) = model_langs
            .iter()
            .find(|m| canonical_language_code(&m.to_ascii_lowercase()) == req_id)
        {
            return Some(code.clone());
        }
    }
    if model_langs.len() == 1 {
        return Some(model_langs[0].clone());
    }
    None
}

fn format_tentative(committed: &str, words: &[tinyasr::Word]) -> String {
    let Some(first) = words.iter().find(|w| !w.text.is_empty()) else {
        return String::new();
    };
    let joined = join_words(words);
    let is_break = first.text == "\n" || first.text == "\n\n";
    if !is_break && !committed.is_empty() && !committed.ends_with('\n') && !first.join {
        format!(" {joined}")
    } else {
        joined
    }
}

#[derive(Default)]
struct StreamTextState {
    committed: String,
    tentative: String,
    revision: i32,
    input_received_ms: i64,
    audio_committed_ms: i64,
    buffered_ms: i64,
}

impl StreamTextState {
    fn record_input(&mut self, samples: usize) {
        self.input_received_ms += (samples as i64 * 1000) / tinyasr::SAMPLE_RATE as i64;
        self.buffered_ms = (self.input_received_ms - self.audio_committed_ms).max(0);
    }

    fn apply_events(&mut self, events: Vec<tinyasr::Event>, is_final: bool) -> StreamUpdate {
        let prev_committed = self.committed.clone();
        let prev_tentative = self.tentative.clone();
        let mut saw_partial = false;
        let mut partial_words = Vec::new();
        let mut latest_committed_ms = self.audio_committed_ms;

        for event in events {
            match event {
                tinyasr::Event::Commit(words) => {
                    if let Some(last) = words.last() {
                        latest_committed_ms =
                            latest_committed_ms.max((last.end * 1000.0).round() as i64);
                    }
                    append_words(&mut self.committed, &words);
                }
                tinyasr::Event::Replace(words) => {
                    if let Some(last) = words.last() {
                        latest_committed_ms =
                            latest_committed_ms.max((last.end * 1000.0).round() as i64);
                    }
                    self.committed = join_words(&words);
                }
                tinyasr::Event::Partial { open, tail } => {
                    saw_partial = true;
                    partial_words = open;
                    partial_words.extend(tail);
                }
                tinyasr::Event::Eou { .. } => {}
            }
        }

        if is_final {
            self.tentative.clear();
            latest_committed_ms = self.input_received_ms;
        } else if saw_partial {
            self.tentative = format_tentative(&self.committed, &partial_words);
        }

        self.audio_committed_ms = latest_committed_ms.min(self.input_received_ms);
        self.buffered_ms = (self.input_received_ms - self.audio_committed_ms).max(0);

        let committed_changed = self.committed != prev_committed;
        let tentative_changed = self.tentative != prev_tentative;
        let result_changed = committed_changed || tentative_changed || is_final;
        if result_changed {
            self.revision = self.revision.saturating_add(1);
        }

        StreamUpdate {
            result_changed,
            is_final,
            revision: self.revision,
            input_received_ms: self.input_received_ms,
            audio_committed_ms: self.audio_committed_ms,
            buffered_ms: self.buffered_ms,
            committed_changed,
            tentative_changed,
        }
    }

    fn snapshot(&self) -> StreamText {
        StreamText {
            full: format!("{}{}", self.committed, self.tentative),
            committed: self.committed.clone(),
            tentative: self.tentative.clone(),
        }
    }
}

pub struct TinyAsrSession {
    models: tinyasr::Models,
    lid: Option<tinyasr::lid::Model>,
    languages: Vec<String>,
}

impl TinyAsrSession {
    pub fn load(model_path: &Path) -> Result<(Self, LoadedInfo), String> {
        let support_dir = support_dir_for_model(model_path);
        let vad_path = support_dir.join(VAD_FILENAME);
        if !vad_path.is_file() {
            return Err(format!(
                "TinyASR requires Silero VAD at {}",
                vad_path.display()
            ));
        }
        let tzf_path = ensure_uncompressed_tzf(model_path, &support_dir.join(CACHE_DIR_NAME))?;
        let mut models = tinyasr::Models::load_file(&tzf_path, &vad_path)
            .map_err(|e| format!("Failed to load TinyASR model {}: {e}", tzf_path.display()))?;
        let threads = std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 4))
            .unwrap_or(4);
        models.set_threads(threads);

        let para_path = support_dir.join(PARA_FILENAME);
        if para_path.is_file() {
            if let Err(e) = models.set_para_file(Some(&para_path)) {
                warn!(
                    "Failed to load optional tinypar model {}: {e}",
                    para_path.display()
                );
            }
        }

        let lid_path = support_dir.join(LID_FILENAME);
        let lid = if lid_path.is_file() {
            match tinyasr::lid::Model::from_file(&lid_path) {
                Ok(mut detector) => match fs::read(&vad_path) {
                    Ok(vad_bytes) => match detector.set_vad(&vad_bytes) {
                        Ok(()) => {
                            detector.set_threads(threads);
                            Some(detector)
                        }
                        Err(e) => {
                            warn!("Failed to bind Silero VAD to tinylid; disabling tinylid: {e}");
                            None
                        }
                    },
                    Err(e) => {
                        warn!("Failed to read Silero VAD for tinylid; disabling tinylid: {e}");
                        None
                    }
                },
                Err(e) => {
                    warn!("Failed to load tinylid {}: {e}", lid_path.display());
                    None
                }
            }
        } else {
            None
        };

        let languages: Vec<String> = models.langs().into_iter().map(String::from).collect();
        let supports_language_detect = languages.len() == 1 || lid.is_some();
        info!(
            "Loaded TinyASR model '{}' (langs={:?}, threads={}, tinylid={}, tinypar={})",
            model_path.display(),
            languages,
            threads,
            lid.is_some(),
            para_path.is_file()
        );

        let info = LoadedInfo {
            arch: TINYASR_ARCH.to_string(),
            variant: "int4".to_string(),
            backend: "cpu".to_string(),
            device: "CPU".to_string(),
            device_uuid: None,
            on_gpu: false,
            capabilities: Capabilities {
                native_sample_rate: tinyasr::SAMPLE_RATE as i32,
                languages: languages.clone(),
                translate_target_languages: Vec::new(),
                max_timestamp_kind: TimestampKind::Word,
                supports_language_detect,
                supports_translate: false,
                supports_streaming: true,
                supports_spec_decode: false,
                max_audio_ms: 0,
            },
            supports_initial_prompt: false,
            supports_long_form: true,
            supports_vocabulary: true,
        };

        Ok((
            Self {
                models,
                lid,
                languages,
            },
            info,
        ))
    }

    fn detect_language(&self, audio: &[f32], candidates: &[String]) -> String {
        let Some(lid) = self.lid.as_ref() else {
            return default_candidate_language(candidates);
        };
        if candidates.len() == 1 {
            return candidates[0].clone();
        }
        let refs: Vec<&str> = candidates.iter().map(String::as_str).collect();
        match lid.detect(audio, &refs) {
            Some((lang, prob)) => {
                info!(
                    "tinylid selected '{}' (p={:.2}) from {:?}",
                    lang, prob, refs
                );
                lang
            }
            None => default_candidate_language(candidates),
        }
    }

    pub fn run(
        &mut self,
        pcm: &[f32],
        options: &RunOptions,
        candidate_languages: Option<&[String]>,
    ) -> Result<Transcript, String> {
        let candidates = select_candidates(&self.languages, candidate_languages);
        let language =
            resolve_explicit_or_single_language(&self.languages, options.language.as_deref())
                .unwrap_or_else(|| self.detect_language(pcm, &candidates));

        let mut tx = tinyasr::Transcription::new(&self.models, &language, tinyasr::DEFAULT_BEAM)?;
        if !options.vocabulary.is_empty() {
            let phrases: Vec<&str> = options.vocabulary.iter().map(String::as_str).collect();
            tx.set_context_phrases(&phrases, tinyasr::DEFAULT_CONTEXT_SCORE);
        }
        tx.push(pcm);
        tx.finish();

        let mut all_words = Vec::new();
        for piece in tx {
            all_words.extend(piece);
        }
        let text = join_words(&all_words);
        Ok(Transcript {
            raw_text: text.clone(),
            text,
            language: Some(language),
            timestamp_kind: TimestampKind::Word,
            ..Default::default()
        })
    }

    pub fn stream(
        &mut self,
        options: &RunOptions,
        candidate_languages: Option<&[String]>,
    ) -> Result<TinyAsrStream<'_>, String> {
        let candidates = select_candidates(&self.languages, candidate_languages);
        let inner = match resolve_initial_stream_language(
            &self.languages,
            options.language.as_deref(),
            &candidates,
            self.lid.is_some(),
        ) {
            Some(language) => {
                let session = create_tinyasr_session(&self.models, &language, &options.vocabulary)?;
                StreamInner::Active { session, language }
            }
            None => StreamInner::PendingLid {
                buffer: Vec::new(),
                last_vad_len: 0,
                last_speech_samples: 0,
                candidates,
                vocabulary: options.vocabulary.clone(),
            },
        };

        Ok(TinyAsrStream {
            models: &self.models,
            lid: self.lid.as_ref(),
            inner,
            state: StreamTextState::default(),
        })
    }
}

fn create_tinyasr_session<'a>(
    models: &'a tinyasr::Models,
    language: &str,
    vocabulary: &[String],
) -> Result<tinyasr::Session<'a>, String> {
    let mut session = tinyasr::Session::new(models, language, tinyasr::Options::default())?;
    if !vocabulary.is_empty() {
        let phrases: Vec<&str> = vocabulary.iter().map(String::as_str).collect();
        session.set_context_phrases(&phrases, tinyasr::DEFAULT_CONTEXT_SCORE);
    }
    Ok(session)
}

enum StreamInner<'a> {
    Active {
        session: tinyasr::Session<'a>,
        language: String,
    },
    PendingLid {
        buffer: Vec<f32>,
        last_vad_len: usize,
        last_speech_samples: usize,
        candidates: Vec<String>,
        vocabulary: Vec<String>,
    },
    Reset,
}

pub struct TinyAsrStream<'a> {
    models: &'a tinyasr::Models,
    lid: Option<&'a tinyasr::lid::Model>,
    inner: StreamInner<'a>,
    state: StreamTextState,
}

impl TinyAsrStream<'_> {
    fn activate_from_pending(
        &mut self,
        decision: PendingDecision,
    ) -> Result<Vec<tinyasr::Event>, String> {
        let StreamInner::PendingLid {
            buffer,
            candidates,
            vocabulary,
            ..
        } = std::mem::replace(&mut self.inner, StreamInner::Reset)
        else {
            return Ok(Vec::new());
        };
        let language = match (decision, self.lid) {
            (PendingDecision::Detect, Some(lid)) => {
                let refs: Vec<&str> = candidates.iter().map(String::as_str).collect();
                match lid.detect(&buffer, &refs) {
                    Some((lang, prob)) => {
                        info!(
                            "tinylid (stream) selected '{}' (p={:.2}) from {:?}",
                            lang, prob, refs
                        );
                        lang
                    }
                    None => default_candidate_language(&candidates),
                }
            }
            _ => default_candidate_language(&candidates),
        };
        let mut session = create_tinyasr_session(self.models, &language, &vocabulary)?;
        let events = if buffer.is_empty() {
            Vec::new()
        } else {
            session.push(&buffer)
        };
        self.inner = StreamInner::Active { session, language };
        Ok(events)
    }

    pub fn feed(&mut self, pcm: &[f32]) -> Result<StreamUpdate, String> {
        self.state.record_input(pcm.len());
        let events = match &mut self.inner {
            StreamInner::Active { session, .. } => session.push(pcm),
            StreamInner::PendingLid {
                buffer,
                last_vad_len,
                last_speech_samples,
                ..
            } => {
                buffer.extend_from_slice(pcm);
                if should_run_lid_vad(buffer.len(), *last_vad_len) {
                    *last_vad_len = buffer.len();
                    *last_speech_samples = self
                        .lid
                        .and_then(|lid| lid.speech_ranges(buffer))
                        .map(|ranges| ranges.into_iter().map(|(s, e)| e - s).sum())
                        .unwrap_or(0);
                }
                let decision = pending_buffer_decision(buffer.len(), *last_speech_samples, false);
                if decision == PendingDecision::Wait {
                    Vec::new()
                } else {
                    self.activate_from_pending(decision)?
                }
            }
            StreamInner::Reset => return Err("TinyASR stream was reset".to_string()),
        };
        Ok(self.state.apply_events(events, false))
    }

    pub fn text(&self) -> StreamText {
        self.state.snapshot()
    }

    pub fn language(&self) -> Option<String> {
        match &self.inner {
            StreamInner::Active { language, .. } => Some(language.clone()),
            StreamInner::PendingLid { .. } | StreamInner::Reset => None,
        }
    }

    pub fn finalize(
        &mut self,
        want_language: bool,
    ) -> Result<(StreamUpdate, StreamText, Option<String>), String> {
        let mut events = Vec::new();
        if matches!(self.inner, StreamInner::PendingLid { .. }) {
            events.extend(self.activate_from_pending(PendingDecision::Detect)?);
        }
        let detected = match &mut self.inner {
            StreamInner::Active { session, language } => {
                events.extend(session.finish());
                want_language.then(|| language.clone())
            }
            StreamInner::PendingLid { .. } | StreamInner::Reset => None,
        };
        let update = self.state.apply_events(events, true);
        let text = self.state.snapshot();
        Ok((update, text, detected))
    }

    pub fn reset(&mut self) {
        self.inner = StreamInner::Reset;
        self.state = StreamTextState::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::fs;
    use std::io::Write;
    use tempfile::TempDir;

    fn word(text: &str, join: bool) -> tinyasr::Word {
        tinyasr::Word {
            text: text.to_string(),
            start: 0.0,
            end: 0.1,
            join,
        }
    }

    fn push_str(buf: &mut Vec<u8>, s: &str) {
        buf.extend_from_slice(&(s.len() as u16).to_le_bytes());
        buf.extend_from_slice(s.as_bytes());
    }

    fn make_tzf3_header(magic: &[u8; 4], langs: &[&str]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(magic);
        // cfg map: n_langs
        buf.extend_from_slice(&1u32.to_le_bytes());
        push_str(&mut buf, "n_langs");
        buf.extend_from_slice(&(langs.len() as i32).to_le_bytes());
        // text map: lang.K
        buf.extend_from_slice(&(langs.len() as u32).to_le_bytes());
        for (i, lang) in langs.iter().enumerate() {
            push_str(&mut buf, &format!("lang.{i}"));
            push_str(&mut buf, lang);
        }
        buf
    }

    fn make_tzf2_header(lang_indices: &[i32]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"TZF2");
        let count = 1 + lang_indices.len();
        buf.extend_from_slice(&(count as u32).to_le_bytes());
        push_str(&mut buf, "n_langs");
        buf.extend_from_slice(&(lang_indices.len() as i32).to_le_bytes());
        for (i, &idx) in lang_indices.iter().enumerate() {
            push_str(&mut buf, &format!("lang.{i}"));
            buf.extend_from_slice(&idx.to_le_bytes());
        }
        buf
    }

    fn gzip_bytes(bytes: &[u8]) -> Vec<u8> {
        let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(bytes).unwrap();
        enc.finish().unwrap()
    }

    fn strs(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn path_detection_matches_tzf_and_tzf_gz_only() {
        assert!(is_tinyasr_path(Path::new("/tmp/en-fa.tzf")));
        assert!(is_tinyasr_path(Path::new("/tmp/en-fa.tzf.gz")));
        assert!(!is_tinyasr_path(Path::new("/tmp/model.gguf")));
        assert!(!is_tinyasr_path(Path::new("/tmp/model.bin")));
        assert!(!is_tinyasr_path(Path::new("/tmp/model.tzf.partial")));
        assert!(!is_tinyasr_path(Path::new("/tmp/model.TZF")));
        assert!(!is_tinyasr_path(Path::new("/tmp/silero_vad.onnx")));
    }

    #[test]
    fn tinyasr_stem_strips_longest_suffix() {
        assert_eq!(tinyasr_stem("en-fa.tzf.gz"), Some("en-fa"));
        assert_eq!(tinyasr_stem("fa.tzf"), Some("fa"));
        assert_eq!(tinyasr_stem("a.bin"), None);
        assert_eq!(tinyasr_stem(".tzf"), None);
        assert_eq!(tinyasr_stem(".tzf.gz"), None);
    }

    #[test]
    fn probe_tzf3_and_gz_extracts_languages_without_reading_tensors() {
        let dir = TempDir::new().unwrap();
        let header = make_tzf3_header(b"TZF7", &["en", "fa"]);
        let tzf = dir.path().join("en-fa.tzf");
        let gz = dir.path().join("en-fa.tzf.gz");
        fs::write(&tzf, &header).unwrap();
        fs::write(&gz, gzip_bytes(&header)).unwrap();

        assert_eq!(
            probe_tinyasr_metadata(&tzf).unwrap(),
            TinyAsrMeta {
                languages: strs(&["en", "fa"]),
            }
        );
        assert_eq!(
            probe_tinyasr_metadata(&gz).unwrap(),
            TinyAsrMeta {
                languages: strs(&["en", "fa"]),
            }
        );
    }

    #[test]
    fn probe_tzf2_uses_legacy_lang_table() {
        let dir = TempDir::new().unwrap();
        let tzf = dir.path().join("legacy.tzf");
        fs::write(&tzf, make_tzf2_header(&[0, 7])).unwrap();
        assert_eq!(
            probe_tinyasr_metadata(&tzf).unwrap(),
            TinyAsrMeta {
                languages: strs(&["en", "fa"]),
            }
        );
    }

    #[test]
    fn probe_rejects_bad_magic_and_truncated_headers() {
        let dir = TempDir::new().unwrap();
        let bad = dir.path().join("bad.tzf");
        let short = dir.path().join("short.tzf");
        let bad_gz = dir.path().join("bad.tzf.gz");
        fs::write(&bad, b"NOPE1234567890").unwrap();
        fs::write(&short, b"TZF").unwrap();
        fs::write(&bad_gz, b"not gzip at all").unwrap();

        assert!(probe_tinyasr_metadata(&bad).is_err());
        assert!(probe_tinyasr_metadata(&short).is_err());
        assert!(probe_tinyasr_metadata(&bad_gz).is_err());
    }

    #[test]
    fn ensure_uncompressed_tzf_caches_refreshes_and_cleans_up() {
        let dir = TempDir::new().unwrap();
        let models_dir = dir.path();
        let cache_dir = models_dir.join(SUPPORT_DIR_NAME).join(CACHE_DIR_NAME);
        let gz = models_dir.join("en-fa.tzf.gz");
        let other = cache_dir.join("keep.tzf");

        let payload_v1 = b"TZF7-payload-v1";
        fs::write(&gz, gzip_bytes(payload_v1)).unwrap();
        let cached = ensure_uncompressed_tzf(&gz, &cache_dir).unwrap();
        assert_eq!(fs::read(&cached).unwrap(), payload_v1);
        fs::write(&other, b"keep").unwrap();

        // Calling again with unchanged source keeps cached bytes intact.
        let cached_again = ensure_uncompressed_tzf(&gz, &cache_dir).unwrap();
        assert_eq!(cached_again, cached);
        assert_eq!(fs::read(&cached_again).unwrap(), payload_v1);

        // Replacing source with new length/content refreshes cache atomically.
        let payload_v2 = b"TZF7-payload-version-two-longer";
        fs::write(&gz, gzip_bytes(payload_v2)).unwrap();
        let refreshed = ensure_uncompressed_tzf(&gz, &cache_dir).unwrap();
        assert_eq!(fs::read(&refreshed).unwrap(), payload_v2);

        // Plain .tzf returns itself without caching.
        let plain = models_dir.join("fa.tzf");
        fs::write(&plain, b"TZF7").unwrap();
        assert_eq!(ensure_uncompressed_tzf(&plain, &cache_dir).unwrap(), plain);

        // Cleanup removes only the targeted cached file.
        remove_cached_tzf(models_dir, "en-fa.tzf.gz");
        assert!(!cached.exists());
        assert!(other.exists());
    }

    #[test]
    fn select_candidates_intersects_spoken_languages_and_falls_back() {
        let pack = strs(&["en", "es", "it", "pt"]);
        assert_eq!(
            select_candidates(&pack, Some(&strs(&["en", "es", "it"]))),
            strs(&["en", "es", "it"])
        );
        assert_eq!(
            select_candidates(&pack, Some(&strs(&["EN-US", "it_IT"]))),
            strs(&["en", "it"])
        );
        assert_eq!(
            select_candidates(&pack, Some(&strs(&["ja"]))),
            strs(&["en", "es", "it", "pt"])
        );
        assert_eq!(
            select_candidates(&pack, None),
            strs(&["en", "es", "it", "pt"])
        );
        assert_eq!(
            select_candidates(&pack, Some(&[])),
            strs(&["en", "es", "it", "pt"])
        );
    }

    #[test]
    fn join_and_append_words_respect_join_flag() {
        assert_eq!(
            join_words(&[word("Hello,", false), word("world.", false)]),
            "Hello, world."
        );
        assert_eq!(
            join_words(&[word("你", false), word("好", true), word("!", true)]),
            "你好!"
        );
        assert_eq!(
            join_words(&[word("سلام", false), word("دنیا.", false)]),
            "سلام دنیا."
        );

        let mut committed = String::new();
        append_words(
            &mut committed,
            &[word("First", false), word("line.", false)],
        );
        append_words(&mut committed, &[word("Second", false), word("!", true)]);
        assert_eq!(committed, "First line. Second!");
        assert_eq!(
            join_words(&[
                word("Para", false),
                word("one.", false),
                word("\n\n", false),
                word("Para", false),
                word("two.", false),
            ]),
            "Para one.\n\nPara two."
        );
    }

    #[test]
    fn resolve_language_prefers_explicit_then_single_then_auto() {
        let multi = strs(&["en", "es", "it", "pt"]);
        assert_eq!(
            resolve_explicit_or_single_language(&multi, Some("es")),
            Some("es".to_string())
        );
        assert_eq!(
            resolve_explicit_or_single_language(&multi, Some("IT-it")),
            Some("it".to_string())
        );
        assert_eq!(resolve_explicit_or_single_language(&multi, None), None);
        assert_eq!(
            resolve_explicit_or_single_language(&multi, Some("auto")),
            None
        );

        let single = strs(&["ko"]);
        assert_eq!(
            resolve_explicit_or_single_language(&single, None),
            Some("ko".to_string())
        );
        assert_eq!(default_candidate_language(&strs(&["es", "it", "en"])), "en");
        assert_eq!(default_candidate_language(&strs(&["fa", "ku"])), "fa");
    }

    #[test]
    fn apply_events_handles_commit_partial_and_replace() {
        let mut st = StreamTextState::default();
        let u1 = st.apply_events(
            vec![tinyasr::Event::Partial {
                open: vec![word("Hello", false)],
                tail: vec![word("there", false)],
            }],
            false,
        );
        assert!(!u1.committed_changed);
        assert!(u1.tentative_changed);
        assert!(u1.result_changed);
        assert_eq!(st.snapshot().display(), "Hello there");

        let u2 = st.apply_events(
            vec![
                tinyasr::Event::Commit(vec![word("Hello", false), word("world.", false)]),
                tinyasr::Event::Partial {
                    open: vec![word("How", false)],
                    tail: vec![word("are", false)],
                },
            ],
            false,
        );
        assert!(u2.committed_changed);
        assert!(u2.tentative_changed);
        assert_eq!(st.snapshot().committed, "Hello world.");
        // Leading space on tentative so StreamText::display() = committed + tentative stays readable.
        assert_eq!(st.snapshot().tentative, " How are");
        assert_eq!(st.snapshot().display(), "Hello world. How are");

        // Final tinypar Replace overwrites committed and clears tentative.
        let u3 = st.apply_events(
            vec![tinyasr::Event::Replace(vec![
                word("Hello", false),
                word("world.\n\nHow", false),
                word("are", false),
                word("you?", false),
            ])],
            true,
        );
        assert!(u3.is_final);
        assert!(u3.committed_changed);
        assert!(u3.tentative_changed);
        assert_eq!(st.snapshot().tentative, "");
        assert_eq!(st.snapshot().full, "Hello world.\n\nHow are you?");
    }

    #[test]
    fn pending_buffer_decision_thresholds() {
        assert_eq!(
            pending_buffer_decision(8_000, 4_000, false),
            PendingDecision::Wait
        );
        assert_eq!(
            pending_buffer_decision(16_000, LID_MIN_SPEECH_SAMPLES, false),
            PendingDecision::Detect
        );
        assert_eq!(
            pending_buffer_decision(LID_FALLBACK_AUDIO_SAMPLES, 1, false),
            PendingDecision::Detect
        );
        assert_eq!(
            pending_buffer_decision(LID_FALLBACK_AUDIO_SAMPLES, 0, false),
            PendingDecision::Wait
        );
        assert_eq!(
            pending_buffer_decision(LID_MAX_BUFFER_SAMPLES, 0, false),
            PendingDecision::Fallback
        );
        assert_eq!(
            pending_buffer_decision(1_000, 200, true),
            PendingDecision::Detect
        );
    }

    #[test]
    fn probe_tzf7_with_empty_text_map_is_rejected() {
        let dir = TempDir::new().unwrap();
        let mut buf = Vec::new();
        buf.extend_from_slice(b"TZF7");
        buf.extend_from_slice(&1u32.to_le_bytes());
        push_str(&mut buf, "n_langs");
        buf.extend_from_slice(&4i32.to_le_bytes());
        // Empty text map on TZF7 must NOT fall back to legacy 4-lang table.
        buf.extend_from_slice(&0u32.to_le_bytes());
        let p = dir.path().join("corrupt-tzf7.tzf");
        fs::write(&p, buf).unwrap();
        assert!(probe_tinyasr_metadata(&p).is_err());
    }

    #[test]
    fn initial_stream_language_short_circuits_single_candidate() {
        let pack = strs(&["en", "es", "it", "pt"]);
        assert_eq!(
            resolve_initial_stream_language(&pack, None, &strs(&["es"]), true),
            Some("es".to_string())
        );
        assert_eq!(
            resolve_initial_stream_language(&pack, None, &strs(&["en", "es"]), true),
            None
        );
        assert_eq!(
            resolve_initial_stream_language(&pack, None, &strs(&["es", "it"]), false),
            Some("es".to_string())
        );
    }

    #[test]
    fn should_run_lid_vad_throttles_rescans() {
        assert!(!should_run_lid_vad(640, 0));
        assert!(should_run_lid_vad(LID_VAD_STRIDE_SAMPLES, 0));
        assert!(!should_run_lid_vad(
            LID_VAD_STRIDE_SAMPLES + 640,
            LID_VAD_STRIDE_SAMPLES
        ));
        assert!(should_run_lid_vad(
            LID_FALLBACK_AUDIO_SAMPLES,
            LID_FALLBACK_AUDIO_SAMPLES - 100
        ));
    }
}
