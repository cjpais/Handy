use crate::audio_toolkit::chunking;
use crate::audio_toolkit::constants::WHISPER_SAMPLE_RATE;
use crate::audio_toolkit::text::collapse_repeated_sentences;
use crate::audio_toolkit::{
    apply_custom_words, detect_output_language, normalize_transcription_output,
    remove_filler_words, OutputLanguageEvidence,
};
use crate::chinese_script::{chinese_variety_for_text, convert_chinese_script};
use crate::engine_supervisor::Pcm;
use crate::engine_supervisor::{
    CancelMark, DeviceInfo, DeviceSelector, EngineError, EngineSupervisor, LoadSpec, LoadedInfo,
    Unloading,
};
use crate::language_detection::speech::speech_head;
use crate::language_detection::{
    IdentifyError, LanguageDecision, LanguageDetector, LanguageSource, Plan,
};
use crate::managers::audio::{create_smoothed_detector, AudioRecordingManager};
use crate::managers::model::ModelManager;
use crate::notices::{self, Notice, NoticeCode, NoticeSource};
use crate::overlay;
use crate::runtime::Backend as EngineContext;
use crate::settings::{
    get_settings, AppSettings, ChineseScript, ModelUnloadTimeout, OverlayStyle,
    TranscribeAcceleratorSetting,
};
use anyhow::Result;
use live::LiveSession;
use log::{debug, error, info, warn};
use policy::{batch_decode, live_decode, BatchDecode, ModelTraits};
use serde::{Deserialize, Serialize};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::watch;
use transcribe_cpp::{Backend, RunOptions, Task, Transcript};

mod chunked;
mod job;
mod live;
mod live_translate;
pub use live_translate::SpeculativeContext;
pub mod policy;

pub use job::ChunkControl;

const STREAM_PERF_LOG_INTERVAL: Duration = Duration::from_secs(5);

