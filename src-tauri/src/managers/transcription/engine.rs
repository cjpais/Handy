//! The engines Handy transcribes with, behind one interface: transcribe.cpp in
//! its worker process ([`EngineSupervisor`]), and Apple Speech.
//!
//! Apple Speech has no model file, no compute device and no GPU driver to
//! isolate (macOS runs it outside Handy), so it is called from this process.
//! At most one model is loaded across both.

use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use log::warn;
use transcribe_cpp::{
    Capabilities, RunOptions, StreamOptions, StreamText, StreamUpdate, TimestampKind, Transcript,
};

use crate::engine_supervisor::{
    CancelMark, DeviceInfo, EngineError, EngineSupervisor, Finalized, LoadSpec, LoadedInfo,
    StreamHandle, StreamProgress, Unloading,
};
use crate::speech_analyzer::{SpeechAnalyzerEngine, SpeechAnalyzerStream};

/// How often a wait on Apple Speech checks for a cancel.
const CANCEL_POLL: Duration = Duration::from_millis(20);
/// How often a live stream checks Apple Speech for new text, which arrives on
/// its own time rather than in answer to a feed.
const TEXT_POLL: Duration = Duration::from_millis(100);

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
    /// downloads the files for `language`, if it doesn't have them yet;
    /// `on_progress` gets how much of that is done (0-1).
    pub(super) fn load_apple_speech(
        &self,
        language: &str,
        languages: Vec<String>,
        on_progress: &mut dyn FnMut(f64),
    ) -> Result<LoadedInfo, EngineError> {
        self.transcribe_cpp.unload().wait();
        let unloads = self.unload_apple();
        let engine =
            SpeechAnalyzerEngine::load(language, on_progress).map_err(EngineError::Failed)?;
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
    ) -> Result<LiveStream, EngineError> {
        match self.apple_engine() {
            Some(engine) => AppleStream::start(self.clone(), engine, run, on_progress)
                .map(LiveStream::AppleSpeech),
            None => self
                .transcribe_cpp
                .start_stream(run, stream, on_progress)
                .map(LiveStream::TranscribeCpp),
        }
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

/// A live stream on the loaded model; see [`StreamHandle`].
pub(super) enum LiveStream {
    TranscribeCpp(StreamHandle),
    AppleSpeech(AppleStream),
}

impl LiveStream {
    /// Whether the text is only a preview, to replace with a batch run of the
    /// recording. Apple Speech gives up accuracy to show live text early, and
    /// its batch runs are fast.
    pub(super) fn is_preview(&self) -> bool {
        matches!(self, Self::AppleSpeech(_))
    }

    pub(super) fn feed(&self, pcm: Vec<f32>) {
        match self {
            Self::TranscribeCpp(stream) => stream.feed(pcm),
            Self::AppleSpeech(stream) => stream.feed(pcm),
        }
    }

    pub(super) fn finalize(self, want_language: bool) -> Result<Option<Finalized>, EngineError> {
        match self {
            Self::TranscribeCpp(stream) => stream.finalize(want_language),
            Self::AppleSpeech(stream) => stream.finalize(),
        }
    }
}

enum AppleCommand {
    Feed(Vec<f32>),
    Finalize(mpsc::Sender<Result<Finalized, String>>),
}

/// An Apple Speech stream, run by its own thread. Dropping it ends the stream.
pub(super) struct AppleStream {
    engine: Engine,
    /// When the stream started; a later cancel stops it.
    mark: CancelMark,
    commands: mpsc::Sender<AppleCommand>,
}

impl AppleStream {
    fn start(
        engine: Engine,
        apple: Arc<SpeechAnalyzerEngine>,
        run: RunOptions,
        on_progress: impl FnMut(StreamProgress) + Send + 'static,
    ) -> Result<Self, EngineError> {
        let mark = engine.cancel_mark();
        let (commands, queue) = mpsc::channel();
        let (reply, started) = mpsc::channel();
        thread::spawn(move || match apple.start_stream(run.language.as_deref()) {
            Ok(stream) => {
                let _ = reply.send(Ok(()));
                if let Err(e) = run_apple_stream(stream, queue, on_progress) {
                    warn!("Apple Speech live transcription failed: {}", e);
                }
            }
            Err(e) => {
                let _ = reply.send(Err(e));
            }
        });
        wait_unless(|| engine.cancel_mark() != mark, &started)?;
        Ok(Self {
            engine,
            mark,
            commands,
        })
    }

    fn feed(&self, pcm: Vec<f32>) {
        let _ = self.commands.send(AppleCommand::Feed(pcm));
    }

    /// `Ok(None)` if the stream failed; fall back to batch transcription then.
    fn finalize(self) -> Result<Option<Finalized>, EngineError> {
        let (reply, answer) = mpsc::channel();
        let _ = self.commands.send(AppleCommand::Finalize(reply));
        match wait_unless(|| self.engine.cancel_mark() != self.mark, &answer) {
            Ok(finalized) => Ok(Some(finalized)),
            Err(EngineError::Cancelled) => Err(EngineError::Cancelled),
            Err(EngineError::Failed(e)) => {
                warn!("Apple Speech stream finalize failed: {}", e);
                Ok(None)
            }
        }
    }
}

/// Feed `stream` and report its text until it is finalized, or dropped by
/// its owner.
fn run_apple_stream(
    mut stream: SpeechAnalyzerStream,
    queue: mpsc::Receiver<AppleCommand>,
    mut on_progress: impl FnMut(StreamProgress),
) -> Result<(), String> {
    let mut samples = 0;
    let mut revision = 0;
    let mut feeding = Duration::ZERO;
    let mut last_poll = Instant::now();
    loop {
        match queue.recv_timeout(TEXT_POLL) {
            Ok(AppleCommand::Feed(pcm)) => {
                let started = Instant::now();
                stream.feed(&pcm)?;
                samples += pcm.len();
                feeding += started.elapsed();
            }
            Ok(AppleCommand::Finalize(reply)) => {
                let started = Instant::now();
                let _ = reply.send(stream.finish().map(|text| Finalized {
                    update: StreamUpdate {
                        is_final: true,
                        ..stream_update(samples, revision)
                    },
                    text: StreamText {
                        full: text.clone(),
                        committed: text,
                        tentative: String::new(),
                    },
                    language: None,
                    elapsed: started.elapsed(),
                }));
                return Ok(());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        }
        if last_poll.elapsed() < TEXT_POLL {
            continue;
        }
        last_poll = Instant::now();
        let snapshot = stream.snapshot()?;
        if snapshot.revision != revision {
            revision = snapshot.revision;
            on_progress(StreamProgress {
                update: stream_update(samples, revision),
                text: Some(StreamText {
                    full: format!("{}{}", snapshot.committed, snapshot.tentative),
                    committed: snapshot.committed,
                    tentative: snapshot.tentative,
                }),
                elapsed: std::mem::take(&mut feeding),
            });
        }
    }
}

fn stream_update(samples: usize, revision: u64) -> StreamUpdate {
    StreamUpdate {
        result_changed: true,
        revision: revision as i32,
        input_received_ms: (samples / 16) as i64,
        ..StreamUpdate::default()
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
    wait_unless(cancelled, &answer)
}

/// Wait for `answer`, giving up on it once `cancelled`.
fn wait_unless<T>(
    cancelled: impl Fn() -> bool,
    answer: &mpsc::Receiver<Result<T, String>>,
) -> Result<T, EngineError> {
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

/// End-to-end checks against the real Apple Speech, so they need macOS 26 on
/// Apple Silicon. macOS downloads the language first if it isn't installed.
/// Run with:
/// `HANDY_TEST_WAV=<16 kHz mono wav of speech> HANDY_TEST_LANGUAGE=<its language>
///  cargo test --lib apple_speech_tests -- --ignored --nocapture --test-threads=1`
#[cfg(test)]
mod apple_speech_tests {
    use super::*;

    fn env(name: &str) -> String {
        std::env::var(name).unwrap_or_else(|_| panic!("set {name}"))
    }

    fn test_pcm() -> Vec<f32> {
        crate::audio_toolkit::read_wav_samples(env("HANDY_TEST_WAV")).expect("read wav")
    }

    fn loaded_engine() -> Engine {
        let engine = Engine::new(false);
        let language = env("HANDY_TEST_LANGUAGE");
        engine
            .load_apple_speech(&language, vec![language.clone()], &mut |_| {})
            .unwrap();
        engine
    }

    fn transcribe(engine: &Engine, pcm: Vec<f32>) -> Result<Transcript, EngineError> {
        engine.transcribe_since(engine.cancel_mark(), pcm, RunOptions::default())
    }

    fn start_stream(
        engine: &Engine,
        on_progress: impl FnMut(StreamProgress) + Send + 'static,
    ) -> LiveStream {
        engine
            .start_stream(RunOptions::default(), StreamOptions::default(), on_progress)
            .unwrap()
    }

    /// Finalize on another thread, so a call that never returns fails the test
    /// instead of hanging it.
    fn finalize(stream: LiveStream) -> Result<Option<Finalized>, EngineError> {
        let (reply, answer) = mpsc::channel();
        thread::spawn(move || {
            let _ = reply.send(stream.finalize(false));
        });
        answer
            .recv_timeout(Duration::from_secs(30))
            .expect("finalize never returned")
    }

    #[test]
    #[ignore]
    fn a_recording_is_transcribed() {
        let engine = loaded_engine();
        let text = transcribe(&engine, test_pcm()).unwrap().text;
        println!("batch: {text}");
        assert!(!text.trim().is_empty());

        engine.unload().wait();
        assert!(engine.loaded().is_none());
    }

    /// Text shows up while audio is still arriving at the speed of speech.
    #[test]
    #[ignore]
    fn live_text_arrives_before_the_end() {
        let engine = loaded_engine();
        let (progress, updates) = mpsc::channel();
        let stream = start_stream(&engine, move |update| {
            let _ = progress.send(update);
        });
        for frame in test_pcm().chunks(480) {
            stream.feed(frame.to_vec());
            thread::sleep(Duration::from_millis(30));
        }
        let live: Vec<String> = updates
            .try_iter()
            .filter_map(|update| update.text)
            .map(|text| text.full)
            .collect();
        println!("live: {live:#?}");
        assert!(live.iter().any(|text| !text.trim().is_empty()));

        assert!(stream.is_preview());
        let last = finalize(stream).unwrap().expect("the stream failed");
        println!("final: {}", last.text.full);
        assert!(last.update.is_final);
        assert!(!last.text.full.trim().is_empty());
        assert!(last.text.tentative.is_empty());
    }

    /// Apple's own finish never returns for a stream that got no audio.
    #[test]
    #[ignore]
    fn a_stream_without_audio_ends() {
        let engine = loaded_engine();
        let last = finalize(start_stream(&engine, |_| {})).unwrap();
        assert_eq!(last.expect("the stream failed").text.full, "");
        transcribe(&engine, test_pcm()).unwrap();
    }

    /// Apple Speech can't be interrupted, but a cancel stops the wait for it at
    /// once, and the next use works.
    #[test]
    #[ignore]
    fn a_cancel_returns_at_once() {
        let engine = loaded_engine();
        let pcm = test_pcm();

        // Long enough that the cancel lands while Apple Speech is working.
        let ten_minutes = pcm.repeat((600 * 16_000usize).div_ceil(pcm.len()));
        let canceller = engine.clone();
        let cancel = thread::spawn(move || {
            thread::sleep(Duration::from_millis(500));
            canceller.cancel();
            Instant::now()
        });
        let result = transcribe(&engine, ten_minutes);
        let waited = cancel.join().unwrap().elapsed();
        println!("batch returned {waited:?} after cancel()");
        assert!(matches!(result, Err(EngineError::Cancelled)));
        assert!(waited < Duration::from_secs(1));

        let stream = start_stream(&engine, |_| {});
        stream.feed(pcm.clone());
        engine.cancel();
        assert!(matches!(finalize(stream), Err(EngineError::Cancelled)));

        let text = transcribe(&engine, pcm).unwrap().text;
        assert!(!text.trim().is_empty());
    }
}
