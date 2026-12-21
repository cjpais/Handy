//! Continuous full-duplex listening session: microphone capture -> WebRTC AEC3
//! -> Silero VAD -> <150 ms barge-in -> two-stage RU/EN endpointing -> local
//! deterministic voice commands and event stream.

use super::{
    aec::{create_echo_canceller, AecMode, EchoCanceller, FarEndRing, VOICE_SAMPLE_RATE},
    commands::{classify_utterance, VoiceCommand},
    endpointing::{is_likely_incomplete, EndpointConfig, EndpointEvent, TurnEndpointTracker},
    tts::TtsManager,
};
use crate::runtime::Backend as EngineContext;
use crate::{
    audio_toolkit::vad::VoiceActivityDetector,
    managers::{audio::create_detector, transcription::TranscriptionManager},
    settings::{get_settings, VadBackend},
};
use chrono::Utc;
use handy_recorder::{AudioChunk, Channels, Recorder, RecorderConfig, Sink};
use log::{debug, info, warn};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::Duration,
};

const MAX_EVENT_HISTORY: usize = 256;
// A NaN bit pattern keeps pause and callback updates on the same atomic.
const PAUSED_INPUT_LEVEL: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceSessionState {
    Off,
    Listening,
    UserSpeaking,
    Transcribing,
    Paused,
    SuspendedForDictation,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct StartSessionRequest {
    pub aec_mode: Option<AecMode>,
    pub fast_silence_ms: Option<u64>,
    pub incomplete_silence_ms: Option<u64>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct VoiceSessionStatus {
    pub state: VoiceSessionState,
    pub active: bool,
    pub active_microphone: Option<String>,
    pub input_level: f32,
    pub epoch: u64,
    pub aec_mode: AecMode,
    pub latest_event_seq: u64,
    pub barge_in_count: u64,
    pub committed_turns: u64,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct VoiceEvent {
    pub seq: u64,
    pub epoch: u64,
    pub timestamp_ms: i64,
    #[serde(flatten)]
    pub kind: VoiceEventKind,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VoiceEventKind {
    SessionStarted {
        aec_mode: AecMode,
    },
    SessionStopped,
    BargeIn {
        tts_paused: bool,
    },
    Command {
        command: VoiceCommand,
    },
    UserTurn {
        text: String,
        is_correction: bool,
        interrupted_spoken_text: Option<String>,
    },
    CancelExecution,
    Error {
        message: String,
    },
}

/// Decodes a 16 kHz mono speech clip into text. Abstracted for deterministic tests.
pub trait UtteranceDecoder: Send + Sync {
    fn decode(&self, samples: Vec<f32>) -> Result<String, String>;
}

struct HandyUtteranceDecoder {
    tm: Arc<TranscriptionManager>,
}

impl UtteranceDecoder for HandyUtteranceDecoder {
    fn decode(&self, samples: Vec<f32>) -> Result<String, String> {
        if !self.tm.is_model_loaded() {
            self.tm.initiate_model_load(false);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !self.tm.is_model_loaded() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
        self.tm
            .transcribe(samples)
            .map_err(|error| format!("Voice transcription failed: {error}"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrackerDirective {
    ExtendNaturalPause,
    MarkCommitted,
}

enum DecodeWork {
    Check {
        audio: Vec<f32>,
        barge_in_paused_tts: bool,
        generation: u64,
    },
    Commit {
        audio: Vec<f32>,
        barge_in_paused_tts: bool,
        generation: u64,
    },
    FalseAlarm {
        barge_in_paused_tts: bool,
        generation: u64,
    },
}

struct InputMeter {
    microphone: String,
    level: Arc<AtomicU32>,
}

struct SessionInner {
    input_meter: Option<InputMeter>,
    input_meter_paused: bool,
    state: VoiceSessionState,
    aec_mode: AecMode,
    endpoint_config: EndpointConfig,
    events: VecDeque<VoiceEvent>,
    next_seq: u64,
    barge_in_count: u64,
    committed_turns: u64,
    last_error: Option<String>,
    /// True when the user started Voice Mode and wants it restored after dictation ends.
    desired_active: bool,
}

impl Default for SessionInner {
    fn default() -> Self {
        Self {
            input_meter: None,
            input_meter_paused: false,
            state: VoiceSessionState::Off,
            aec_mode: AecMode::WebRtcAec3,
            endpoint_config: EndpointConfig::default(),
            events: VecDeque::with_capacity(MAX_EVENT_HISTORY),
            next_seq: 1,
            barge_in_count: 0,
            committed_turns: 0,
            last_error: None,
            desired_active: false,
        }
    }
}

impl SessionInner {
    fn set_input_meter_paused(&mut self, paused: bool) {
        self.input_meter_paused = paused;
        if let Some(meter) = &self.input_meter {
            let bits = if paused {
                PAUSED_INPUT_LEVEL
            } else {
                0.0_f32.to_bits()
            };
            meter.level.store(bits, Ordering::Relaxed);
        }
    }
}

struct RunningCapture {
    recorder: Recorder<VoiceSink>,
    stop_worker: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

struct VoiceSink {
    app: Option<EngineContext>,
    input_level: Arc<AtomicU32>,
    aec: Box<dyn EchoCanceller>,
    vad: Box<dyn VoiceActivityDetector>,
    vad_frame_samples: usize,
    vad_pending: Vec<f32>,
    aec_out: Vec<f32>,
    tracker: TurnEndpointTracker,
    tts: Arc<TtsManager>,
    shared: Arc<SessionShared>,
    work_tx: mpsc::SyncSender<DecodeWork>,
    directive_rx: mpsc::Receiver<TrackerDirective>,
    generation: u64,
    barge_in_paused_tts: bool,
    awaiting_check: bool,
}

impl VoiceSink {
    fn drain_directives(&mut self) {
        while let Ok(directive) = self.directive_rx.try_recv() {
            self.awaiting_check = false;
            match directive {
                TrackerDirective::ExtendNaturalPause => {
                    self.tracker.extend_for_natural_pause();
                }
                TrackerDirective::MarkCommitted => {
                    self.tracker.mark_committed();
                    self.barge_in_paused_tts = false;
                }
            }
        }
    }
}

impl Sink for VoiceSink {
    fn process_chunk(&mut self, chunk: AudioChunk<'_>) {
        self.drain_directives();

        let real = &chunk.samples[..chunk.valid_frames];
        if real.is_empty() {
            return;
        }

        let previous_level = self.input_level.load(Ordering::Relaxed);
        if previous_level != PAUSED_INPUT_LEVEL {
            let sum_squares = real.iter().map(|sample| sample * sample).sum::<f32>();
            let rms = (sum_squares / real.len() as f32).sqrt();
            if rms.is_finite() {
                let peak = real
                    .iter()
                    .map(|sample| sample.abs())
                    .fold(0.0_f32, f32::max);
                if let Some(app) = &self.app {
                    crate::events::update_mic_level(app, rms, peak);
                }
                let smoothed = f32::from_bits(previous_level) * 0.8 + rms.min(1.0) * 0.2;
                let _ = self.input_level.compare_exchange(
                    previous_level,
                    smoothed.to_bits(),
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                );
            }
        }

        self.aec_out.clear();
        self.aec.process_capture_16k(real, &mut self.aec_out);
        self.vad_pending.extend_from_slice(&self.aec_out);

        while self.vad_pending.len() >= self.vad_frame_samples {
            let frame: Vec<f32> = self.vad_pending.drain(..self.vad_frame_samples).collect();
            let voiced = self.vad.is_voice(&frame).unwrap_or(false);
            let tts_speaking = self.tts.status().speaking;

            for event in self.tracker.observe(&frame, voiced, tts_speaking) {
                match event {
                    EndpointEvent::BargeIn => {
                        let paused = self.tts.pause().paused;
                        self.barge_in_paused_tts = paused;
                        self.shared.record_barge_in(paused);
                    }
                    EndpointEvent::SpeechStart => {
                        self.shared.set_speaking_if_listening();
                    }
                    EndpointEvent::CheckTurnEnd { audio } => {
                        if self.awaiting_check {
                            continue;
                        }
                        self.awaiting_check = true;
                        let _ = self.work_tx.try_send(DecodeWork::Check {
                            audio,
                            barge_in_paused_tts: self.barge_in_paused_tts,
                            generation: self.generation,
                        });
                    }
                    EndpointEvent::CommitTurn { audio } => {
                        self.awaiting_check = false;
                        let barge_in = self.barge_in_paused_tts;
                        self.barge_in_paused_tts = false;
                        let _ = self.work_tx.try_send(DecodeWork::Commit {
                            audio,
                            barge_in_paused_tts: barge_in,
                            generation: self.generation,
                        });
                    }
                    EndpointEvent::FalseAlarm => {
                        self.awaiting_check = false;
                        let barge_in = self.barge_in_paused_tts;
                        self.barge_in_paused_tts = false;
                        let _ = self.work_tx.try_send(DecodeWork::FalseAlarm {
                            barge_in_paused_tts: barge_in,
                            generation: self.generation,
                        });
                    }
                }
            }
        }
    }
}

struct SessionShared {
    inner: Mutex<SessionInner>,
    generation: AtomicU64,
    event_tx: tokio::sync::broadcast::Sender<VoiceEvent>,
}

impl SessionShared {
    fn new() -> Arc<Self> {
        let (event_tx, _) = tokio::sync::broadcast::channel(128);
        Arc::new(Self {
            inner: Mutex::new(SessionInner::default()),
            generation: AtomicU64::new(0),
            event_tx,
        })
    }

    fn emit_locked(&self, inner: &mut SessionInner, epoch: u64, kind: VoiceEventKind) {
        let event = VoiceEvent {
            seq: inner.next_seq,
            epoch,
            timestamp_ms: Utc::now().timestamp_millis(),
            kind,
        };
        inner.next_seq += 1;
        if inner.events.len() >= MAX_EVENT_HISTORY {
            inner.events.pop_front();
        }
        inner.events.push_back(event.clone());
        let _ = self.event_tx.send(event);
    }

    fn record_barge_in(&self, tts_paused: bool) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.barge_in_count += 1;
        if matches!(
            inner.state,
            VoiceSessionState::Listening | VoiceSessionState::UserSpeaking
        ) {
            inner.state = VoiceSessionState::UserSpeaking;
        }
        let epoch = self.generation.load(Ordering::Acquire);
        self.emit_locked(&mut inner, epoch, VoiceEventKind::BargeIn { tts_paused });
    }

    fn set_speaking_if_listening(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.state == VoiceSessionState::Listening {
            inner.state = VoiceSessionState::UserSpeaking;
        }
    }
}

pub struct VoiceSessionManager {
    app: Option<EngineContext>,
    tts: Arc<TtsManager>,
    far_end: Arc<FarEndRing>,
    shared: Arc<SessionShared>,
    capture: Mutex<Option<RunningCapture>>,
}

impl VoiceSessionManager {
    pub fn new(app: EngineContext, tts: Arc<TtsManager>) -> Self {
        Self {
            app: Some(app),
            tts,
            far_end: FarEndRing::new(),
            shared: SessionShared::new(),
            capture: Mutex::new(None),
        }
    }

    #[cfg(test)]
    pub(crate) fn new_for_test(tts: Arc<TtsManager>) -> Self {
        Self {
            app: None,
            tts,
            far_end: FarEndRing::new(),
            shared: SessionShared::new(),
            capture: Mutex::new(None),
        }
    }

    pub fn is_active(&self) -> bool {
        let inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.desired_active && inner.state != VoiceSessionState::Off
    }

    pub fn start(&self, request: StartSessionRequest) -> Result<VoiceSessionStatus, String> {
        let app = self
            .app
            .as_ref()
            .ok_or_else(|| "VoiceSessionManager has no EngineContext".to_string())?;
        let settings = get_settings(app);
        let aec_mode = request.aec_mode.unwrap_or(settings.voice_aec_mode);
        let endpoint_config = EndpointConfig {
            fast_silence_ms: request
                .fast_silence_ms
                .unwrap_or(settings.voice_fast_silence_ms)
                .clamp(350, 1500),
            incomplete_silence_ms: request
                .incomplete_silence_ms
                .unwrap_or(settings.voice_incomplete_silence_ms)
                .clamp(1200, 4000),
            ..EndpointConfig::default()
        };

        let mut capture = self.capture.lock().unwrap_or_else(|e| e.into_inner());
        self.stop_capture_only(&mut capture);

        let generation = self.shared.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let (running, meter) = match self.open_capture(app, aec_mode, endpoint_config, generation) {
            Ok(capture) => capture,
            Err(error) => {
                let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.state = VoiceSessionState::Off;
                inner.desired_active = false;
                inner.input_meter_paused = false;
                inner.last_error = Some(error.clone());
                self.tts.set_far_end_tap(None);
                return Err(error);
            }
        };

        let far_end = Arc::clone(&self.far_end);
        far_end.clear();
        self.tts
            .set_far_end_tap(Some(Arc::new(move |samples, rate| {
                far_end.push_from_playback(samples, rate);
            })));

        *capture = Some(running);

        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.state = VoiceSessionState::Listening;
        inner.input_meter = Some(meter);
        inner.input_meter_paused = false;
        inner.aec_mode = aec_mode;
        inner.endpoint_config = endpoint_config;
        inner.desired_active = true;
        inner.last_error = None;
        self.shared.emit_locked(
            &mut inner,
            generation,
            VoiceEventKind::SessionStarted { aec_mode },
        );
        let status = self.status_locked(&inner);
        info!("Voice conversation session started (aec={aec_mode:?}, generation={generation})");
        Ok(status)
    }

    pub fn stop(&self) -> VoiceSessionStatus {
        let mut capture = self.capture.lock().unwrap_or_else(|e| e.into_inner());
        self.tts.set_far_end_tap(None);
        self.far_end.clear();
        self.stop_capture_only(&mut capture);
        let generation = self.shared.generation.fetch_add(1, Ordering::AcqRel) + 1;

        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        let was_on = inner.state != VoiceSessionState::Off;
        inner.state = VoiceSessionState::Off;
        inner.desired_active = false;
        inner.input_meter_paused = false;
        if was_on {
            self.shared
                .emit_locked(&mut inner, generation, VoiceEventKind::SessionStopped);
            info!("Voice conversation session stopped");
        }
        self.status_locked(&inner)
    }

    /// Release the voice microphone cleanly while manual dictation owns the mic.
    pub fn suspend_for_dictation(&self) {
        let mut capture = self.capture.lock().unwrap_or_else(|e| e.into_inner());
        let should_suspend = {
            let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.desired_active && inner.state != VoiceSessionState::SuspendedForDictation {
                inner.state = VoiceSessionState::SuspendedForDictation;
                true
            } else {
                false
            }
        };
        if should_suspend {
            self.stop_capture_only(&mut capture);
            debug!("Voice session suspended for manual dictation");
        }
    }

    /// Re-attach continuous listening after manual dictation returns to idle.
    pub fn resume_after_dictation(&self) {
        let mut capture = self.capture.lock().unwrap_or_else(|e| e.into_inner());
        let resume_cfg = {
            let inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.desired_active && inner.state == VoiceSessionState::SuspendedForDictation {
                Some((inner.aec_mode, inner.endpoint_config))
            } else {
                None
            }
        };
        let Some((aec_mode, endpoint_config)) = resume_cfg else {
            return;
        };
        let Some(app) = &self.app else {
            return;
        };

        let generation = self.shared.generation.fetch_add(1, Ordering::AcqRel) + 1;
        match self.open_capture(app, aec_mode, endpoint_config, generation) {
            Ok((running, meter)) => {
                *capture = Some(running);
                let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.input_meter_paused {
                    meter.level.store(PAUSED_INPUT_LEVEL, Ordering::Relaxed);
                }
                inner.input_meter = Some(meter);
                if inner.desired_active {
                    inner.state = VoiceSessionState::Listening;
                }
                debug!("Voice session resumed after manual dictation");
            }
            Err(error) => {
                warn!("Failed to resume voice session after dictation: {error}");
                crate::notices::raise(
                    app,
                    crate::notices::Notice::new(
                        crate::notices::NoticeCode::RecordingFailed,
                        crate::notices::NoticeSource::Dictation,
                    )
                    .with_detail(error.clone()),
                );
                let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.last_error = Some(error.clone());
                inner.state = VoiceSessionState::Off;
                inner.desired_active = false;
                self.shared.emit_locked(
                    &mut inner,
                    generation,
                    VoiceEventKind::Error { message: error },
                );
            }
        }
    }

    /// Pause listening so decoded speech cannot reach the conversation LLM.
    pub fn pause_listening(&self) {
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(
            inner.state,
            VoiceSessionState::Off | VoiceSessionState::SuspendedForDictation
        ) {
            return;
        }
        inner.state = VoiceSessionState::Paused;
        inner.set_input_meter_paused(true);
    }

    /// Clear `VoiceSessionState::Paused`, including pauses started by voice command.
    pub fn resume_listening(&self) {
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.state == VoiceSessionState::Paused {
            inner.state = VoiceSessionState::Listening;
            inner.set_input_meter_paused(false);
        }
    }

    pub fn status(&self) -> VoiceSessionStatus {
        let inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        self.status_locked(&inner)
    }

    pub fn poll_events(&self, since_seq: u64, limit: usize) -> Vec<VoiceEvent> {
        let inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .events
            .iter()
            .filter(|ev| ev.seq > since_seq)
            .take(limit)
            .cloned()
            .collect()
    }

    pub fn subscribe_events(&self) -> tokio::sync::broadcast::Receiver<VoiceEvent> {
        self.shared.event_tx.subscribe()
    }

    fn status_locked(&self, inner: &SessionInner) -> VoiceSessionStatus {
        VoiceSessionStatus {
            state: inner.state,
            active: inner.state != VoiceSessionState::Off,
            active_microphone: inner
                .input_meter
                .as_ref()
                .map(|meter| meter.microphone.clone()),
            input_level: inner
                .input_meter
                .as_ref()
                .map(|meter| meter.level.load(Ordering::Relaxed))
                .filter(|bits| *bits != PAUSED_INPUT_LEVEL)
                .map_or(0.0, f32::from_bits),
            epoch: self.shared.generation.load(Ordering::Acquire),
            aec_mode: inner.aec_mode,
            latest_event_seq: inner.next_seq.saturating_sub(1),
            barge_in_count: inner.barge_in_count,
            committed_turns: inner.committed_turns,
            last_error: inner.last_error.clone(),
        }
    }

    fn stop_capture_only(&self, capture: &mut Option<RunningCapture>) {
        self.shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .input_meter = None;
        if let Some(mut running) = capture.take() {
            running.stop_worker.store(true, Ordering::Release);
            let _ = running.recorder.stop();
            let _ = running.recorder.close();
            if let Some(worker) = running.worker.take() {
                let _ = worker.join();
            }
        }
    }

    fn open_capture(
        &self,
        app: &EngineContext,
        aec_mode: AecMode,
        endpoint_config: EndpointConfig,
        generation: u64,
    ) -> Result<(RunningCapture, InputMeter), String> {
        let settings = get_settings(app);
        if let Some(tm) = app.try_state::<Arc<TranscriptionManager>>() {
            tm.initiate_model_load(true);
        }
        let vad: Box<dyn VoiceActivityDetector> = create_detector(VadBackend::Silero, app)
            .map_err(|e| format!("Failed to initialize Silero VAD for Voice Mode: {e}"))?;
        let vad_frame_samples = vad.frame_samples();
        let aec = create_echo_canceller(aec_mode, Arc::clone(&self.far_end))?;

        let device_id = settings.selected_microphone.as_deref().and_then(|name| {
            handy_recorder::list_input_devices()
                .ok()?
                .into_iter()
                .find(|d| d.name == name)
                .map(|d| d.id)
        });
        let config = RecorderConfig {
            device: device_id,
            channels: settings
                .selected_channel
                .map_or(Channels::MixToMono, Channels::Only),
            frames_per_chunk: Some(vad_frame_samples),
            take_headset: settings.airpods_mode,
            ..RecorderConfig::speech()
        };

        let recorder = Recorder::open(config)
            .map_err(|e| format!("Failed to open microphone for Voice Mode: {e}"))?;

        let microphone = [
            Some(recorder.info().device.name.as_str()),
            settings.selected_microphone.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|name| !name.is_empty() && !name.eq_ignore_ascii_case("default"))
        .unwrap_or("Default");
        let meter = InputMeter {
            microphone: microphone.to_owned(),
            level: Arc::new(AtomicU32::new(0.0_f32.to_bits())),
        };

        let (work_tx, work_rx) = mpsc::sync_channel::<DecodeWork>(4);
        let (directive_tx, directive_rx) = mpsc::channel::<TrackerDirective>();
        let stop_worker = Arc::new(AtomicBool::new(false));

        let tm = app.state::<Arc<TranscriptionManager>>().clone();
        let decoder: Arc<dyn UtteranceDecoder> = Arc::new(HandyUtteranceDecoder { tm });

        let worker_shared = Arc::clone(&self.shared);
        let worker_tts = Arc::clone(&self.tts);
        let worker_stop = Arc::clone(&stop_worker);
        let worker = thread::Builder::new()
            .name("voice-stt-worker".into())
            .spawn(move || {
                run_decode_worker(
                    work_rx,
                    directive_tx,
                    worker_shared,
                    worker_tts,
                    decoder,
                    worker_stop,
                );
            })
            .map_err(|e| format!("Failed to spawn voice STT worker: {e}"))?;

        let sink = VoiceSink {
            app: self.app.clone(),
            input_level: Arc::clone(&meter.level),
            aec,
            vad,
            vad_frame_samples,
            vad_pending: Vec::with_capacity(vad_frame_samples * 2),
            aec_out: Vec::with_capacity(vad_frame_samples * 2),
            tracker: TurnEndpointTracker::new(endpoint_config),
            tts: Arc::clone(&self.tts),
            shared: Arc::clone(&self.shared),
            work_tx,
            directive_rx,
            generation,
            barge_in_paused_tts: false,
            awaiting_check: false,
        };

        if let Err(err) = recorder.start(sink) {
            stop_worker.store(true, Ordering::Release);
            let _ = recorder.close();
            let _ = worker.join();
            return Err(format!("Failed to start Voice Mode capture: {}", err.error));
        }

        let _ = VOICE_SAMPLE_RATE;
        Ok((
            RunningCapture {
                recorder,
                stop_worker,
                worker: Some(worker),
            },
            meter,
        ))
    }

    #[cfg(test)]
    fn process_decoded_for_test(
        &self,
        text: &str,
        allow_pause_extend: bool,
        barge_in_paused_tts: bool,
    ) -> Option<TrackerDirective> {
        let generation = self.shared.generation.load(Ordering::Acquire);
        handle_decoded_text(
            &self.shared,
            &self.tts,
            text,
            allow_pause_extend,
            barge_in_paused_tts,
            generation,
        )
    }
}

impl Drop for VoiceSessionManager {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_decode_worker(
    work_rx: mpsc::Receiver<DecodeWork>,
    directive_tx: mpsc::Sender<TrackerDirective>,
    shared: Arc<SessionShared>,
    tts: Arc<TtsManager>,
    decoder: Arc<dyn UtteranceDecoder>,
    stop: Arc<AtomicBool>,
) {
    while !stop.load(Ordering::Acquire) {
        let work = match work_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(work) => work,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };

        let current_gen = shared.generation.load(Ordering::Acquire);
        match work {
            DecodeWork::FalseAlarm {
                barge_in_paused_tts,
                generation,
            } => {
                if generation != current_gen {
                    continue;
                }
                if barge_in_paused_tts {
                    let _ = tts.resume();
                }
                let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.state == VoiceSessionState::UserSpeaking {
                    inner.state = VoiceSessionState::Listening;
                }
            }
            DecodeWork::Check {
                audio,
                barge_in_paused_tts,
                generation,
            } => {
                if generation != current_gen {
                    continue;
                }
                set_transcribing(&shared);
                match decoder.decode(audio) {
                    Ok(text) => {
                        if let Some(directive) = handle_decoded_text(
                            &shared,
                            &tts,
                            &text,
                            true,
                            barge_in_paused_tts,
                            generation,
                        ) {
                            let _ = directive_tx.send(directive);
                        }
                    }
                    Err(error) => {
                        record_decode_error(&shared, generation, error);
                        let _ = directive_tx.send(TrackerDirective::MarkCommitted);
                    }
                }
            }
            DecodeWork::Commit {
                audio,
                barge_in_paused_tts,
                generation,
            } => {
                if generation != current_gen {
                    continue;
                }
                set_transcribing(&shared);
                match decoder.decode(audio) {
                    Ok(text) => {
                        let _ = handle_decoded_text(
                            &shared,
                            &tts,
                            &text,
                            false,
                            barge_in_paused_tts,
                            generation,
                        );
                    }
                    Err(error) => {
                        record_decode_error(&shared, generation, error);
                    }
                }
            }
        }
    }
}

fn set_transcribing(shared: &SessionShared) {
    let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
    if matches!(
        inner.state,
        VoiceSessionState::Listening | VoiceSessionState::UserSpeaking
    ) {
        inner.state = VoiceSessionState::Transcribing;
    }
}

fn record_decode_error(shared: &SessionShared, generation: u64, error: String) {
    warn!("{error}");
    let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
    inner.last_error = Some(error.clone());
    if inner.state == VoiceSessionState::Transcribing {
        inner.state = VoiceSessionState::Listening;
    }
    shared.emit_locked(
        &mut inner,
        generation,
        VoiceEventKind::Error { message: error },
    );
}

/// Core pure decision router for a decoded voice utterance.
fn handle_decoded_text(
    shared: &SessionShared,
    tts: &TtsManager,
    raw_text: &str,
    allow_pause_extend: bool,
    barge_in_paused_tts: bool,
    generation: u64,
) -> Option<TrackerDirective> {
    let trimmed = raw_text.trim();
    if trimmed.is_empty() {
        if barge_in_paused_tts {
            let _ = tts.resume();
        }
        let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(
            inner.state,
            VoiceSessionState::UserSpeaking | VoiceSessionState::Transcribing
        ) {
            inner.state = VoiceSessionState::Listening;
        }
        return Some(TrackerDirective::MarkCommitted);
    }

    let command = classify_utterance(trimmed);

    // While paused, only ResumeConversation and CancelExecution act; ignore side chatter.
    let is_paused =
        shared.inner.lock().unwrap_or_else(|e| e.into_inner()).state == VoiceSessionState::Paused;
    if is_paused
        && !matches!(
            command,
            VoiceCommand::ResumeConversation | VoiceCommand::CancelExecution
        )
    {
        return Some(TrackerDirective::MarkCommitted);
    }

    match command {
        VoiceCommand::StopSpeaking => {
            let _ = tts.stop_now("voice_stop");
            let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.state = VoiceSessionState::Listening;
            shared.emit_locked(
                &mut inner,
                generation,
                VoiceEventKind::Command {
                    command: VoiceCommand::StopSpeaking,
                },
            );
            Some(TrackerDirective::MarkCommitted)
        }
        VoiceCommand::PauseConversation => {
            let _ = tts.pause();
            let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.state = VoiceSessionState::Paused;
            inner.set_input_meter_paused(true);
            shared.emit_locked(
                &mut inner,
                generation,
                VoiceEventKind::Command {
                    command: VoiceCommand::PauseConversation,
                },
            );
            Some(TrackerDirective::MarkCommitted)
        }
        VoiceCommand::ResumeConversation => {
            let _ = tts.resume();
            let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.state = VoiceSessionState::Listening;
            inner.set_input_meter_paused(false);
            shared.emit_locked(
                &mut inner,
                generation,
                VoiceEventKind::Command {
                    command: VoiceCommand::ResumeConversation,
                },
            );
            Some(TrackerDirective::MarkCommitted)
        }
        VoiceCommand::CancelExecution => {
            // Execution cancellation is independent of speech playback.
            if barge_in_paused_tts {
                let _ = tts.resume();
            }
            let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.state != VoiceSessionState::Paused {
                inner.state = VoiceSessionState::Listening;
            }
            shared.emit_locked(&mut inner, generation, VoiceEventKind::CancelExecution);
            Some(TrackerDirective::MarkCommitted)
        }
        VoiceCommand::Correction { text } => {
            if allow_pause_extend && is_likely_incomplete(&text) {
                return Some(TrackerDirective::ExtendNaturalPause);
            }
            let interrupted_spoken_text = if barge_in_paused_tts || tts.is_active() {
                let summary = tts.spoken_summary();
                let _ = tts.stop_now("voice_correction");
                summary
            } else {
                None
            };
            let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.committed_turns += 1;
            inner.state = VoiceSessionState::Listening;
            shared.emit_locked(
                &mut inner,
                generation,
                VoiceEventKind::UserTurn {
                    text,
                    is_correction: true,
                    interrupted_spoken_text,
                },
            );
            Some(TrackerDirective::MarkCommitted)
        }
        VoiceCommand::Utterance { text } => {
            if allow_pause_extend && is_likely_incomplete(&text) {
                return Some(TrackerDirective::ExtendNaturalPause);
            }
            let interrupted_spoken_text = if barge_in_paused_tts || tts.is_active() {
                let summary = tts.spoken_summary();
                let _ = tts.stop_now("voice_barge_in");
                summary
            } else {
                None
            };
            let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.committed_turns += 1;
            inner.state = VoiceSessionState::Listening;
            shared.emit_locked(
                &mut inner,
                generation,
                VoiceEventKind::UserTurn {
                    text,
                    is_correction: false,
                    interrupted_spoken_text,
                },
            );
            Some(TrackerDirective::MarkCommitted)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::piper::PcmChunk;
    use crate::voice::tts::{AudioOutput, PlaybackHandle, PlaybackState};

    struct DummyHandle;
    impl PlaybackHandle for DummyHandle {
        fn append_chunk(&self, _chunk: PcmChunk) {}
        fn pause(&self) {}
        fn resume(&self) {}
        fn stop(&self) {}
        fn is_empty(&self) -> bool {
            true
        }
    }

    struct DummyOutput;
    impl AudioOutput for DummyOutput {
        fn open(
            &self,
            _selected_device: Option<String>,
            _volume: f32,
            _far_end_tap: Option<crate::voice::FarEndTap>,
        ) -> Result<Arc<dyn PlaybackHandle>, String> {
            Ok(Arc::new(DummyHandle))
        }
    }

    #[test]
    fn input_status_clears_level_on_pause_and_device_on_stop() {
        let tts = Arc::new(TtsManager::new_for_test(Arc::new(DummyOutput)));
        let session = VoiceSessionManager::new_for_test(tts);
        let level = Arc::new(AtomicU32::new(0.5_f32.to_bits()));
        {
            let mut inner = session.shared.inner.lock().unwrap();
            inner.state = VoiceSessionState::Listening;
            inner.input_meter = Some(InputMeter {
                microphone: "USB microphone".into(),
                level: Arc::clone(&level),
            });
        }

        let status = session.status();
        assert_eq!(status.active_microphone.as_deref(), Some("USB microphone"));
        assert_eq!(status.input_level, 0.5);
        session.process_decoded_for_test("Подожди", true, false);
        assert_eq!(session.status().input_level, 0.0);
        assert_eq!(level.load(Ordering::Relaxed), PAUSED_INPUT_LEVEL);

        session.process_decoded_for_test("Продолжай", true, false);
        assert_eq!(level.load(Ordering::Relaxed), 0.0_f32.to_bits());
        level.store(0.25_f32.to_bits(), Ordering::Relaxed);
        assert_eq!(session.status().input_level, 0.25);

        let stopped = session.stop();
        assert_eq!(stopped.active_microphone, None);
        assert_eq!(stopped.input_level, 0.0);
    }

    #[test]
    fn pause_listening_and_resume_listening_toggle_paused_state() {
        let tts = Arc::new(TtsManager::new_for_test(Arc::new(DummyOutput)));
        let session = VoiceSessionManager::new_for_test(Arc::clone(&tts));
        session.shared.inner.lock().unwrap().state = VoiceSessionState::Listening;

        session.pause_listening();
        assert_eq!(session.status().state, VoiceSessionState::Paused);
        assert_eq!(
            session.process_decoded_for_test("Кто-то говорит на фоне.", true, false),
            Some(TrackerDirective::MarkCommitted)
        );
        assert_eq!(session.status().committed_turns, 0);

        session.resume_listening();
        assert_eq!(session.status().state, VoiceSessionState::Listening);
    }

    #[test]
    fn pause_ignores_side_chatter_until_resume_and_allows_cancel_execution() {
        let tts = Arc::new(TtsManager::new_for_test(Arc::new(DummyOutput)));
        let session = VoiceSessionManager::new_for_test(Arc::clone(&tts));
        session.shared.inner.lock().unwrap().state = VoiceSessionState::Listening;

        // "Подожди" moves session to Paused
        assert_eq!(
            session.process_decoded_for_test("Подожди", true, true),
            Some(TrackerDirective::MarkCommitted)
        );
        assert_eq!(session.status().state, VoiceSessionState::Paused);

        // Random chatter while paused does NOT commit a UserTurn
        assert_eq!(
            session.process_decoded_for_test("Кто-то говорит на фоне.", true, false),
            Some(TrackerDirective::MarkCommitted)
        );
        assert_eq!(session.status().committed_turns, 0);

        // "Останови выполнение" works independently even while paused
        assert_eq!(
            session.process_decoded_for_test("Останови выполнение", true, false),
            Some(TrackerDirective::MarkCommitted)
        );
        assert_eq!(session.status().state, VoiceSessionState::Paused);
        let events = session.poll_events(0, 10);
        assert!(events
            .iter()
            .any(|e| matches!(e.kind, VoiceEventKind::CancelExecution)));

        // "Продолжай" returns to Listening
        assert_eq!(
            session.process_decoded_for_test("Продолжай", true, false),
            Some(TrackerDirective::MarkCommitted)
        );
        assert_eq!(session.status().state, VoiceSessionState::Listening);
    }

    #[test]
    fn natural_pause_extends_incomplete_clause_then_commits_correction() {
        let tts = Arc::new(TtsManager::new_for_test(Arc::new(DummyOutput)));
        let session = VoiceSessionManager::new_for_test(Arc::clone(&tts));
        session.shared.inner.lock().unwrap().state = VoiceSessionState::Listening;

        // Incomplete thought extends silence window instead of committing early
        assert_eq!(
            session.process_decoded_for_test("Я думаю, что…", true, false),
            Some(TrackerDirective::ExtendNaturalPause)
        );
        assert_eq!(session.status().committed_turns, 0);

        // Full correction commits immediately
        assert_eq!(
            session.process_decoded_for_test("Нет, я имел в виду тарифы по локациям.", true, true),
            Some(TrackerDirective::MarkCommitted)
        );
        assert_eq!(session.status().committed_turns, 1);
        assert_eq!(tts.status().state, PlaybackState::Idle);
        let events = session.poll_events(0, 10);
        assert!(events.iter().any(|e| matches!(
            &e.kind,
            VoiceEventKind::UserTurn {
                text,
                is_correction: true,
                ..
            } if text == "Нет, я имел в виду тарифы по локациям."
        )));
    }
}