pub(crate) fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unknown panic".to_string()
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ModelStateEvent {
    pub event_type: String,
    pub model_id: Option<String>,
    pub model_name: Option<String>,
    pub error: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StreamWorkKind {
    Transcribing,
    Polishing,
}

/// Commands sent to the streaming worker thread. Audio frames and the finalize
/// request travel the same channel so FIFO ordering guarantees every fed frame
/// is processed before finalize runs.
enum StreamCmd {
    Feed(Vec<f32>),
    /// Flush the live decode and reply with what it decoded, or `None` if
    /// there is no usable live result (caller should fall back to batch
    /// transcription). `Err(Cancelled)` if the finalize itself was cancelled.
    /// `samples` is the whole recording's PCM, checked before trusting live text.
    Finalize {
        reply: mpsc::Sender<StreamFinalizeReply>,
        samples: Arc<Vec<f32>>,
    },
    Cancel,
}

type StreamFinalizeReply = Result<Option<RunOutcome>, EngineError>;

/// Batch at most 250 ms of already queued capture audio. Keep the first
/// command that does not fit so audio and the finalize barrier stay in FIFO order.
const MAX_FEED_SAMPLES: usize = crate::audio_toolkit::constants::WHISPER_SAMPLE_RATE as usize / 4;

fn drain_ready_frames(
    rx: &mpsc::Receiver<StreamCmd>,
    pcm: &mut Vec<f32>,
    next: &mut Option<StreamCmd>,
) -> usize {
    let mut frames = 0;
    while pcm.len() < MAX_FEED_SAMPLES {
        match rx.try_recv() {
            Ok(StreamCmd::Feed(frame)) if frame.len() <= MAX_FEED_SAMPLES - pcm.len() => {
                pcm.extend(frame);
                frames += 1;
            }
            Ok(cmd) => {
                *next = Some(cmd);
                break;
            }
            Err(_) => break,
        }
    }
    frames
}

/// Drain every already-queued `Feed` frame before checking whether to run a
/// rolling live preview, preserving any trailing `Finalize` or `Cancel` in
/// `next` so the worker stops immediately.
fn drain_all_feed_frames(
    rx: &mpsc::Receiver<StreamCmd>,
    pcm: &mut Vec<f32>,
    next: &mut Option<StreamCmd>,
) -> usize {
    let mut frames = 0;
    loop {
        match rx.try_recv() {
            Ok(StreamCmd::Feed(frame)) => {
                pcm.extend(frame);
                frames += 1;
            }
            Ok(cmd) => {
                *next = Some(cmd);
                break;
            }
            Err(_) => break,
        }
    }
    frames
}

#[cfg(test)]
mod stream_queue_tests {
    use super::*;

    #[test]
    fn draining_preserves_audio_before_finalize() {
        let (tx, rx) = mpsc::channel();
        let (reply, _) = mpsc::channel();
        tx.send(StreamCmd::Feed(vec![2.0])).unwrap();
        tx.send(StreamCmd::Feed(vec![3.0; MAX_FEED_SAMPLES]))
            .unwrap();
        tx.send(StreamCmd::Finalize {
            reply,
            samples: Arc::new(vec![0.0; MAX_FEED_SAMPLES + 2]),
        })
        .unwrap();

        let mut pcm = vec![1.0];
        let mut next = None;
        assert_eq!(drain_ready_frames(&rx, &mut pcm, &mut next), 1);
        assert_eq!(pcm, vec![1.0, 2.0]);
        let Some(StreamCmd::Feed(mut pcm)) = next.take() else {
            panic!("oversized next frame must be retained");
        };
        assert_eq!(pcm, vec![3.0; MAX_FEED_SAMPLES]);
        assert_eq!(drain_ready_frames(&rx, &mut pcm, &mut next), 0);
        pcm.clear();
        assert_eq!(drain_ready_frames(&rx, &mut pcm, &mut next), 0);
        assert!(matches!(next, Some(StreamCmd::Finalize { .. })));
    }

    #[test]
    fn draining_all_feed_frames_stops_at_finalize() {
        let (tx, rx) = mpsc::channel();
        let (reply, _) = mpsc::channel();
        tx.send(StreamCmd::Feed(vec![2.0; MAX_FEED_SAMPLES]))
            .unwrap();
        tx.send(StreamCmd::Feed(vec![3.0; MAX_FEED_SAMPLES]))
            .unwrap();
        tx.send(StreamCmd::Finalize {
            reply,
            samples: Arc::new(vec![0.0; 2 * MAX_FEED_SAMPLES + 1]),
        })
        .unwrap();

        let mut pcm = vec![1.0];
        let mut next = None;
        assert_eq!(drain_all_feed_frames(&rx, &mut pcm, &mut next), 2);
        assert_eq!(pcm.len(), 2 * MAX_FEED_SAMPLES + 1);
        assert!(matches!(next, Some(StreamCmd::Finalize { .. })));
    }

    #[test]
    fn mark_stopping_sets_flag_without_closing_route() {
        let router = StreamRouter::new();
        let (_rx, cancelled, stopping) = router.open();
        assert!(router.is_open());
        assert!(!stopping.load(Ordering::Acquire));
        assert!(!cancelled.load(Ordering::Acquire));

        router.mark_stopping();
        assert!(router.is_open());
        assert!(stopping.load(Ordering::Acquire));
        assert!(!cancelled.load(Ordering::Acquire));
    }
}

/// Routes real-time audio frames to the active streaming worker. Shared between
/// the [`TranscriptionManager`] (opens/closes the route) and the audio recorder's
/// per-frame callback (feeds frames). The recorder holds an `Arc<StreamRouter>`
/// directly, so a frame with no stream pending costs a single relaxed atomic
/// load — no engine state lookup, no mutex lock.
pub struct StreamRouter {
    /// The active streaming worker's route, present from `start_stream`
    /// until `finalize_live`/`cancel_stream`.
    route: Mutex<Option<Route>>,
    /// True while a stream is pending or active (channel is open). The audio
    /// callback checks this first to avoid the mutex lock when no stream runs.
    open: Arc<AtomicBool>,
}

/// One streaming worker's command channel.
struct Route {
    tx: mpsc::Sender<StreamCmd>,
    /// Set by `cancel_stream`, so the worker drops audio still queued ahead
    /// of the `Cancel` instead of decoding it.
    cancelled: Arc<AtomicBool>,
    /// Set by `begin_stop`, so a rolling preview worker stops starting new
    /// decodes immediately once recording stop is requested.
    stopping: Arc<AtomicBool>,
}

impl StreamRouter {
    fn new() -> Self {
        Self {
            route: Mutex::new(None),
            open: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Open a fresh command channel for a new streaming session, returning the
    /// receiver the worker should drain along with its cancel and stopping
    /// flags. Caller must ensure no prior channel is still open.
    fn open(&self) -> (mpsc::Receiver<StreamCmd>, Arc<AtomicBool>, Arc<AtomicBool>) {
        let (tx, rx) = mpsc::channel::<StreamCmd>();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stopping = Arc::new(AtomicBool::new(false));
        *self.route.lock().unwrap() = Some(Route {
            tx,
            cancelled: Arc::clone(&cancelled),
            stopping: Arc::clone(&stopping),
        });
        self.open.store(true, Ordering::Relaxed);
        (rx, cancelled, stopping)
    }

    /// Mark the active route as stopping without closing it.
    fn mark_stopping(&self) {
        if let Some(route) = self.route.lock().unwrap().as_ref() {
            route.stopping.store(true, Ordering::Release);
        }
    }

    /// Take the route out (closing the channel to new feeds), so the caller
    /// can send the final `Finalize`/`Cancel` command.
    fn take(&self) -> Option<Route> {
        self.open.store(false, Ordering::Relaxed);
        self.route.lock().unwrap().take()
    }

    /// Drop the channel and mark closed without sending a final command (used
    /// when the worker exits without a finalize/cancel handshake).
    fn clear(&self) {
        self.open.store(false, Ordering::Relaxed);
        *self.route.lock().unwrap() = None;
    }

    /// Forward a 16 kHz frame to the active streaming worker. Cheap no-op (a
    /// single relaxed atomic load) when no stream is pending.
    pub fn feed(&self, frame: &[f32]) {
        if !self.open.load(Ordering::Relaxed) || frame.is_empty() {
            return;
        }
        if let Some(route) = self.route.lock().unwrap().as_ref() {
            let _ = route.tx.send(StreamCmd::Feed(frame.to_vec()));
        }
    }

    /// Whether a stream is pending or active.
    pub fn is_open(&self) -> bool {
        self.open.load(Ordering::Relaxed)
    }
}

/// RAII guard that clears the `is_loading` flag and notifies waiters on drop.
/// Ensures the loading flag is always reset, even on early returns or panics.
pub struct LoadingGuard {
    is_loading: Arc<Mutex<bool>>,
    loading_condvar: Arc<Condvar>,
}

impl Drop for LoadingGuard {
    fn drop(&mut self) {
        // Recover from a poisoned mutex instead of panicking —
        // a panic inside Drop calls abort().
        let mut is_loading = match self.is_loading.lock() {
            Ok(g) => g,
            Err(e) => {
                warn!("Recovered poisoned is_loading mutex during LoadingGuard drop — a panic occurred earlier this session");
                e.into_inner()
            }
        };
        *is_loading = false;
        self.loading_condvar.notify_all();
    }
}

/// RAII guard that clears the streaming worker flags on any worker exit -
/// normal return, early return, or a panic that unwinds the detached worker
/// thread. Tokens prevent an older worker from clearing a newer worker's
/// state if a start/finalize race ever slips through.
struct StreamWorkerGuard {
    worker_id: u64,
    active_stream_worker: Arc<AtomicU64>,
    stream_active: Arc<AtomicBool>,
}

impl Drop for StreamWorkerGuard {
    fn drop(&mut self) {
        if self.active_stream_worker.load(Ordering::Acquire) == self.worker_id {
            self.stream_active.store(false, Ordering::Release);
        }
        let _ = self.active_stream_worker.compare_exchange(
            self.worker_id,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

#[derive(Clone)]
pub struct TranscriptionManager {
    /// The transcribe-cpp engine: owns the worker process, its model, and
    /// recovery from crashes and hangs.
    engine: EngineSupervisor,
    model_manager: Arc<ModelManager>,
    app_handle: EngineContext,
    current_model_id: Arc<Mutex<Option<String>>>,
    last_activity: Arc<AtomicU64>,
    shutdown_signal: Arc<AtomicBool>,
    watcher_handle: Arc<Mutex<Option<thread::JoinHandle<()>>>>,
    is_loading: Arc<Mutex<bool>>,
    loading_condvar: Arc<Condvar>,
    reload_model_on_next_use: Arc<AtomicBool>,
    /// Routes real-time audio frames to the active streaming worker; see
    /// [`StreamRouter`]. Shared with the audio recorder so per-frame feeds skip
    /// engine state and the manager lock.
    router: Arc<StreamRouter>,
    /// True only while a transcribe-cpp stream is actually in flight (set by
    /// the worker once the stream begins). Used for overlay/UI decisions.
    stream_active: Arc<AtomicBool>,
    /// Streaming uses three independent flags: router open = frames should
    /// route, worker active = no second worker may start, stream active = UI
    /// should show a live session.
    ///
    /// Monotonic id source for stream workers; zero means "no worker".
    next_stream_worker_id: Arc<AtomicU64>,
    /// Nonzero while a stream worker exists, even if it has not leased the engine
    /// yet. This prevents a second worker from starting after finalize/cancel
    /// closes the router but before the first worker has fully exited.
    active_stream_worker: Arc<AtomicU64>,
    dictation_model_users: Arc<Mutex<usize>>,
    /// True while a background job is queued or running. It holds the model,
    /// so one transcript is never written by two models.
    job_active: Arc<AtomicBool>,
    /// Handy's spoken-language detector, loaded in this process on first
    /// use and unloaded with the model.
    language_detector: Arc<LanguageDetector>,
    http_cancel_generation: Arc<AtomicU64>,
    http_cancel_waiters: Arc<Mutex<Vec<watch::Sender<bool>>>>,
}

/// Holds the model past microphone stop while dictation finishes decoding.
pub struct DictationModelGuard {
    users: Arc<Mutex<usize>>,
    last_activity: Arc<AtomicU64>,
}

impl Drop for DictationModelGuard {
    fn drop(&mut self) {
        let mut users = self.users.lock().unwrap_or_else(|error| error.into_inner());
        *users -= 1;
        self.last_activity
            .store(TranscriptionManager::now_ms(), Ordering::Relaxed);
    }
}

fn idle_timeout_elapsed(timeout: ModelUnloadTimeout, idle_ms: u64) -> bool {
    timeout != ModelUnloadTimeout::Immediately
        && timeout
            .to_seconds()
            .is_some_and(|seconds| idle_ms >= seconds * 1000)
}

#[cfg(test)]
mod residency_tests {
    use super::*;

    #[test]
    fn idle_expiry_honors_the_configured_timeout() {
        assert!(!idle_timeout_elapsed(ModelUnloadTimeout::Never, u64::MAX));
        assert!(!idle_timeout_elapsed(
            ModelUnloadTimeout::Immediately,
            u64::MAX
        ));
        assert!(!idle_timeout_elapsed(ModelUnloadTimeout::Sec15, 14_999));
        assert!(idle_timeout_elapsed(ModelUnloadTimeout::Sec15, 15_000));
    }

    #[test]
    fn overlapping_dictations_hold_residency_until_the_last_guard_drops() {
        let users = Arc::new(Mutex::new(2));
        let last_activity = Arc::new(AtomicU64::new(0));
        let guard = || DictationModelGuard {
            users: Arc::clone(&users),
            last_activity: Arc::clone(&last_activity),
        };
        let first = guard();
        let second = guard();
        drop(first);
        assert_eq!(*users.lock().unwrap(), 1);
        drop(second);
        assert_eq!(*users.lock().unwrap(), 0);
        assert!(last_activity.load(Ordering::Relaxed) > 0);
    }
}

impl TranscriptionManager {
    pub fn new(app_handle: &EngineContext, model_manager: Arc<ModelManager>) -> Result<Self> {
        let manager = Self {
            engine: EngineSupervisor::new(true),
            model_manager,
            app_handle: app_handle.clone(),
            current_model_id: Arc::new(Mutex::new(None)),
            last_activity: Arc::new(AtomicU64::new(Self::now_ms())),
            shutdown_signal: Arc::new(AtomicBool::new(false)),
            watcher_handle: Arc::new(Mutex::new(None)),
            is_loading: Arc::new(Mutex::new(false)),
            loading_condvar: Arc::new(Condvar::new()),
            reload_model_on_next_use: Arc::new(AtomicBool::new(false)),
            router: Arc::new(StreamRouter::new()),
            stream_active: Arc::new(AtomicBool::new(false)),
            next_stream_worker_id: Arc::new(AtomicU64::new(1)),
            active_stream_worker: Arc::new(AtomicU64::new(0)),
            dictation_model_users: Arc::new(Mutex::new(0)),
            job_active: Arc::new(AtomicBool::new(false)),
            language_detector: Arc::new(LanguageDetector::default()),
            http_cancel_generation: Arc::new(AtomicU64::new(0)),
            http_cancel_waiters: Arc::new(Mutex::new(Vec::new())),
        };

        // Start the idle watcher
        {
            let app_handle_cloned = app_handle.clone();
            let manager_cloned = manager.clone();
            let shutdown_signal = manager.shutdown_signal.clone();
            let handle = thread::spawn(move || {
                debug!("Idle watcher thread started");
                while !shutdown_signal.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_secs(10)); // Check every 10 seconds

                    // Check shutdown signal again after sleep
                    if shutdown_signal.load(Ordering::Relaxed) {
                        break;
                    }

                    let timeout = get_settings(&app_handle_cloned).model_unload_timeout;
                    let unloading = {
                        // Serialize the expiry decision with model kickoff and the
                        // handoff from recording to release-time decoding.
                        let loading = manager_cloned.is_loading.lock().unwrap();
                        let dictations = manager_cloned.dictation_model_users.lock().unwrap();
                        let is_recording = app_handle_cloned
                            .try_state::<Arc<AudioRecordingManager>>()
                            .is_some_and(|a| a.is_recording());
                        if *loading
                            || *dictations > 0
                            || is_recording
                            || manager_cloned.job_active()
                        {
                            manager_cloned.touch_activity();
                            continue;
                        }
                        let last = manager_cloned.last_activity.load(Ordering::Relaxed);
                        let idle_ms = Self::now_ms().saturating_sub(last);
                        if !idle_timeout_elapsed(timeout, idle_ms)
                            || !manager_cloned.is_model_loaded()
                        {
                            continue;
                        }
                        info!("Model idle for {}ms, unloading", idle_ms);
                        manager_cloned.begin_unload()
                    };
                    let unload_start = Instant::now();
                    unloading.wait();
                    debug!("Idle model unload finished in {:?}", unload_start.elapsed());
                }
                debug!("Idle watcher thread shutting down gracefully");
            });
            *manager.watcher_handle.lock().unwrap() = Some(handle);
        }

        Ok(manager)
    }

    pub fn is_model_loaded(&self) -> bool {
        // A transcribe-cpp model stays loaded while it is busy, so a batch
        // run or stream in progress never reads as "unloaded".
        self.engine.loaded().is_some()
    }

    /// Accelerator changes should not disturb the current transcription. Mark
    /// the cached engine stale; the next model-use path reloads it with the
    /// latest settings.
    pub fn reload_model_on_next_use(&self) {
        self.reload_model_on_next_use.store(true, Ordering::Release);
    }

    /// An explicit transcribe.cpp accelerator or GPU device change is the
    /// user's way of trying the GPU again: forget every GPU failure so far,
    /// so the next load may use (and list) the GPU.
    pub fn retry_transcribe_gpu(&self, reason: &str) {
        self.engine.retry_gpu(reason);
    }

    /// The engine gives up on a model by itself when its worker can't be
    /// restarted (e.g. the file is gone, or it crashes on CPU too). Keep the
    /// loaded model id and the UI in step, so the next use loads the model
    /// again and reports why it can't.
    fn forget_model_if_engine_dropped(&self, model_id: &str, error: &str) {
        if self.engine.loaded().is_some() {
            return;
        }
        {
            let mut current_model = self.current_model_id.lock().unwrap();
            if current_model.as_deref() != Some(model_id) {
                return;
            }
            *current_model = None;
        }
        warn!(
            "Transcription model '{}' is no longer loaded: {}",
            model_id, error
        );
        let _ = self.app_handle.emit(
            "model-state-changed",
            ModelStateEvent {
                event_type: "unloaded".to_string(),
                model_id: None,
                model_name: None,
                error: Some(error.to_string()),
            },
        );
    }

    /// Atomically check whether a model load is in progress and, if not, mark
    /// one as starting. Returns a [`LoadingGuard`] whose [`Drop`] impl will
    /// clear the flag and wake waiters. Returns `None` if a load is already in
    /// progress.
    pub fn try_start_loading(&self) -> Option<LoadingGuard> {
        let mut is_loading = self.is_loading.lock().unwrap();
        if *is_loading {
            return None;
        }
        *is_loading = true;
        Some(LoadingGuard {
            is_loading: self.is_loading.clone(),
            loading_condvar: self.loading_condvar.clone(),
        })
    }

    /// Unload the model. Returns once the transcribe-cpp worker has exited,
    /// which frees all of its memory (e.g. before its file is deleted).
    pub fn unload_model(&self) -> Result<()> {
        let unload_start = std::time::Instant::now();
        debug!("Starting to unload model");
        self.begin_unload().wait();
        debug!(
            "Model unloaded manually (took {}ms)",
            unload_start.elapsed().as_millis()
        );
        Ok(())
    }

    /// Unload the model without waiting for the transcribe-cpp worker to
    /// exit, so it never blocks the caller (e.g. the event loop) behind a
    /// transcription in progress. The model reads as unloaded at once.
    pub fn request_unload(&self) {
        drop(self.begin_unload());
    }

    /// Every state change of an unload, done now on the caller's thread: a
    /// dictation started right after sees no model and loads it again, and
    /// its load is queued behind this unload, so the unload can never affect
    /// it. Only the worker's exit is left to wait for.
    fn begin_unload(&self) -> Unloading {
        let unloading = self.engine.unload();
        self.language_detector.unload();
        {
            let mut current_model = self.current_model_id.lock().unwrap();
            *current_model = None;
        }

        // Emit unloaded event
        let _ = self.app_handle.emit(
            "model-state-changed",
            ModelStateEvent {
                event_type: "unloaded".to_string(),
                model_id: None,
                model_name: None,
                error: None,
            },
        );
        unloading
    }

    fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
    }

    /// Reset the idle timer to now.
    fn touch_activity(&self) {
        self.last_activity.store(Self::now_ms(), Ordering::Relaxed);
    }

    /// Keeps the idle watcher from unloading the model during release-time
    /// decoding. Explicit and immediate unload requests still take effect.
    pub fn hold_model_for_dictation(&self) -> DictationModelGuard {
        *self.dictation_model_users.lock().unwrap() += 1;
        DictationModelGuard {
            users: Arc::clone(&self.dictation_model_users),
            last_activity: Arc::clone(&self.last_activity),
        }
    }

    /// Unloads the model immediately if the setting is enabled and the model
    /// is loaded. Never waits for the worker to exit, so it is safe on any
    /// thread, including the event loop.
    pub fn maybe_unload_immediately(&self, context: &str) {
        // A file job keeps the model for its remaining chunks; it unloads
        // the model itself when it ends.
        if self.job_active() {
            return;
        }
        let settings = get_settings(&self.app_handle);
        if settings.model_unload_timeout == ModelUnloadTimeout::Immediately
            && self.is_model_loaded()
        {
            info!("Immediately unloading model after {}", context);
            self.request_unload();
        }
    }

    pub fn load_model(&self, model_id: &str) -> Result<()> {
        self.load_model_with_device(model_id, None)
    }

    /// Like [`load_model`](Self::load_model), but lets a caller hard-select the
    /// compute device for this one load by its transcribe-cpp device
    /// registry index (the index shown by `--list-devices`). `None` keeps the
    /// persisted accelerator setting (which may be Auto). Only affects
    /// transcribe-cpp (whisper-family) models; the selection is not persisted.
    pub fn load_model_with_device(
        &self,
        model_id: &str,
        device_index: Option<usize>,
    ) -> Result<()> {
        let load_start = std::time::Instant::now();
        debug!("Starting to load model: {}", model_id);

        // Emit loading started event
        let _ = self.app_handle.emit(
            "model-state-changed",
            ModelStateEvent {
                event_type: "loading_started".to_string(),
                model_id: Some(model_id.to_string()),
                model_name: None,
                error: None,
            },
        );

        let model_info = match self.model_manager.get_model_info(model_id) {
            Some(model_info) => model_info,
            None => {
                let error_msg = format!("Model not found: {}", model_id);
                let _ = self.app_handle.emit(
                    "model-state-changed",
                    ModelStateEvent {
                        event_type: "loading_failed".to_string(),
                        model_id: Some(model_id.to_string()),
                        model_name: None,
                        error: Some(error_msg.clone()),
                    },
                );
                return Err(anyhow::anyhow!(error_msg));
            }
        };

        // Every failure after loading starts must emit a terminal event so the
        // frontend can never remain in its loading state.
        let emit_loading_failed = |error_msg: &str| {
            let _ = self.app_handle.emit(
                "model-state-changed",
                ModelStateEvent {
                    event_type: "loading_failed".to_string(),
                    model_id: Some(model_id.to_string()),
                    model_name: Some(model_info.name.clone()),
                    error: Some(error_msg.to_string()),
                },
            );
        };

        if !model_info.is_downloaded {
            let error_msg = "Model not downloaded";
            emit_loading_failed(error_msg);
            return Err(anyhow::anyhow!(error_msg));
        }

        let model_path = self
            .model_manager
            .get_model_path(model_id)
            .inspect_err(|error| emit_loading_failed(&error.to_string()))?;

        // Clear the id before loading: if the new load fails, status should
        // read "no loaded model", not the model the worker is replacing.
        {
            let mut current_model = self.current_model_id.lock().unwrap();
            *current_model = None;
        }

        // The backend is chosen at load time. With an explicit
        // `device_index` (the --device-index flag) hard-select that
        // registered device; otherwise re-read the persisted
        // accelerator preference (so an accelerator change marked for
        // reload takes effect here). The worker resolves the selector
        // to a device handle, and rejects an index that isn't a
        // loadable device (a host without GPU access lists none).
        let (backend, device) = match device_index {
            Some(index) => (Backend::Auto, DeviceSelector::Index(index)),
            None => {
                let settings = get_settings(&self.app_handle);
                let accelerator = settings.transcribe_accelerator;
                match resolve_gpu_device(accelerator, settings.transcribe_gpu_device.as_deref()) {
                    // Backend::Auto accepts an exact GPU device.
                    Some(key) => (Backend::Auto, DeviceSelector::Key(key)),
                    // Without a valid exact device, backend selection
                    // handles the retired generic GPU state and host
                    // CPU guard.
                    None => (select_transcribe_backend(accelerator), DeviceSelector::Auto),
                }
            }
        };
        let requested_device = format!("{:?}", device);
        let info = self
            .engine
            .load(LoadSpec {
                path: model_path.clone(),
                backend,
                device,
            })
            .map_err(|e| {
                // The worker's error already says it failed to load.
                let error_msg = e.to_string();
                emit_loading_failed(&error_msg);
                anyhow::anyhow!(error_msg)
            })?;
        // Reconcile the registry's advertised capabilities with the
        // loaded model's real ones (GGUF metadata) so badges/gating
        // reflect runtime truth, not the pre-download probe. The
        // load-completed event below triggers the frontend refresh.
        let caps = &info.capabilities;
        self.model_manager.set_runtime_capabilities(
            model_id,
            caps.supports_streaming,
            caps.supports_translate,
            caps.supports_language_detect,
            caps.languages.clone(),
        );
        // The bound backend may differ from the request (e.g. CPU
        // fallback under Auto or after a GPU crash); log what loaded.
        info!(
            "Loaded transcribe-cpp model '{}' (requested {:?}, requested device {}, \
             bound backend '{}', bound device '{}' (uuid {}), supports_streaming={}, \
             supports_translate={}, supports_language_detect={})",
            model_id,
            backend,
            requested_device,
            info.backend,
            info.device,
            info.device_uuid.as_deref().unwrap_or("none"),
            caps.supports_streaming,
            caps.supports_translate,
            caps.supports_language_detect
        );

        // Update the current model ID
        {
            let mut current_model = self.current_model_id.lock().unwrap();
            *current_model = Some(model_id.to_string());
        }

        // Reset idle timer so the watcher doesn't immediately unload a just-loaded model
        self.touch_activity();

        // Emit loading completed event
        let _ = self.app_handle.emit(
            "model-state-changed",
            ModelStateEvent {
                event_type: "loading_completed".to_string(),
                model_id: Some(model_id.to_string()),
                model_name: Some(model_info.name.clone()),
                error: None,
            },
        );
        // Only this code: the source's other notices aren't about the model.
        for source in [NoticeSource::Dictation, NoticeSource::Model] {
            for code in [NoticeCode::ModelLoadFailed, NoticeCode::NoModelSelected] {
                notices::clear_matching(&self.app_handle, source, Some(code));
            }
        }

        let load_duration = load_start.elapsed();
        debug!(
            "Successfully loaded transcription model: {} (took {}ms)",
            model_id,
            load_duration.as_millis()
        );
        Ok(())
    }

    /// Starts loading the model in the background unless it's loaded or
    /// loading, and returns whether it did. Only a dictation sets
    /// `raise_notice`: file jobs and Settings report their own failures.
    pub fn initiate_model_load(&self, raise_notice: bool) -> bool {
        let model_id = get_settings(&self.app_handle).selected_model;
        self.initiate_model_load_for(&model_id, raise_notice)
    }

    pub(crate) fn initiate_model_load_for(&self, model_id: &str, raise_notice: bool) -> bool {
        let started = Instant::now();
        let mut is_loading = self.is_loading.lock().unwrap();
        self.touch_activity();
        if *is_loading {
            debug!(
                "Transcription model already loading (kickoff {:?})",
                started.elapsed()
            );
            return false;
        }

        if model_id.is_empty() {
            return false;
        }
        let reload_pending = self.reload_model_on_next_use.swap(false, Ordering::AcqRel);
        let loaded = self.is_model_loaded();
        if !reload_pending && loaded && self.get_current_model().as_deref() == Some(model_id) {
            debug!(
                "Reusing warm transcription model (kickoff {:?})",
                started.elapsed()
            );
            return false;
        }

        *is_loading = true;
        let loading_guard = LoadingGuard {
            is_loading: Arc::clone(&self.is_loading),
            loading_condvar: Arc::clone(&self.loading_condvar),
        };
        drop(is_loading);
        let manager = self.clone();
        let model_id = model_id.to_owned();
        thread::spawn(move || {
            let _loading_guard = loading_guard;
            let queue_time = started.elapsed();
            let result = manager.load_model(&model_id);
            debug!(
                "Transcription model {} load: queue={:?} total={:?} success={}",
                if loaded { "replacement" } else { "cold" },
                queue_time,
                started.elapsed(),
                result.is_ok()
            );
            if let Err(e) = result {
                error!("Failed to load model {}: {}", model_id, e);
                if raise_notice {
                    manager.raise_model_load_failed(&model_id, &e);
                }
            }
        });
        true
    }

    /// Ends when a model next loads.
    pub fn model_load_notice(
        &self,
        model_id: &str,
        error: &anyhow::Error,
        source: NoticeSource,
    ) -> Notice {
        let detail = match self.model_manager.get_model_info(model_id) {
            Some(model) => format!("{}: {error}", model.name),
            None => error.to_string(),
        };
        Notice::new(NoticeCode::ModelLoadFailed, source).with_detail(detail)
    }

    pub fn raise_model_load_failed(&self, model_id: &str, error: &anyhow::Error) {
        let notice = self.model_load_notice(model_id, error, NoticeSource::Dictation);
        self.raise_dictation_notice(notice);
    }

    /// The selection is empty (its files were gone at startup), so there is
    /// nothing to load. Ends when a model next loads.
    pub fn raise_no_model_selected(&self) {
        self.raise_dictation_notice(Notice::new(
            NoticeCode::NoModelSelected,
            NoticeSource::Dictation,
        ));
    }

    fn raise_dictation_notice(&self, notice: Notice) {
        // A recording in progress keeps the overlay; its transcription fails
        // next and reports that itself.
        if overlay::is_session_showing() {
            notices::raise_without_overlay(&self.app_handle, notice);
        } else {
            notices::raise(&self.app_handle, notice);
        }
    }

    pub fn get_current_model(&self) -> Option<String> {
        let current_model = self.current_model_id.lock().unwrap();
        current_model.clone()
    }

    /// The compute backend the currently-loaded engine is bound to, for
    /// diagnostics (e.g. confirming `--device-index` actually bound a GPU rather
    /// than falling back to CPU/auto); `None` when no model is loaded.
    pub fn current_backend(&self) -> Option<String> {
        self.engine.loaded().map(|info| info.backend)
    }

    /// Whether a file job is queued or running, which holds the model.
    pub fn job_active(&self) -> bool {
        self.job_active.load(Ordering::Acquire)
    }

    pub fn set_job_active(&self, active: bool) {
        self.job_active.store(active, Ordering::Release);
    }

    /// Refuses a model switch, unload or delete while a file job holds the
    /// model.
    pub fn ensure_model_unlocked(&self) -> std::result::Result<(), String> {
        if self.job_active() {
            return Err("The model can't change while a file is transcribing".to_string());
        }
        Ok(())
    }

    /// Whether a live streaming run is currently in flight.
    pub fn is_streaming(&self) -> bool {
        self.stream_active.load(Ordering::Acquire)
    }

    /// Shared handle to the stream router, used by the audio recorder to feed
    /// real-time frames without going through engine state on every frame.
    pub fn stream_router(&self) -> Arc<StreamRouter> {
        Arc::clone(&self.router)
    }

    /// Begin a recording's live decode on the held engine's session. Audio
    /// frames pushed via [`StreamRouter::feed`] (captured directly by the
    /// audio recorder) are streamed, with preview text emitted to the overlay
    /// as live preview, or cut into long-form chunks decoded as the
    /// recording goes; [`policy::live_decode`] picks which.
    ///
    /// Non-blocking: spawns a worker that waits for any in-progress model load,
    /// then begins the live decode the loaded model calls for. With none, the
    /// worker idles until finalize/cancel and reports `None` so the caller
    /// falls back to batch transcription. Frames sent before the decode begins
    /// queue on the channel and are not lost.
    pub fn start_stream(&self, settings: AppSettings, speculative: Option<SpeculativeContext>) {
        if self.router.is_open() || self.active_stream_worker.load(Ordering::Acquire) != 0 {
            warn!("start_stream called while a stream worker is already active");
            return;
        }
        let worker_id = self.next_stream_worker_id.fetch_add(1, Ordering::Relaxed);
        if self
            .active_stream_worker
            .compare_exchange(0, worker_id, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            warn!("start_stream lost a race with another stream worker");
            return;
        }
        let (rx, cancelled, stopping) = self.router.open();
        self.stream_active.store(false, Ordering::Release);

        let manager = self.clone();
        thread::spawn(move || {
            manager.run_stream_worker(rx, cancelled, stopping, worker_id, settings, speculative)
        });
    }

    /// Mark the active live route as stopping without closing it, so rolling
    /// previews stop launching new decodes before `stop_recording()` completes.
    pub fn begin_stop(&self) {
        self.router.mark_stopping();
    }

    fn run_stream_worker(
        &self,
        rx: mpsc::Receiver<StreamCmd>,
        cancelled: Arc<AtomicBool>,
        stopping: Arc<AtomicBool>,
        worker_id: u64,
        settings: AppSettings,
        speculative: Option<SpeculativeContext>,
    ) {
        let mut awaiting_sound = settings.silence_gate_enabled;
        let _worker = StreamWorkerGuard {
            worker_id,
            active_stream_worker: Arc::clone(&self.active_stream_worker),
            stream_active: Arc::clone(&self.stream_active),
        };

        self.wait_for_model_load();
        let model_id = self.get_current_model().unwrap_or_default();
        if model_id != settings.selected_model {
            self.router.clear();
            drain_until_finalize(rx);
            return;
        }

        // The loaded model (not the ModelManager copy) is the source of truth
        // for run-path capabilities.
        let Some(info) = self.engine.loaded() else {
            info!(
                "Live preview: model '{}' is not a loaded transcribe-cpp model; \
                 streaming is unavailable, using batch transcription",
                model_id
            );
            self.router.clear();
            drain_until_finalize(rx);
            return;
        };
        let caps = &info.capabilities;
        info!(
            "Live preview: model '{}' arch='{}' variant='{}' supports_streaming={} \
             supports_translate={} languages={:?}",
            model_id,
            info.arch,
            info.variant,
            caps.supports_streaming,
            caps.supports_translate,
            caps.languages,
        );
        let live_preview = settings.overlay_style == OverlayStyle::Live;
        let mode = live_decode(
            ModelTraits::of(&info),
            settings.long_form_chunking,
            live_preview,
        );
        let Some(mut session) =
            LiveSession::begin(self, mode, &info, &model_id, settings, speculative)
        else {
            // Nothing to decode live: the recording is transcribed in batch.
            self.router.clear();
            drain_until_finalize(rx);
            return;
        };
        self.touch_activity();

        // Gate on individual capture frames before batching them. Quiet
        // frames are replayed in order if a later frame opens the gate.
        let mut quiet_frames = Vec::new();
        let mut next = None;
        let mut frames = 0;
        let mut batches = 0;
        let is_preview = session.is_preview();
        while let Some(cmd) = next.take().or_else(|| rx.recv().ok()) {
            match cmd {
                StreamCmd::Feed(mut pcm) => {
                    if cancelled.load(Ordering::Acquire) {
                        return;
                    }
                    if is_preview && stopping.load(Ordering::Acquire) {
                        continue;
                    }
                    frames += 1;
                    if awaiting_sound {
                        if is_effectively_silent(&pcm) {
                            quiet_frames.push(pcm);
                            continue;
                        }
                        awaiting_sound = false;
                        for frame in quiet_frames.drain(..) {
                            if cancelled.load(Ordering::Acquire) {
                                return;
                            }
                            if is_preview && stopping.load(Ordering::Acquire) {
                                break;
                            }
                            batches += 1;
                            session.feed(frame);
                        }
                        if is_preview && stopping.load(Ordering::Acquire) {
                            continue;
                        }
                    }
                    if is_preview {
                        frames += drain_all_feed_frames(&rx, &mut pcm, &mut next);
                    } else {
                        frames += drain_ready_frames(&rx, &mut pcm, &mut next);
                    }
                    if cancelled.load(Ordering::Acquire) {
                        return;
                    }
                    if is_preview && stopping.load(Ordering::Acquire) {
                        continue;
                    }
                    batches += 1;
                    self.touch_activity();
                    session.feed(pcm);
                    if is_preview
                        && !matches!(next, Some(StreamCmd::Finalize { .. } | StreamCmd::Cancel))
                        && !stopping.load(Ordering::Acquire)
                        && !cancelled.load(Ordering::Acquire)
                    {
                        session.maybe_preview(&stopping, &cancelled);
                    }
                }
                StreamCmd::Finalize { reply, samples } => {
                    debug!("Live capture queue: {frames} frames in {batches} batches");
                    if awaiting_sound {
                        // Release the live engine before batch can start.
                        drop(session);
                        let _ = reply.send(Ok(None));
                    } else {
                        let _ = reply.send(session.finish(samples.as_slice()));
                    }
                    return;
                }
                StreamCmd::Cancel => return,
            }
        }
        // The channel closed without finalize/cancel; dropping the session
        // resets the worker's stream. `_worker` drops after, clearing this
        // worker's flags.
    }

    /// Flush the live decode (a stream, or chunks decoded while recording)
    /// and return what it produced. `recorded_samples` is the whole recording's
    /// PCM, used to check that the live decode covered it and to inspect a late
    /// tail before reusing a preview.
    ///
    /// `Ok(None)` means no usable live result exists and the caller should
    /// fall back to batch transcription. `Err` means the transcription was
    /// cancelled. There is no timeout here: waiting behind a model load is a
    /// queue position, not a failure (#1841), and the engine bounds the
    /// finalize itself by the audio it still has to decode.
    fn finalize_live(&self, recorded_samples: Arc<Vec<f32>>) -> Result<Option<RunOutcome>> {
        let Some(route) = self.router.take() else {
            debug!("Live finalize unavailable: no route");
            return Ok(None);
        };
        route.stopping.store(true, Ordering::Release);
        let started = Instant::now();
        let recorded_len = recorded_samples.len();
        let (reply_tx, reply_rx) = mpsc::channel();
        let finalize = StreamCmd::Finalize {
            reply: reply_tx,
            samples: recorded_samples,
        };
        let result = if route.tx.send(finalize).is_ok() {
            match reply_rx.recv() {
                Ok(Ok(outcome)) => Ok(outcome),
                Ok(Err(e)) => Err(e.into()),
                Err(_) => Ok(None),
            }
        } else {
            Ok(None)
        };
        debug!(
            "Live finalize: {} in {:?} for {recorded_len} samples",
            match &result {
                Ok(Some(_)) => "decoded",
                Ok(None) => "batch fallback",
                Err(_) => "cancelled",
            },
            started.elapsed()
        );
        result
    }

    /// Abandon any live decode without producing text (e.g. on cancel). A
    /// chunk already decoding finishes; audio queued behind it is dropped.
    pub fn cancel_stream(&self) {
        if let Some(route) = self.router.take() {
            route.cancelled.store(true, Ordering::Release);
            route.stopping.store(true, Ordering::Release);
            let _ = route.tx.send(StreamCmd::Cancel);
        }
        self.stream_active.store(false, Ordering::Release);
    }

    /// Stop the transcription in progress (a batch run or stream finalize),
    /// and any queued behind it, for an explicit user cancel. The worker doing
    /// it is stopped; the model stays loaded and the next use starts a fresh
    /// worker for it.
    pub fn http_cancel_mark(&self) -> u64 {
        self.http_cancel_generation.load(Ordering::Acquire)
    }

    fn begin_http_cancel(&self, mark: u64) -> watch::Receiver<bool> {
        let mut waiters = self
            .http_cancel_waiters
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        waiters.retain(|waiter| waiter.receiver_count() > 0);
        let cancelled = self.http_cancel_generation.load(Ordering::Acquire) != mark;
        let (tx, rx) = watch::channel(cancelled);
        waiters.push(tx);
        rx
    }

    pub fn cancel_transcription(&self) {
        {
            let mut waiters = self
                .http_cancel_waiters
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            self.http_cancel_generation.fetch_add(1, Ordering::AcqRel);
            waiters.retain(|waiter| waiter.send(true).is_ok());
        }
        self.engine.cancel();
    }

    /// Emit a working-phase event to the streaming overlay (spinner + label).
    pub fn emit_stream_working(&self, kind: StreamWorkKind) {
        crate::events::publish_phase(
            &self.app_handle,
            "working",
            None,
            None,
            Some(
                match kind {
                    StreamWorkKind::Transcribing => "transcribing",
                    StreamWorkKind::Polishing => "processing",
                }
                .into(),
            ),
        );
    }

    /// Transcribe a whole clip in batch: a re-transcribed history entry, or
    /// a file from the CLI.
    pub fn transcribe(&self, audio: Vec<f32>) -> Result<String> {
        let settings = get_settings(&self.app_handle);
        let result = self.transcribe_batch(audio, &settings)?;
        self.maybe_unload_immediately("transcription");
        Ok(result.text)
    }

    /// Decode a clip without touching the live stream.
    pub(crate) fn transcribe_batch(
        &self,
        audio: impl Into<Arc<Vec<f32>>>,
        settings: &AppSettings,
    ) -> Result<Transcription> {
        self.complete(
            Instant::now(),
            audio.into(),
            None,
            settings,
            false,
            self.http_cancel_mark(),
        )
    }

    pub(crate) fn transcribe_recording_chunk(
        &self,
        samples: Arc<Vec<f32>>,
        settings: &AppSettings,
    ) -> Result<Transcription> {
        self.transcribe_recording_chunk_since(samples, settings, self.http_cancel_mark())
    }

    pub(crate) fn transcribe_recording_chunk_since(
        &self,
        samples: Arc<Vec<f32>>,
        settings: &AppSettings,
        http_cancel_mark: u64,
    ) -> Result<Transcription> {
        if !should_skip_audio(&samples, settings) {
            self.ensure_selected_model(settings)?;
        }
        self.complete(
            Instant::now(),
            samples,
            None,
            settings,
            false,
            http_cancel_mark,
        )
    }

    /// Transcribe a finished recording: what its live decode produced, or a
    /// batch run of the whole recording when there is no live result.
    pub fn transcribe_recording(
        &self,
        samples: Arc<Vec<f32>>,
        settings: &AppSettings,
        allow_commands: bool,
    ) -> Result<Transcription> {
        self.transcribe_recording_since(samples, settings, allow_commands, self.http_cancel_mark())
    }

    pub fn transcribe_recording_since(
        &self,
        samples: Arc<Vec<f32>>,
        settings: &AppSettings,
        allow_commands: bool,
        http_cancel_mark: u64,
    ) -> Result<Transcription> {
        let started = Instant::now();
        let live = if should_skip_audio(&samples, settings) {
            self.cancel_stream();
            None
        } else {
            self.finalize_live(Arc::clone(&samples))?
        };
        let stage = if live.is_some() {
            "decode_live"
        } else {
            "decode_batch"
        };
        if live.is_none() && !should_skip_audio(&samples, settings) {
            self.ensure_selected_model(settings)?;
        }
        let result = self.complete(
            started,
            samples,
            live,
            settings,
            allow_commands,
            http_cancel_mark,
        )?;
        self.maybe_unload_immediately("transcription");
        crate::dictation_perf::record(stage, started.elapsed());
        Ok(result)
    }

    /// The final text of one transcription, from its live result or else a
    /// batch run of `audio`. Every transcription finishes here.
    fn complete(
        &self,
        started: Instant,
        audio: Arc<Vec<f32>>,
        live: Option<RunOutcome>,
        settings: &AppSettings,
        allow_commands: bool,
        http_cancel_mark: u64,
    ) -> Result<Transcription> {
        #[cfg(debug_assertions)]
        if std::env::var("HANDY_FORCE_TRANSCRIPTION_FAILURE").is_ok() {
            return Err(anyhow::anyhow!(
                "Simulated transcription failure (HANDY_FORCE_TRANSCRIPTION_FAILURE)"
            ));
        }

        let audio_len = audio.len();
        debug!("Audio vector length: {}", audio_len);
        if should_skip_audio(&audio, settings) {
            debug!("Skipping transcription of empty or quiet audio");
            return Ok(Transcription {
                text: String::new(),
                language: None,
                matched_whole_snippet: false,
                voice_command: None,
                timed_segments: None,
            });
        }

        let outcome = match live {
            Some(outcome) => outcome,
            None => self.decode_batch(audio, settings, http_cancel_mark)?,
        };
        let language = outcome
            .setup
            .spoken_language(outcome.model_detected_language.as_deref());
        let mut outcome = outcome;
        let timed_segments = outcome.timed_segments.take();
        let voice_command = if allow_commands && settings.voice_commands_enabled {
            crate::voice_commands::recognize(&outcome.text, &settings.voice_snippets)
        } else {
            None
        };
        let (final_result, matched_whole_snippet) = if voice_command.is_some() {
            (String::new(), false)
        } else {
            finish_text(outcome, settings)
        };

        let translation_note = if settings.translate_to_english && !settings.uses_http_stt() {
            " (translated)"
        } else {
            ""
        };
        // Real-time factor. Input PCM is 16 kHz mono, so audio length in seconds
        // is samples / 16000. `speedup` is audio_secs / elapsed_secs — e.g. 4.00x
        // means transcribed 4x faster than real time
        let elapsed_secs = started.elapsed().as_secs_f64();
        let audio_secs = audio_len as f64 / 16_000.0;
        let speedup = real_time_factor(audio_secs, elapsed_secs);
        info!(
            "Transcription completed in {:.2}s for {:.2}s of audio ({:.2}x real-time){}",
            elapsed_secs, audio_secs, speedup, translation_note
        );

        if final_result.is_empty() {
            info!("Transcription result is empty");
        } else if !settings.privacy_mode_ram_only && !settings.redact_secrets_before_llm {
            info!(
                "Transcription result: {}",
                crate::utils::redact_text(&final_result)
            );
        }

        Ok(Transcription {
            text: final_result,
            language: Some(language),
            matched_whole_snippet,
            voice_command,
            timed_segments,
        })
    }

    /// Decode a whole clip with the loaded model, loading it first if a load
    /// is under way.
    fn decode_batch(
        &self,
        audio: Arc<Vec<f32>>,
        settings: &AppSettings,
        http_cancel_mark: u64,
    ) -> Result<RunOutcome> {
        // A cancel from here on (during the model-load wait or chunk planning
        // included) stops every run of this transcription.
        let mark = self.engine.cancel_mark();
        self.touch_activity();
        let batch = self.batch_context(settings, || Ok(self.detection_speech(settings, &audio)))?;
        let rx = matches!(batch.backend, BatchBackend::Http(_))
            .then(|| self.begin_http_cancel(http_cancel_mark));
        let result = self.transcribe_with_backend(mark, batch, audio, rx);
        self.http_cancel_waiters
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .retain(|waiter| waiter.receiver_count() > 0);
        result
    }

    fn wait_for_model_load(&self) {
        let mut is_loading = self.is_loading.lock().unwrap();
        while *is_loading {
            is_loading = self.loading_condvar.wait(is_loading).unwrap();
        }
    }

    fn ensure_selected_model(&self, settings: &AppSettings) -> Result<()> {
        if settings.uses_http_stt() {
            return Ok(());
        }
        self.wait_for_model_load();
        self.initiate_model_load_for(&settings.selected_model, false);
        self.wait_for_model_load();
        anyhow::ensure!(
            self.get_current_model().as_deref() == Some(&settings.selected_model)
                && self.is_model_loaded(),
            "The recording's selected model is unavailable"
        );
        Ok(())
    }

    /// Select the backend once per clip or file. Only local runs wait for
    /// model loading and resolve language against the loaded model.
    fn batch_context(
        &self,
        settings: &AppSettings,
        speech: impl FnOnce() -> Result<Vec<f32>>,
    ) -> Result<BatchContext> {
        if settings.uses_http_stt() {
            let client = crate::stt_http::Client::new(&settings.stt_http_endpoint)?;
            return Ok(BatchContext {
                backend: BatchBackend::Http(client),
                settings: settings.clone(),
                active_model: settings.stt_http_model.clone(),
                setup: RunSetup::http(settings),
            });
        }
        self.wait_for_model_load();
        let Some(info) = self.engine.loaded() else {
            return Err(anyhow::anyhow!("Model is not loaded for transcription."));
        };

        // Validate against the model that's actually loaded (which can differ
        // from settings.selected_model when a caller loaded a specific model —
        // e.g. the --transcribe-file path's --model), not the persisted
        // selection.
        let active_model = self
            .get_current_model()
            .unwrap_or_else(|| settings.selected_model.clone());
        let plan = self.language_plan(settings, &active_model, &info);
        let speech = if !plan.detects() {
            Some(Vec::new())
        } else if self.model_manager.language_detector_path().is_some() {
            Some(speech()?)
        } else {
            None
        };
        let setup = self.setup_for_speech(&info, settings, &plan, speech.as_deref());
        Ok(BatchContext {
            backend: BatchBackend::Local(ModelTraits::of(&info)),
            settings: settings.clone(),
            active_model,
            setup,
        })
    }

    /// How a transcription on `model_id` picks its language, decided before
    /// any audio. Computed fresh each time and never written back to
    /// settings, so the persisted intent survives switching models and back.
    fn language_plan(&self, settings: &AppSettings, model_id: &str, info: &LoadedInfo) -> Plan {
        let model = self.model_manager.get_model_info(model_id);
        crate::language_detection::plan_for(
            settings,
            model.as_ref(),
            info.capabilities.supports_streaming,
        )
    }

    /// Resolves `plan` with the transcription's `audio` into the run setup
    /// every run of it uses. Detection runs only for a detect plan.
    fn setup_for(
        &self,
        info: &LoadedInfo,
        settings: &AppSettings,
        plan: &Plan,
        audio: &[f32],
    ) -> RunSetup {
        // No VAD pass when the detector isn't there to use the speech.
        let speech = if !plan.detects() {
            Some(Vec::new())
        } else if self.model_manager.language_detector_path().is_some() {
            Some(self.detection_speech(settings, audio))
        } else {
            None
        };
        self.setup_for_speech(info, settings, plan, speech.as_deref())
    }

    fn setup_for_speech(
        &self,
        info: &LoadedInfo,
        settings: &AppSettings,
        plan: &Plan,
        speech: Option<&[f32]>,
    ) -> RunSetup {
        let language = plan.decide(speech, |speech, allowed| {
            let path = self
                .model_manager
                .language_detector_path()
                .ok_or(IdentifyError::Missing)?;
            self.language_detector
                .identify(&path, speech, allowed)
                .map_err(IdentifyError::Failed)
        });
        info!(
            "Transcription language: {} ({:?})",
            language.intent(),
            language.source
        );
        run_setup(info, settings, language)
    }

    /// The first window of speech in `audio`: silence is always cut out by
    /// VAD first, whatever `vad_enabled` says, so the window is all speech.
    fn detection_speech(&self, settings: &AppSettings, audio: &[f32]) -> Vec<f32> {
        create_smoothed_detector(settings.vad_backend, &self.app_handle)
            .and_then(|mut vad| {
                speech_head(
                    &mut vad,
                    audio,
                    settings.language_detection_window_samples(),
                )
            })
            .unwrap_or_else(|e| {
                warn!("Language detection: VAD failed: {e:#}");
                Vec::new()
            })
    }

    fn transcribe_with_backend(
        &self,
        mark: CancelMark,
        batch: BatchContext,
        audio: Arc<Vec<f32>>,
        http_cancel: Option<watch::Receiver<bool>>,
    ) -> Result<RunOutcome> {
        let BatchContext {
            backend,
            settings,
            active_model,
            setup,
        } = batch;
        let traits = match backend {
            BatchBackend::Http(client) => {
                let transcript = client.transcribe(
                    &self.app_handle,
                    &audio,
                    &settings,
                    setup.applied_language_hint.as_deref(),
                    http_cancel,
                )?;
                return Ok(RunOutcome {
                    setup,
                    text: transcript.text,
                    model_detected_language: transcript.language,
                    timed_segments: None,
                });
            }
            BatchBackend::Local(traits) => traits,
        };
        // `mark` covers every chunk, so a cancel between two stops the rest.
        // A failed chunk fails the whole transcription.
        let cuts = match batch_decode(traits, settings.long_form_chunking) {
            BatchDecode::Chunked if audio.len() > chunking::MAX_CHUNK_SAMPLES => {
                let app = self.app_handle.clone();
                let backend = settings.vad_backend;
                chunking::Chunker::clip_cuts(
                    &audio,
                    Box::new(move || crate::managers::audio::create_detector(backend, &app)),
                )
            }
            BatchDecode::Whole | BatchDecode::Chunked => Vec::new(),
        };
        let mut transcripts = Vec::with_capacity(cuts.len() + 1);
        let mut start = 0;
        let mut timed_segments = Some(Vec::new());
        for end in cuts.into_iter().chain([audio.len()]) {
            let pcm = Pcm {
                samples: Arc::clone(&audio),
                range: start..end,
            };
            let transcript = self
                .run_batch(mark, pcm, &setup.run_options, &active_model)
                .map_err(engine_error)?;
            job::append_timed_segments(&mut timed_segments, &transcript, start, end - start);
            transcripts.push(transcript);
            start = end;
        }
        let (text, model_detected_language) = join_chunks(transcripts);
        Ok(RunOutcome {
            setup,
            text,
            model_detected_language,
            timed_segments: timed_segments.filter(|segments| !segments.is_empty()),
        })
    }

    /// One batch run of a transcription that began at `mark`, so a cancel
    /// since then stops it. Keeps the idle watcher from unloading the model
    /// between the runs of a chunked transcription.
    fn run_batch(
        &self,
        mark: CancelMark,
        pcm: Pcm,
        run_options: &RunOptions,
        active_model: &str,
    ) -> Result<Transcript, EngineError> {
        if self.get_current_model().as_deref() != Some(active_model) {
            return Err(EngineError::Cancelled);
        }
        self.touch_activity();
        self.engine
            .transcribe_pcm(mark, pcm, run_options.clone())
            .and_then(|transcript| {
                if self.get_current_model().as_deref() == Some(active_model) {
                    Ok(transcript)
                } else {
                    Err(EngineError::Cancelled)
                }
            })
            .inspect_err(|e| {
                if !matches!(e, EngineError::Cancelled) {
                    self.forget_model_if_engine_dropped(active_model, &e.to_string());
                }
            })
            .map(|mut transcript| {
                if echoes_vocabulary(&transcript.text, &run_options.vocabulary) {
                    info!("The model returned the custom words, not speech; dropping them");
                    transcript.text.clear();
                }
                transcript
            })
    }
}

enum BatchBackend {
    Local(ModelTraits),
    Http(crate::stt_http::Client),
}

/// What a batch transcription runs with, read once before its first run.
struct BatchContext {
    backend: BatchBackend,
    settings: AppSettings,
    active_model: String,
    setup: RunSetup,
}

/// Model-produced text aligned to the original audio, in milliseconds.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TimedSegment {
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
}

/// A finished transcription.
pub struct Transcription {
    pub text: String,
    pub matched_whole_snippet: bool,
    pub(crate) voice_command: Option<crate::voice_commands::VoiceCommand>,
    pub timed_segments: Option<Vec<TimedSegment>>,
    /// The language it ran in and how that was chosen; `None` when there was
    /// no audio to run.
    pub language: Option<LanguageDecision>,
}

/// What one transcription decoded (live or in batch), with how its runs were
/// set up, which post-processing needs to know.
struct RunOutcome {
    setup: RunSetup,
    text: String,
    /// The language the model itself detected, if it reported one.
    model_detected_language: Option<String>,
    timed_segments: Option<Vec<TimedSegment>>,
}

/// One transcription's final text: its output language resolved, then
/// post-processed.
fn finish_text(outcome: RunOutcome, settings: &AppSettings) -> (String, bool) {
    let RunOutcome {
        setup,
        text,
        model_detected_language,
        ..
    } = outcome;
    let output_language = setup.output_language(settings, model_detected_language);
    debug!("Output language evidence: {:?}", output_language);
    // Skip fuzzy correction if the model already got the custom words.
    let text = post_process_transcription_text(
        text,
        settings,
        setup.custom_words_prompted(),
        &output_language,
        &setup.languages,
    );
    let (text, matched_whole) =
        crate::audio_toolkit::text::apply_voice_snippets(&text, &settings.voice_snippets);
    if matched_whole {
        return (text, true);
    }
    (
        crate::audio_toolkit::text::apply_replacement_rules(&text, &settings.replacement_rules),
        false,
    )
}

/// How every run of one transcription (each chunk, or a whole clip) is
/// configured on the loaded model, and what post-processing needs to know.
#[derive(Clone)]
struct RunSetup {
    run_options: RunOptions,
    /// The language every run uses, and how it was chosen.
    language: LanguageDecision,
    languages: Vec<String>,
    applied_language_hint: Option<String>,
    output_was_translated: bool,
}

impl RunSetup {
    fn http(settings: &AppSettings) -> Self {
        let hint = settings.selected_language.trim();
        let language =
            (!hint.is_empty() && !hint.eq_ignore_ascii_case("auto")).then(|| hint.to_owned());
        Self {
            run_options: RunOptions::default(),
            language: LanguageDecision {
                source: if language.is_some() {
                    LanguageSource::Selected
                } else {
                    LanguageSource::Model
                },
                language: language.clone(),
            },
            languages: Vec::new(),
            applied_language_hint: language,
            output_was_translated: false,
        }
    }

    /// Custom words went to the model as vocabulary; skip fuzzy correction.
    fn custom_words_prompted(&self) -> bool {
        !self.run_options.vocabulary.is_empty()
    }

    /// The language the runs were in. When the model decided, the language
    /// it reported (if any).
    fn spoken_language(&self, model_detected_language: Option<&str>) -> LanguageDecision {
        let mut decision = self.language.clone();
        if decision.language.is_none() {
            decision.language = model_detected_language
                .filter(|language| !language.is_empty() && *language != "auto")
                .map(str::to_string);
        }
        decision
    }

    /// What the output language is known to be, given the model's own
    /// detection when it reported one.
    fn output_language(
        &self,
        settings: &AppSettings,
        model_detected_language: Option<String>,
    ) -> OutputLanguageEvidence {
        with_model_detected_language(
            resolve_output_language_evidence(
                settings,
                self.applied_language_hint.as_deref(),
                self.language.source == LanguageSource::Detected,
                &self.languages,
                self.output_was_translated,
            ),
            model_detected_language,
        )
    }
}

/// The loaded model's live capabilities (cheap GGUF-metadata reads) are the
/// source of truth, not the ModelManager copy; translate is gated on what the
/// model advertises.
fn run_setup(info: &LoadedInfo, settings: &AppSettings, language: LanguageDecision) -> RunSetup {
    let model_supports_translate = info.capabilities.supports_translate;
    let languages = info.capabilities.languages.clone();
    debug!(
        "transcribe-cpp model '{}' on '{}': initial_prompt={}, vocabulary={}, translate={}, languages={:?}",
        settings.selected_model,
        info.backend,
        info.supports_initial_prompt,
        info.supports_vocabulary,
        model_supports_translate,
        languages
    );

    let run_plan = transcribe_cpp_run_plan(
        settings.translate_to_english,
        language.intent(),
        &languages,
        model_supports_translate,
    );
    let output_was_translated = run_plan.target_language.as_deref() == Some("en");
    let applied_language_hint = run_plan.language.clone();
    if applied_language_hint.is_none()
        && matches!(
            language.source,
            LanguageSource::Detected | LanguageSource::Fallback
        )
    {
        if let Some(chosen) = &language.language {
            warn!(
                "Language '{}' isn't one the loaded model advertises ({:?}); it runs without a language",
                chosen, languages
            );
        }
    }
    // The model wasn't told a language, so record what it reports instead.
    let language = if applied_language_hint.is_none() && language.language.is_some() {
        LanguageDecision {
            language: None,
            source: LanguageSource::Model,
        }
    } else {
        language
    };

    let run_options = RunOptions {
        task: run_plan.task,
        language: run_plan.language,
        target_language: run_plan.target_language,
        vocabulary: vocabulary_for_model(
            info.supports_vocabulary,
            &settings.custom_words,
            &settings.ephemeral_context_words,
        ),
        ..Default::default()
    };

    debug!(
        "transcribe-cpp run: task={:?}, language={:?}, vocabulary_terms={}",
        run_options.task,
        run_options.language,
        run_options.vocabulary.len()
    );

    RunSetup {
        run_options,
        language,
        languages,
        applied_language_hint,
        output_was_translated,
    }
}

/// A batch run's error: a cancel stays recognisable as one.
fn engine_error(e: EngineError) -> anyhow::Error {
    match e {
        EngineError::Cancelled => EngineError::Cancelled.into(),
        e => anyhow::anyhow!("transcribe-cpp transcription failed: {}", e),
    }
}

/// One transcription's text from its chunks, in order, and the model's
/// detected language (Whisper's audio-based LID, auto mode only; `None` when a
/// language hint was passed). Chunks that disagree leave it unknown. A single
/// transcript passes through untouched.
fn join_chunks(transcripts: Vec<Transcript>) -> (String, Option<String>) {
    let language = agreed_language(&transcripts);
    let text = match <[Transcript; 1]>::try_from(transcripts) {
        Ok([one]) => one.text,
        Err(many) => {
            chunking::join_transcripts(&many.iter().map(|t| t.text.as_str()).collect::<Vec<_>>())
        }
    };
    (text, language)
}

/// The language every chunk's model reported, if they all agree.
fn agreed_language(transcripts: &[Transcript]) -> Option<String> {
    let mut detected = transcripts.iter().map(|t| t.language.clone());
    detected
        .next()
        .flatten()
        .filter(|first| detected.all(|language| language.as_ref() == Some(first)))
}

fn emit_stream_text(app_handle: &EngineContext, committed: &str, tentative: &str) {
    let mut text = committed.to_string();
    text.push_str(tentative);
    crate::overlay::publish_live_preview(app_handle, &text, None);
}

fn lock_perf(perf: &Mutex<StreamPerf>) -> MutexGuard<'_, StreamPerf> {
    perf.lock().unwrap_or_else(|e| e.into_inner())
}

struct StreamPerf {
    feed_count: u64,
    emit_count: u64,
    streamed_samples: u64,
    stream_compute_elapsed: Duration,
    last_log: Instant,
    latest_revision: i32,
    latest_input_received_ms: i64,
    latest_audio_committed_ms: i64,
    latest_buffered_ms: i64,
}

impl StreamPerf {
    fn new() -> Self {
        Self {
            feed_count: 0,
            emit_count: 0,
            streamed_samples: 0,
            stream_compute_elapsed: Duration::ZERO,
            last_log: Instant::now(),
            latest_revision: 0,
            latest_input_received_ms: 0,
            latest_audio_committed_ms: 0,
            latest_buffered_ms: 0,
        }
    }

    fn record_feed(&mut self, samples: usize) {
        self.feed_count += 1;
        self.streamed_samples += samples as u64;
    }

    fn record_compute(&mut self, elapsed: Duration) {
        self.stream_compute_elapsed += elapsed;
    }

    fn record_update(&mut self, update: &transcribe_cpp::StreamUpdate) {
        self.latest_revision = update.revision;
        self.latest_input_received_ms = update.input_received_ms;
        self.latest_audio_committed_ms = update.audio_committed_ms;
        self.latest_buffered_ms = update.buffered_ms;
    }

    fn record_emit(&mut self) {
        self.emit_count += 1;
    }

    fn maybe_log(&mut self) {
        if self.last_log.elapsed() < STREAM_PERF_LOG_INTERVAL {
            return;
        }

        let audio_secs = self.audio_secs();
        let compute_secs = self.compute_secs();
        debug!(
            "Live preview perf: {:.2}s streamed audio, {:.2}s model compute ({:.2}x real-time), \
             input_received={:.2}s, committed_audio={:.2}s, buffered={}ms, revision={}, \
             {} frames fed, {} updates emitted",
            audio_secs,
            compute_secs,
            real_time_factor(audio_secs, compute_secs),
            self.latest_input_received_ms as f64 / 1000.0,
            self.latest_audio_committed_ms as f64 / 1000.0,
            self.latest_buffered_ms,
            self.latest_revision,
            self.feed_count,
            self.emit_count,
        );
        self.last_log = Instant::now();
    }

    fn log_finalized(&self, chars: usize) {
        let audio_secs = self.audio_secs();
        let compute_secs = self.compute_secs();
        info!(
            "Live preview finalized in {:.2}s model compute for {:.2}s streamed audio ({:.2}x real-time): \
             input_received={:.2}s, committed_audio={:.2}s, buffered={}ms, revision={}, \
             {} frames fed, {} updates emitted, {} chars",
            compute_secs,
            audio_secs,
            real_time_factor(audio_secs, compute_secs),
            self.latest_input_received_ms as f64 / 1000.0,
            self.latest_audio_committed_ms as f64 / 1000.0,
            self.latest_buffered_ms,
            self.latest_revision,
            self.feed_count,
            self.emit_count,
            chars
        );
    }

    fn audio_secs(&self) -> f64 {
        self.streamed_samples as f64 / 16_000.0
    }

    fn compute_secs(&self) -> f64 {
        self.stream_compute_elapsed.as_secs_f64()
    }
}

fn real_time_factor(audio_secs: f64, compute_secs: f64) -> f64 {
    if compute_secs > 0.0 {
        audio_secs / compute_secs
    } else {
        0.0
    }
}

/// Resolve how confidently Handy knows the language of the text produced by a
/// transcription run. The UI language is deliberately not part of this
/// decision.
fn resolve_output_language_evidence(
    settings: &AppSettings,
    applied_language_hint: Option<&str>,
    detected: bool,
    supported_languages: &[String],
    translated_to_english: bool,
) -> OutputLanguageEvidence {
    if translated_to_english {
        return OutputLanguageEvidence::TranslatedToEnglish;
    }

    // Stored language intent is only evidence when this specific engine run
    // actually received the hint. Some multilingual engines (notably Parakeet
    // V3) always auto-detect and ignore Handy's selection; transcribe-cpp also
    // drops a requested hint when the loaded model does not advertise it.
    if let Some(language) = applied_language_hint.filter(|lang| !lang.is_empty() && *lang != "auto")
    {
        if detected {
            return OutputLanguageEvidence::Detected(language.to_string());
        }
        if settings.selected_language != "auto"
            && crate::managers::model::canonical_language_code(&settings.selected_language)
                == crate::managers::model::canonical_language_code(language)
        {
            return OutputLanguageEvidence::UserSelected(language.to_string());
        }

        // The engine may have required a concrete fallback even though the
        // user's persisted language was auto or unsupported.
        return OutputLanguageEvidence::ModelConstrained(language.to_string());
    }

    // A single-language model has a known output language without needing a
    // selectable language hint.
    if let [language] = supported_languages {
        return OutputLanguageEvidence::ModelConstrained(language.clone());
    }

    OutputLanguageEvidence::Unknown
}

/// Upgrade [`OutputLanguageEvidence::Unknown`] with the language the model
/// itself detected during the run (audio-based LID, e.g. Whisper in auto
/// mode). Stronger evidence resolved before the run is never overridden.
fn with_model_detected_language(
    evidence: OutputLanguageEvidence,
    detected: Option<String>,
) -> OutputLanguageEvidence {
    match (evidence, detected) {
        (OutputLanguageEvidence::Unknown, Some(language))
            if !language.is_empty() && language != "auto" =>
        {
            OutputLanguageEvidence::ModelDetected(language)
        }
        (evidence, _) => evidence,
    }
}

/// Custom words and transient context hints for transcribe-cpp's `vocabulary`
/// slot, in priority order. Empty for models without Feature::Vocabulary, which
/// would warn on every run and rely on fuzzy correction instead. Ephemeral
/// hints only reach the model prompt; fuzzy replacement only uses persisted
/// `custom_words`.
fn vocabulary_for_model(
    supports_vocabulary: bool,
    custom_words: &[String],
    ephemeral_context_words: &[String],
) -> Vec<String> {
    if !supports_vocabulary {
        return Vec::new();
    }
    let mut seen = std::collections::HashSet::new();
    custom_words
        .iter()
        .chain(ephemeral_context_words)
        .filter(|word| !word.trim().is_empty())
        .filter(|word| seen.insert(word.to_lowercase()))
        .cloned()
        .collect()
}

/// Whether `text` is the custom words read back instead of a transcript. A
/// model that takes them as a prompt can answer audio with no speech in it by
/// repeating the list, or the end of it, in order.
fn echoes_vocabulary(text: &str, vocabulary: &[String]) -> bool {
    let words = |s: &str| -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect()
    };
    let said = words(text);
    // Walk the text once, finding the custom words in the order of the list.
    let (mut at, mut found, mut covered) = (0, 0, 0);
    for term in vocabulary.iter().map(|term| words(term)) {
        if term.is_empty() {
            continue;
        }
        if let Some(offset) = said[at..].windows(term.len()).position(|w| w == term) {
            at += offset + term.len();
            found += 1;
            covered += term.len();
        }
    }
    // A sentence that uses a few custom words is speech. Three or more of
    // them in list order, with next to nothing else, is the list.
    found >= 3 && covered * 4 >= said.len() * 3
}

