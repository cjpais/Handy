//! The engines Handy transcribes with, behind one interface: transcribe.cpp in
//! its worker process ([`EngineSupervisor`]), and Apple Speech.
//!
//! Apple Speech has no model file, no compute device and no GPU driver to
//! isolate (macOS runs it outside Handy), so it is called from this process.
//! At most one model is loaded across both.

use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use transcribe_cpp::{Capabilities, RunOptions, StreamOptions, TimestampKind, Transcript};

use crate::engine_supervisor::{
    CancelMark, DeviceInfo, EngineError, EngineSupervisor, LoadSpec, LoadedInfo, StreamHandle,
    StreamProgress, Unloading,
};
use crate::speech_analyzer::SpeechAnalyzerEngine;

/// How often a wait on Apple Speech checks for a cancel.
const CANCEL_POLL: Duration = Duration::from_millis(20);

#[derive(Clone)]
pub(super) struct Engine {
    transcribe_cpp: EngineSupervisor,
    apple: Arc<Mutex<AppleSpeech>>,
}

#[derive(Default)]
struct AppleSpeech {
    loaded: Option<(Arc<SpeechAnalyzerEngine>, LoadedInfo)>,
    /// Bumped by every unload, so one requested during a load still wins.
    unloads: u64,
}

impl Engine {
    pub(super) fn new(gpu_allowed: bool) -> Self {
        Self {
            transcribe_cpp: EngineSupervisor::new(gpu_allowed),
            apple: Arc::default(),
        }
    }

    /// Load a transcribe.cpp model, replacing the current one.
    pub(super) fn load(&self, spec: LoadSpec) -> Result<LoadedInfo, EngineError> {
        self.unload_apple();
        self.transcribe_cpp.load(spec)
    }

    /// Load Apple Speech, replacing the current model. Blocks while macOS
    /// downloads the files for `language`, if it doesn't have them yet.
    pub(super) fn load_apple_speech(
        &self,
        language: &str,
        languages: Vec<String>,
    ) -> Result<LoadedInfo, EngineError> {
        self.transcribe_cpp.unload().wait();
        let unloads = self.unload_apple();
        let engine = SpeechAnalyzerEngine::load(language).map_err(EngineError::Failed)?;
        let info = apple_speech_info(languages);
        let mut apple = self.apple();
        if apple.unloads == unloads {
            apple.loaded = Some((Arc::new(engine), info.clone()));
        }
        Ok(info)
    }

    /// Unload the model, without waiting; see [`EngineSupervisor::unload`].
    pub(super) fn unload(&self) -> Unloading {
        self.unload_apple();
        self.transcribe_cpp.unload()
    }

    /// The loaded model.
    pub(super) fn loaded(&self) -> Option<LoadedInfo> {
        let apple = self.apple().loaded.as_ref().map(|(_, info)| info.clone());
        apple.or_else(|| self.transcribe_cpp.loaded())
    }

    /// See [`EngineSupervisor::cancel_mark`].
    pub(super) fn cancel_mark(&self) -> CancelMark {
        self.transcribe_cpp.cancel_mark()
    }

    /// Stop the transcription in progress, and any queued behind it. Apple
    /// Speech can't be interrupted, so its result is dropped when it arrives.
    pub(super) fn cancel(&self) {
        self.transcribe_cpp.cancel();
    }

    /// Transcribe 16 kHz mono PCM, cancelled by any cancel since `mark`.
    pub(super) fn transcribe_since(
        &self,
        mark: CancelMark,
        pcm: Vec<f32>,
        run: RunOptions,
    ) -> Result<Transcript, EngineError> {
        let Some(engine) = self.apple_engine() else {
            return self.transcribe_cpp.transcribe_since(mark, pcm, run);
        };
        let text = run_cancellable(
            || self.cancel_mark() != mark,
            move || engine.transcribe(&pcm, run.language.as_deref()),
        )?;
        Ok(Transcript {
            raw_text: text.clone(),
            text,
            ..Transcript::default()
        })
    }

