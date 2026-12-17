use super::{Engine, LoadedInfo, Response};
use flate2::read::GzDecoder;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use tinyasr::{Event, Files, Models, Session, Transcription, Word, DEFAULT_BEAM, SAMPLE_RATE};
use transcribe_cpp::{Capabilities, StreamText, StreamUpdate, TimestampKind, Transcript};

fn unpack(input: impl Read) -> anyhow::Result<Vec<u8>> {
    // Bound expansion even for a locally replaced file.
    const LIMIT: u64 = 64 * 1024 * 1024;
    let mut bytes = Vec::new();
    GzDecoder::new(input)
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() as u64 <= LIMIT, "TinyASR file exceeds 64 MiB");
    Ok(bytes)
}

// TinyASR uses internal script and dialect codes such as sr_latn and no-Bokmål.
fn base(code: &str) -> &str {
    code.split(['-', '_']).next().unwrap_or(code)
}

pub(super) fn load(path: &Path) -> anyhow::Result<(Engine, LoadedInfo)> {
    let mut models = Models::load(Files {
        asr: &unpack(File::open(path)?)?,
        vad: &unpack(&include_bytes!("../../../silero_vad.onnx.gz")[..])?,
    })
    .map_err(anyhow::Error::msg)?;
    let mut languages: Vec<_> = models
        .langs()
        .into_iter()
        .map(|code| base(code).to_owned())
        .collect();
    languages.dedup();
    anyhow::ensure!(!languages.is_empty(), "TinyASR model has no languages");
    models.set_threads(std::thread::available_parallelism().map_or(1, |n| n.get().min(4)));
    let info = LoadedInfo {
        arch: "tinyasr".into(),
        variant: languages.join("-"),
        backend: "CPU".into(),
        device: "CPU".into(),
        device_uuid: None,
        on_gpu: false,
        capabilities: Capabilities {
            native_sample_rate: SAMPLE_RATE as i32,
            supports_language_detect: languages.len() > 1,
            languages,
            translate_target_languages: vec![],
            max_timestamp_kind: TimestampKind::None,
            supports_translate: false,
            supports_streaming: true,
            supports_spec_decode: false,
            max_audio_ms: 0,
        },
        supports_initial_prompt: false,
        // Transcription splits long input at pauses and supplies its own context.
        supports_long_form: true,
        supports_vocabulary: false,
    };
    Ok((Engine::Tiny(Box::new(models)), info))
}

fn languages<'a>(models: &'a Models, hint: Option<&str>) -> Vec<&'a str> {
    let mut allowed = models.langs();
    if let Some(language) = hint {
        allowed.retain(|code| base(code) == language);
    }
    allowed
}

fn append(text: &mut String, words: Vec<Word>, has_prefix: bool) {
    for word in words {
        if (has_prefix || !text.is_empty()) && !word.join {
            text.push(' ');
        }
        text.push_str(&word.text);
    }
}

pub(super) fn run(models: &Models, pcm: &[f32], hint: Option<&str>) -> Transcript {
    let allowed = languages(models, hint);
    let mut pieces = Transcription::new(models, pcm, &allowed, DEFAULT_BEAM);
    let mut text = String::new();
    let mut language = None;
    while let Some(words) = pieces.next() {
        if hint.is_none() && language.is_none() && !words.is_empty() {
            language = Some(base(pieces.lang()).to_owned());
        }
        append(&mut text, words, false);
    }
    Transcript {
        raw_text: text.clone(),
        text,
        language,
        timestamp_kind: TimestampKind::None,
        ..Default::default()
    }
}

pub(super) struct Live<'a> {
    session: Session<'a>,
    samples: usize,
    update: StreamUpdate,
    text: StreamText,
}

impl<'a> Live<'a> {
    pub(super) fn new(models: &'a Models, hint: Option<&str>) -> Self {
        Self {
            session: Session::new(models, &languages(models, hint), Default::default()),
            samples: 0,
            update: StreamUpdate::default(),
            text: StreamText::default(),
        }
    }

    pub(super) fn feed(&mut self, pcm: &[f32]) -> Response {
        self.samples += pcm.len();
        let events = self.session.push(pcm);
        self.apply(events, false);
        Response::Fed {
            update: self.update,
            text: self.update.result_changed.then(|| self.text.clone()),
        }
    }

    pub(super) fn finish(&mut self, want_language: bool) -> Response {
        let events = self.session.finish();
        self.apply(events, true);
        Response::Finalized {
            update: self.update,
            language: (want_language && !self.text.full.is_empty())
                .then(|| base(self.session.lang()).to_owned()),
            text: std::mem::take(&mut self.text),
        }
    }

    fn apply(&mut self, events: Vec<Event>, finalizing: bool) {
        let text = &mut self.text;
        let update = &mut self.update;
        update.input_received_ms = (self.samples * 1000 / SAMPLE_RATE as usize) as i64;
        update.is_final = finalizing;
        update.committed_changed = false;
        update.tentative_changed = false;
        for event in events {
            match event {
                Event::Commit(words) => {
                    if let Some(last) = words.last() {
                        update.audio_committed_ms = (last.end * 1000.0) as i64;
                    }
                    append(&mut text.committed, words, false);
                    update.committed_changed = true;
                }
                Event::Partial { mut open, tail } => {
                    open.extend(tail);
                    text.tentative.clear();
                    append(&mut text.tentative, open, !text.committed.is_empty());
                    update.tentative_changed = true;
                }
                Event::Replace(words) => {
                    text.committed.clear();
                    append(&mut text.committed, words, false);
                    update.committed_changed = true;
                }
                Event::Language(_) | Event::Eou { .. } => {}
            }
        }
        if finalizing {
            update.audio_committed_ms = update.input_received_ms;
            update.tentative_changed |= !text.tentative.is_empty();
            text.tentative.clear();
        }
        update.buffered_ms = (update.input_received_ms - update.audio_committed_ms).max(0);
        update.result_changed = update.committed_changed || update.tentative_changed;
        if update.result_changed {
            update.revision += 1;
            text.full = text.display();
        }
    }
}