struct TranscribeCppRunPlan {
    task: Task,
    language: Option<String>,
    target_language: Option<String>,
}

/// Build the transcribe-cpp language/task options shared by batch and live
/// streaming paths.
fn transcribe_cpp_run_plan(
    translate_to_english: bool,
    effective_language: &str,
    model_languages: &[String],
    model_supports_translate: bool,
) -> TranscribeCppRunPlan {
    let requested_language = match effective_language {
        "auto" => None,
        other => Some(other.to_string()),
    };
    // Only pass a language the loaded model actually advertises (per
    // capabilities().languages); otherwise auto-detect rather than failing with
    // UNSUPPORTED_LANGUAGE. Language-agnostic models report an empty list, so
    // they always stay on auto.
    let language = requested_language.filter(|lang| model_languages.iter().any(|l| l == lang));
    let (task, target_language) = cpp_translation_task(
        translate_to_english,
        model_supports_translate,
        language.as_deref(),
    );

    TranscribeCppRunPlan {
        task,
        language,
        target_language,
    }
}

fn should_skip_audio(samples: &[f32], settings: &AppSettings) -> bool {
    samples.is_empty() || (settings.silence_gate_enabled && is_effectively_silent(samples))
}

/// Detect effectively silent 16 kHz mono PCM while preserving short sounds in
/// otherwise quiet recordings. Non-finite samples bypass the gate.
pub fn is_effectively_silent(samples: &[f32]) -> bool {
    let mut gate = SilenceGate::default();
    gate.push(samples) && gate.silent(samples.len())
}