    /// See [`EngineSupervisor::start_stream`].
    pub(super) fn start_stream(
        &self,
        run: RunOptions,
        stream: StreamOptions,
        on_progress: impl FnMut(StreamProgress) + Send + 'static,
    ) -> Result<StreamHandle, EngineError> {
        if self.apple_engine().is_some() {
            return Err(EngineError::Failed(
                "Apple Speech has no live transcription yet".to_string(),
            ));
        }
        self.transcribe_cpp.start_stream(run, stream, on_progress)
    }

    /// See [`EngineSupervisor::retry_gpu`].
    pub(super) fn retry_gpu(&self, reason: &str) {
        self.transcribe_cpp.retry_gpu(reason);
    }

    /// See [`EngineSupervisor::devices`].
    pub(super) fn devices(&self) -> Option<Vec<DeviceInfo>> {
        self.transcribe_cpp.devices()
    }

    fn apple(&self) -> MutexGuard<'_, AppleSpeech> {
        self.apple.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn apple_engine(&self) -> Option<Arc<SpeechAnalyzerEngine>> {
        self.apple()
            .loaded
            .as_ref()
            .map(|(engine, _)| Arc::clone(engine))
    }

    /// Returns the number of unloads so far, this one included.
    fn unload_apple(&self) -> u64 {
        let mut apple = self.apple();
        apple.loaded = None;
        apple.unloads += 1;
        apple.unloads
    }
}

/// What the rest of the app asks of a loaded model, for Apple Speech.
fn apple_speech_info(languages: Vec<String>) -> LoadedInfo {
    LoadedInfo {
        arch: "apple-speech".to_string(),
        variant: String::new(),
        backend: "Apple Speech".to_string(),
        device: "system".to_string(),
        device_uuid: None,
        on_gpu: false,
        capabilities: Capabilities {
            native_sample_rate: 16_000,
            languages,
            translate_target_languages: Vec::new(),
            max_timestamp_kind: TimestampKind::None,
            supports_language_detect: false,
            supports_translate: false,
            supports_streaming: true,
            supports_spec_decode: false,
            max_audio_ms: 0,
        },
        supports_initial_prompt: false,
        supports_long_form: true,
        // SpeechTranscriber ignores contextual strings, so custom words are
        // left to fuzzy correction.
        supports_vocabulary: false,
    }
}

/// Run `work` on its own thread and wait for it, giving up on it once
/// `cancelled`.
fn run_cancellable<T: Send + 'static>(
    cancelled: impl Fn() -> bool,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, EngineError> {
    if cancelled() {
        return Err(EngineError::Cancelled);
    }
    let (reply, answer) = mpsc::channel();
    thread::spawn(move || {
        let _ = reply.send(work());
    });
    loop {
        let result = answer.recv_timeout(CANCEL_POLL);
        if cancelled() {
            return Err(EngineError::Cancelled);
        }
        match result {
            Ok(result) => return result.map_err(EngineError::Failed),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(EngineError::Failed("Apple Speech stopped".to_string()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn work_returns_its_result() {
        assert_eq!(run_cancellable(|| false, || Ok(1)).unwrap(), 1);
        assert!(matches!(
            run_cancellable(|| false, || Err::<(), _>("no".to_string())),
            Err(EngineError::Failed(e)) if e == "no"
        ));
    }

    #[test]
    fn a_cancel_stops_waiting_for_work_that_cannot_be_interrupted() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let (release, blocked) = mpsc::channel::<()>();
        let trigger = Arc::clone(&cancelled);
        let result = run_cancellable(
            || cancelled.load(Ordering::SeqCst),
            move || {
                trigger.store(true, Ordering::SeqCst);
                let _ = blocked.recv();
                Ok(())
            },
        );
        assert!(matches!(result, Err(EngineError::Cancelled)));
        drop(release);
    }

    #[test]
    fn a_cancel_since_the_mark_reaches_apple_speech() {
        let engine = Engine::new(false);
        let mark = engine.cancel_mark();
        assert!(engine.cancel_mark() == mark);
        engine.cancel();
        assert!(engine.cancel_mark() != mark);
    }
}