const SILENCE_WINDOW: usize = WHISPER_SAMPLE_RATE as usize * 30 / 1000;

#[derive(Default)]
struct SilenceGate {
    total_energy: f64,
}

impl SilenceGate {
    // Blocks except the final one must end on a 30 ms window boundary.
    fn push(&mut self, samples: &[f32]) -> bool {
        const WINDOW_RMS_FLOOR: f64 = 0.008;
        const PEAK_FLOOR: f32 = 0.012;

        for window in samples.chunks(SILENCE_WINDOW) {
            let mut energy = 0.0;
            for &sample in window {
                if !sample.is_finite() || sample.abs() >= PEAK_FLOOR {
                    return false;
                }
                energy += f64::from(sample).powi(2);
            }
            if energy >= WINDOW_RMS_FLOOR.powi(2) * window.len() as f64 {
                return false;
            }
            self.total_energy += energy;
        }
        true
    }

    fn silent(&self, len: usize) -> bool {
        const RMS_FLOOR: f64 = 0.002;
        len == 0 || self.total_energy < RMS_FLOOR.powi(2) * len as f64
    }
}

#[cfg(test)]
mod silence_gate_tests {
    use super::is_effectively_silent;

    #[test]
    fn rejects_empty_digital_silence_and_low_level_noise() {
        assert!(is_effectively_silent(&[]));
        assert!(is_effectively_silent(&[0.0; 16_000]));
        let noise: Vec<_> = (0..16_001)
            .map(|i| if i % 2 == 0 { 0.001 } else { -0.001 })
            .collect();
        assert!(is_effectively_silent(&noise));
    }

    #[test]
    fn preserves_sustained_quiet_audio_and_brief_peaks() {
        assert!(!is_effectively_silent(&[0.0021; 480]));
        let mut audio = vec![0.0; 16_001];
        audio[480..960].fill(0.009);
        assert!(!is_effectively_silent(&audio));
        audio[480..960].fill(0.0);
        audio[16_000] = -0.013;
        assert!(!is_effectively_silent(&audio));
        assert!(!is_effectively_silent(&[f32::NAN]));
        assert!(!is_effectively_silent(&[f32::INFINITY]));
    }
}

pub(super) fn post_process_transcription_text(
    raw: String,
    settings: &AppSettings,
    custom_words_already_prompted: bool,
    output_language: &OutputLanguageEvidence,
    supported_languages: &[String],
) -> String {
    fail_open_text_transform(raw, |raw| {
        let raw = collapse_repeated_sentences(&raw);
        // Last-resort language evidence: confidence-gated detection from the
        // transcribed text itself, constrained to the model's languages. Only
        // consulted when it can change the outcome (built-in gated fillers).
        let output_language = match output_language {
            OutputLanguageEvidence::Unknown
                if settings.filler_word_removal_enabled
                    && settings.custom_filler_words.is_none() =>
            {
                match detect_output_language(&raw, supported_languages) {
                    Some(language) => {
                        debug!("Text-based language detection resolved '{}'", language);
                        OutputLanguageEvidence::TextDetected(language)
                    }
                    None => OutputLanguageEvidence::Unknown,
                }
            }
            other => other.clone(),
        };

        // Convert the script before custom words so they match in the script
        // the user writes in. Decided from the text, since mixed Mandarin/English
        // is often detected as English; Japanese is never rewritten.
        let raw = match chinese_variety_for_text(&raw, &output_language) {
            Some(variety) => convert_chinese_script(&raw, variety, settings.chinese_script),
            None => raw,
        };

        let corrected = if !settings.custom_words.is_empty() && !custom_words_already_prompted {
            apply_custom_words(
                &raw,
                &settings.custom_words,
                settings.word_correction_threshold,
            )
        } else {
            raw
        };

        let without_fillers = remove_filler_words(
            &corrected,
            &output_language,
            &settings.custom_filler_words,
            settings.filler_word_removal_enabled,
        );

        let text = normalize_transcription_output(&without_fillers);
        // Short, wordless clips often come back as just "." or "?".
        if text.chars().any(char::is_alphanumeric) {
            text
        } else {
            String::new()
        }
    })
}

/// Converts live-preview text into the configured Chinese script as it
/// streams, by the same rule as the final paste so the two agree.
struct PreviewScript {
    script: ChineseScript,
    output_language: OutputLanguageEvidence,
}

impl PreviewScript {
    fn new(script: ChineseScript, output_language: &OutputLanguageEvidence) -> Self {
        Self {
            script,
            output_language: output_language.clone(),
        }
    }

    /// Converts the model's raw committed/tentative text. Always fed the raw
    /// text, never a previous conversion.
    fn convert(&self, committed: &str, tentative: &str) -> (String, String) {
        let text = format!("{committed}{tentative}");
        match chinese_variety_for_text(&text, &self.output_language) {
            Some(variety) => (
                convert_chinese_script(committed, variety, self.script),
                convert_chinese_script(tentative, variety, self.script),
            ),
            None => (committed.to_string(), tentative.to_string()),
        }
    }
}

/// Optional text cleanup must never discard a successful model result. The
/// transform is pure and owns its input, so recovering the untouched text is
/// safe even if a bug in custom-word or filler filtering unwinds.
fn fail_open_text_transform<F>(raw: String, transform: F) -> String
where
    F: FnOnce(String) -> String,
{
    let fallback = raw.clone();
    match catch_unwind(AssertUnwindSafe(|| transform(raw))) {
        Ok(processed) => processed,
        Err(payload) => {
            error!(
                "Optional transcription text post-processing panicked: {}; using the raw transcription",
                panic_payload_message(payload.as_ref())
            );
            fallback
        }
    }
}

/// Decide a transcribe-cpp run's task + translation target from settings.
///
/// "Translate to English" only fires where the model advertises translation.
/// Unlike transcribe-rs (which forces the target to English itself when its
/// `translate` flag is set), transcribe-cpp requires an explicit
/// `target_language`: a null target defaults to the *source*, so a non-English
/// source silently becomes e.g. es→es and Canary rejects the unadvertised pair.
/// An English source is skipped entirely — en→en is not a real translation, and
/// it's reachable by default since auto-detect-less models coerce intent to "en".
///
/// Returns `(task, target_language)` ready to drop into `RunOptions`.
fn cpp_translation_task(
    translate_to_english: bool,
    model_supports_translate: bool,
    source_language: Option<&str>,
) -> (Task, Option<String>) {
    let translate_to_en =
        translate_to_english && model_supports_translate && source_language != Some("en");
    if translate_to_en {
        (Task::Translate, Some("en".to_string()))
    } else {
        (Task::Transcribe, None)
    }
}

/// Drain a stream command channel, ignoring fed audio, until the caller
/// finalizes or cancels. Used when streaming can't actually run (model not
/// loaded / not streaming-capable) so the finalize handshake still completes
/// and the caller falls back to batch transcription.
fn drain_until_finalize(rx: mpsc::Receiver<StreamCmd>) {
    while let Ok(cmd) = rx.recv() {
        match cmd {
            StreamCmd::Feed(_) => {}
            StreamCmd::Finalize { reply, .. } => {
                let _ = reply.send(Ok(None));
                break;
            }
            StreamCmd::Cancel => break,
        }
    }
}

/// Log the compute devices transcribe-cpp registers.
///
/// Devices are listed by a transcription worker process (see
/// [`crate::engine_supervisor`]), so GPU driver initialization never runs in
/// the app process. Listing opens the GPU, which on macOS loads ggml's Metal
/// library and compiles it when the system shader cache does not hold it yet
/// (the first launch after an install or update), so the app calls this from
/// a background thread instead of its startup path.
pub fn report_compute_devices(tm: &TranscriptionManager) {
    match transcribe_compute_devices(&tm.engine) {
        Ok(devices) => info!(
            "transcribe-cpp initialized with {} compute device(s): [{}]",
            devices.len(),
            devices
                .iter()
                .map(|d| format!("{} ({})", d.name, d.kind))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Err(e) => warn!("transcribe-cpp compute devices are unavailable: {}", e),
    }
}

/// Human-readable list of the transcribe-cpp compute devices, for the
/// `--list-devices` flag. The reported `index` is the value to pass to
/// `--device-index`. Errors if the devices could not be listed.
pub fn describe_compute_devices(tm: &TranscriptionManager) -> Result<Vec<String>> {
    Ok(transcribe_compute_devices(&tm.engine)?
        .into_iter()
        .map(|d| {
            let idx = d
                .index
                .map(|i| i.to_string())
                .unwrap_or_else(|| "-".to_string());
            let vram_mb = d.memory_total / (1024 * 1024);
            format!(
                "index={} kind={} name={} vram={}MB",
                idx,
                d.kind,
                d.label(),
                vram_mb
            )
        })
        .collect())
}

/// Map Handy's whisper accelerator setting to a transcribe-cpp [`Backend`].
///
/// `Auto` lets the library pick the best device (with CPU fallback), while
/// `Cpu` forces strict CPU. `Gpu` only remains as the companion setting for an
/// exact device; without a valid exact device it has the retired generic GPU
/// state’s new Auto semantics.
fn select_transcribe_backend(setting: TranscribeAcceleratorSetting) -> Backend {
    match setting {
        TranscribeAcceleratorSetting::Cpu => Backend::Cpu,
        TranscribeAcceleratorSetting::Auto | TranscribeAcceleratorSetting::Gpu => Backend::Auto,
    }
}

/// Resolve the user's persisted GPU choice to the device key the worker
/// should load on. Registry indices and handles are process-local, so
/// settings store a key based on the backend's stable `device_id` (falling
/// back to name for backends such as Metal that do not report one). The
/// worker falls back to automatic selection if that device is gone.
fn resolve_gpu_device(
    setting: TranscribeAcceleratorSetting,
    gpu_device: Option<&str>,
) -> Option<String> {
    if setting != TranscribeAcceleratorSetting::Gpu {
        return None;
    }
    gpu_device.map(str::to_string)
}

#[derive(Serialize, Clone, Debug)]
pub struct GpuDeviceOption {
    pub id: String,
    pub name: String,
    pub total_vram_mb: usize,
}

/// The compute devices the latest worker listed. On a host without GPU
/// access every worker is CPU-only, so it lists no GPU.
fn transcribe_compute_devices(engine: &EngineSupervisor) -> Result<Vec<DeviceInfo>> {
    engine
        .devices()
        .ok_or_else(|| anyhow::anyhow!("compute devices could not be listed (see the log for why)"))
}

fn gpu_device_options(engine: &EngineSupervisor) -> Vec<GpuDeviceOption> {
    // GPU compute devices as the latest worker listed them, so a GPU that
    // comes back is picked up. `id` is a persistent identity key, never the
    // process-local registry index. It uses the backend's device_id where
    // available and its name otherwise (Metal). `total_vram_mb` is 0 when the
    // backend does not report capacity. Empty if listing failed.
    transcribe_compute_devices(engine)
        .unwrap_or_default()
        .into_iter()
        .filter(DeviceInfo::is_gpu)
        .map(|d| GpuDeviceOption {
            id: d.key.clone(),
            name: d.label().to_string(),
            total_vram_mb: (d.memory_total / (1024 * 1024)) as usize,
        })
        .collect()
}

#[derive(Serialize, Clone, Debug)]
pub struct AvailableAccelerators {
    pub transcribe: Vec<String>,
    pub gpu_devices: Vec<GpuDeviceOption>,
}

/// Return the accelerators available to this process on its current host.
pub fn get_available_accelerators(tm: &TranscriptionManager) -> AvailableAccelerators {
    let transcribe_options = vec!["auto".into(), "cpu".into(), "gpu".into()];

    AvailableAccelerators {
        transcribe: transcribe_options,
        gpu_devices: gpu_device_options(&tm.engine),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn languages(codes: &[&str]) -> Vec<String> {
        codes.iter().map(|code| (*code).to_string()).collect()
    }

    #[test]
    fn stt_http_respects_silence_and_only_forwards_explicit_language_hints() {
        let mut settings = AppSettings {
            stt_http_enabled: true,
            stt_http_endpoint: "http://localhost:8000".into(),
            silence_gate_enabled: true,
            ..Default::default()
        };
        assert!(should_skip_audio(&[0.0; 16000], &settings));
        let auto = RunSetup::http(&settings);
        assert!(auto.applied_language_hint.is_none());
        assert_eq!(
            auto.spoken_language(Some("ru")).language.as_deref(),
            Some("ru")
        );
        settings.selected_language = "fr".into();
        let explicit = RunSetup::http(&settings);
        assert_eq!(explicit.applied_language_hint.as_deref(), Some("fr"));
        assert_eq!(
            explicit.spoken_language(None).source,
            LanguageSource::Selected
        );
    }

    #[test]
    fn normal_hosts_preserve_every_transcribe_accelerator_setting() {
        assert_eq!(
            select_transcribe_backend(TranscribeAcceleratorSetting::Auto),
            Backend::Auto
        );
        assert_eq!(
            select_transcribe_backend(TranscribeAcceleratorSetting::Cpu),
            Backend::Cpu
        );
        assert_eq!(
            select_transcribe_backend(TranscribeAcceleratorSetting::Gpu),
            Backend::Auto
        );
    }

    #[test]
    fn optional_text_transform_falls_back_to_raw_text_after_panic() {
        let raw = "原始轉錄。".to_string();
        let result = fail_open_text_transform(raw.clone(), |_| {
            panic!("simulated optional cleanup failure")
        });

        assert_eq!(result, raw);
    }

    #[test]
    fn non_chinese_output_is_never_converted() {
        let settings = AppSettings {
            chinese_script: ChineseScript::TraditionalTw,
            ..Default::default()
        };
        for evidence in [
            OutputLanguageEvidence::ModelDetected("ja".to_string()),
            OutputLanguageEvidence::UserSelected("en".to_string()),
            OutputLanguageEvidence::TranslatedToEnglish,
        ] {
            let result = post_process_transcription_text(
                "学校に行きます".to_string(),
                &settings,
                false,
                &evidence,
                &languages(&["zh", "ja", "en"]),
            );

            assert_eq!(result, "学校に行きます", "{evidence:?}");
        }
    }

    #[test]
    fn mixed_chinese_english_detected_as_english_is_converted() {
        // #2239: Whisper tags mixed Mandarin/English runs as English.
        let settings = AppSettings {
            chinese_script: ChineseScript::TraditionalTw,
            filler_word_removal_enabled: false,
            ..Default::default()
        };
        let result = post_process_transcription_text(
            "欸我跟你说，我今天早上本来想要去咖啡厅工作，结果一打开电脑就发现，Oh my god, I forgot to charge my laptop last night.".to_string(),
            &settings,
            false,
            &OutputLanguageEvidence::ModelDetected("en".to_string()),
            &languages(&["zh", "en", "ja"]),
        );

        assert_eq!(
            result,
            "欸我跟你說，我今天早上本來想要去咖啡廳工作，結果一打開電腦就發現，Oh my god, I forgot to charge my laptop last night."
        );
    }

    #[test]
    fn preview_converts_mixed_text_but_not_japanese() {
        let preview = PreviewScript::new(
            ChineseScript::TraditionalTw,
            &OutputLanguageEvidence::Unknown,
        );
        assert_eq!(
            preview.convert("我跟你说，", "I forgot my laptop"),
            ("我跟你說，".to_string(), "I forgot my laptop".to_string())
        );
        assert_eq!(
            preview.convert("学校に", "行きます"),
            ("学校に".to_string(), "行きます".to_string())
        );
    }

    #[test]
    fn auto_detected_chinese_text_is_converted() {
        let settings = AppSettings {
            chinese_script: ChineseScript::Simplified,
            filler_word_removal_enabled: false,
            ..Default::default()
        };
        let result = post_process_transcription_text(
            "我們今天下午一起去學校圖書館看書，然後再去吃晚飯。".to_string(),
            &settings,
            false,
            &OutputLanguageEvidence::Unknown,
            &languages(&["zh", "en", "ja"]),
        );

        assert_eq!(result, "我们今天下午一起去学校图书馆看书，然后再去吃晚饭。");
    }

    #[test]
    fn portuguese_transcription_does_not_use_english_ui_filler_words() {
        let settings = AppSettings {
            app_language: "en".to_string(),
            selected_language: "pt-BR".to_string(),
            ..Default::default()
        };
        let supported = languages(&["en", "pt"]);
        let evidence =
            resolve_output_language_evidence(&settings, Some("pt"), false, &supported, false);

        let result = post_process_transcription_text(
            "eu vi um carro".to_string(),
            &settings,
            false,
            &evidence,
            &supported,
        );

        assert_eq!(
            evidence,
            OutputLanguageEvidence::UserSelected("pt".to_string())
        );
        assert_eq!(result, "eu vi um carro");
    }

    #[test]
    fn norwegian_alias_is_recorded_as_user_selected_evidence() {
        let settings = AppSettings {
            selected_language: "no".to_string(),
            ..Default::default()
        };

        let evidence = resolve_output_language_evidence(
            &settings,
            Some("nb"),
            false,
            &languages(&["nb"]),
            false,
        );

        assert_eq!(
            evidence,
            OutputLanguageEvidence::UserSelected("nb".to_string())
        );
    }

    #[test]
    fn auto_language_without_detection_skips_gated_filler_removal() {
        let settings = AppSettings {
            selected_language: "auto".to_string(),
            ..Default::default()
        };
        let evidence = resolve_output_language_evidence(
            &settings,
            None,
            false,
            &languages(&["en", "pt"]),
            false,
        );

        // Too short for a reliable text detection, so the gated "um" must
        // survive; the universal "uhm" is removed regardless.
        let result = post_process_transcription_text(
            "um uhm ok".to_string(),
            &settings,
            false,
            &evidence,
            &languages(&["en", "pt"]),
        );

        assert_eq!(evidence, OutputLanguageEvidence::Unknown);
        assert_eq!(result, "um ok");
    }

    #[test]
    fn unknown_evidence_with_confident_text_detection_removes_gated_fillers() {
        let settings = AppSettings {
            selected_language: "auto".to_string(),
            ..Default::default()
        };

        let result = post_process_transcription_text(
            "um so the weather forecast said it would probably rain throughout the whole weekend"
                .to_string(),
            &settings,
            false,
            &OutputLanguageEvidence::Unknown,
            &languages(&["en", "pt", "es", "de"]),
        );

        assert_eq!(
            result,
            "so the weather forecast said it would probably rain throughout the whole weekend"
        );
    }

    #[test]
    fn unknown_evidence_with_portuguese_text_preserves_um() {
        let settings = AppSettings {
            selected_language: "auto".to_string(),
            ..Default::default()
        };

        let result = post_process_transcription_text(
            "eu vi um carro na rua ontem de manhã quando fui ao mercado".to_string(),
            &settings,
            false,
            &OutputLanguageEvidence::Unknown,
            &languages(&["en", "pt", "es", "de"]),
        );

        assert_eq!(
            result,
            "eu vi um carro na rua ontem de manhã quando fui ao mercado"
        );
    }

    #[test]
    fn model_detected_language_upgrades_unknown_evidence_only() {
        assert_eq!(
            with_model_detected_language(OutputLanguageEvidence::Unknown, Some("en".to_string())),
            OutputLanguageEvidence::ModelDetected("en".to_string())
        );
        assert_eq!(
            with_model_detected_language(OutputLanguageEvidence::Unknown, Some("auto".to_string())),
            OutputLanguageEvidence::Unknown
        );
        assert_eq!(
            with_model_detected_language(OutputLanguageEvidence::Unknown, None),
            OutputLanguageEvidence::Unknown
        );
        assert_eq!(
            with_model_detected_language(
                OutputLanguageEvidence::UserSelected("pt".to_string()),
                Some("en".to_string())
            ),
            OutputLanguageEvidence::UserSelected("pt".to_string())
        );
    }

    #[test]
    fn auto_language_uses_single_language_model_as_evidence() {
        let settings = AppSettings {
            selected_language: "auto".to_string(),
            ..Default::default()
        };

        let evidence =
            resolve_output_language_evidence(&settings, None, false, &languages(&["en"]), false);

        assert_eq!(
            evidence,
            OutputLanguageEvidence::ModelConstrained("en".to_string())
        );
    }

    #[test]
    fn unsupported_explicit_language_uses_model_fallback_as_evidence() {
        let settings = AppSettings {
            selected_language: "pt".to_string(),
            ..Default::default()
        };

        let evidence = resolve_output_language_evidence(
            &settings,
            Some("en"),
            false,
            &languages(&["en", "de"]),
            false,
        );

        assert_eq!(
            evidence,
            OutputLanguageEvidence::ModelConstrained("en".to_string())
        );
    }

    #[test]
    fn ignored_user_language_is_not_output_evidence() {
        let settings = AppSettings {
            // Parakeet V3 ignores language hints and auto-detects even when a
            // selection from the previously active model remains persisted.
            selected_language: "en".to_string(),
            ..Default::default()
        };
        let supported = languages(&["en", "de", "pt"]);

        let evidence = resolve_output_language_evidence(&settings, None, false, &supported, false);
        assert_eq!(evidence, OutputLanguageEvidence::Unknown);

        let result = post_process_transcription_text(
            "eu vi um carro".to_string(),
            &settings,
            false,
            &evidence,
            &supported,
        );
        assert_eq!(result, "eu vi um carro");
    }

    #[test]
    fn unapplied_transcribe_cpp_language_is_not_output_evidence() {
        let settings = AppSettings {
            selected_language: "en".to_string(),
            ..Default::default()
        };
        let supported = languages(&[]);
        let plan = transcribe_cpp_run_plan(false, "en", &supported, false);

        assert_eq!(plan.language, None);
        assert_eq!(
            resolve_output_language_evidence(
                &settings,
                plan.language.as_deref(),
                false,
                &supported,
                false,
            ),
            OutputLanguageEvidence::Unknown
        );
    }

    #[test]
    fn translated_output_is_treated_as_english() {
        let settings = AppSettings {
            selected_language: "pt".to_string(),
            ..Default::default()
        };

        let evidence = resolve_output_language_evidence(
            &settings,
            Some("pt"),
            false,
            &languages(&["en", "pt"]),
            true,
        );

        assert_eq!(evidence, OutputLanguageEvidence::TranslatedToEnglish);
    }

    #[test]
    fn transcribe_cpp_run_plan_skips_english_translation() {
        let plan = transcribe_cpp_run_plan(true, "en", &languages(&["en", "es"]), true);

        assert!(matches!(plan.task, Task::Transcribe));
        assert_eq!(plan.language.as_deref(), Some("en"));
        assert_eq!(plan.target_language, None);
    }

    #[test]
    fn transcribe_cpp_run_plan_translates_supported_non_english() {
        let plan = transcribe_cpp_run_plan(true, "es", &languages(&["en", "es"]), true);

        assert!(matches!(plan.task, Task::Translate));
        assert_eq!(plan.language.as_deref(), Some("es"));
        assert_eq!(plan.target_language.as_deref(), Some("en"));
    }

    #[test]
    fn transcribe_cpp_run_plan_requires_model_translation_support() {
        let plan = transcribe_cpp_run_plan(true, "es", &languages(&["en", "es"]), false);

        assert!(matches!(plan.task, Task::Transcribe));
        assert_eq!(plan.language.as_deref(), Some("es"));
        assert_eq!(plan.target_language, None);
    }

    #[test]
    fn fuzzy_correction_is_skipped_exactly_when_vocabulary_was_sent() {
        let settings = AppSettings {
            selected_language: "en".to_string(),
            custom_words: vec!["Handy".to_string()],
            ..Default::default()
        };
        let evidence = OutputLanguageEvidence::UserSelected("en".to_string());
        let supported = languages(&["en"]);

        // The model was already prompted with the term: leave its output alone.
        let prompted = post_process_transcription_text(
            "i use handy every day".to_string(),
            &settings,
            true,
            &evidence,
            &supported,
        );
        assert_eq!(prompted, "i use handy every day");

        // No vocabulary sent: the fuzzy post-correction fixes the casing.
        let corrected = post_process_transcription_text(
            "i use handy every day".to_string(),
            &settings,
            false,
            &evidence,
            &supported,
        );
        assert_eq!(corrected, "i use Handy every day");
    }

    #[test]
    fn custom_words_read_back_are_not_a_transcript() {
        let words = [
            "Handy",
            "Qwen",
            "VRAM",
            "Claude",
            "Opus",
            "Codex",
            "GPT-6.1 Sol",
        ]
        .map(String::from);

        // The shapes Qwen3-ASR returned for recordings of room noise (#2498).
        for echo in [
            "Handy Qwen VRAM Claude Opus Codex GPT-6.1 Sol.",
            "手 Handy Qwen VRAM Claude Opus Codex GPT-6.1 Sol.",
            // Only the end of the list, as with a long one.
            "Claude Opus Codex GPT-6.1 Sol",
            // With a word of its own in front.
            "Ich bin ein Handy Qwen VRAM Claude Opus Codex GPT-6.1 Sol",
        ] {
            assert!(echoes_vocabulary(echo, &words), "{echo}");
        }

        for speech in [
            "",
            "Okay.",
            "I asked Claude to compare Opus and Codex on my Handy fork.",
            // Too few of them to tell from someone saying them.
            "Claude Opus",
            "GPT-6.1 Sol",
            // Not the order of the list.
            "Codex, Opus, Claude",
        ] {
            assert!(!echoes_vocabulary(speech, &words), "{speech}");
        }
        assert!(!echoes_vocabulary("Handy Qwen VRAM", &[]));
    }

    #[test]
    fn ephemeral_context_hints_prompt_stt_but_never_fuzzy_replace_transcripts() {
        let words = vocabulary_for_model(
            true,
            &["Handy".to_string()],
            &["handy".to_string(), "GitHub".to_string(), "".to_string()],
        );
        assert_eq!(words, vec!["Handy".to_string(), "GitHub".to_string()]);
        assert!(
            vocabulary_for_model(false, &["Handy".to_string()], &["GitHub".to_string()]).is_empty()
        );

        let settings = AppSettings {
            selected_language: "en".to_string(),
            ephemeral_context_words: vec!["GitHub".to_string(), "Kubernetes".to_string()],
            ..Default::default()
        };
        assert!(serde_json::to_value(&settings)
            .unwrap()
            .get("ephemeral_context_words")
            .is_none());
        let evidence = OutputLanguageEvidence::UserSelected("en".to_string());
        let supported = languages(&["en"]);
        let unchanged = post_process_transcription_text(
            "use github and kubernetes".to_string(),
            &settings,
            false,
            &evidence,
            &supported,
        );
        assert_eq!(unchanged, "use github and kubernetes");
    }
}

impl Drop for TranscriptionManager {
    fn drop(&mut self) {
        // Skip shutdown unless this is the very last clone. TranscriptionManager
        // is cloned by initiate_model_load() and the watcher thread — those
        // clones dropping must not kill the watcher. The watcher thread holds
        // its own clone, so current_model_id's strong_count is always >= 2 while
        // the watcher is alive. (current_model_id is only ever cloned along with
        // the manager; shutdown_signal is not, since the watcher also holds a
        // standalone clone of it.) When it reaches 1, only this instance
        // remains and we can safely shut down.
        if Arc::strong_count(&self.current_model_id) > 1 {
            return;
        }

        // Signal the watcher thread to shutdown
        self.shutdown_signal.store(true, Ordering::Relaxed);

        // Wait for the thread to finish gracefully.
        // Use match instead of unwrap to avoid panicking if the mutex is
        // poisoned — a panic inside Drop calls abort().
        let mut guard = match self.watcher_handle.lock() {
            Ok(g) => g,
            Err(e) => {
                warn!("Recovered poisoned watcher_handle mutex during TranscriptionManager drop — a panic occurred earlier this session");
                e.into_inner()
            }
        };
        if let Some(handle) = guard.take() {
            if let Err(e) = handle.join() {
                warn!("Failed to join idle watcher thread: {:?}", e);
            } else {
                debug!("Idle watcher thread joined successfully");
            }
        }
    }
}
