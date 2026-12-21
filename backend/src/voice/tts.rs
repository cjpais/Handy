//! Handy-native TTS playback manager with instant (<50 ms) interruption,
//! epoch-based stale-audio protection, sentence queue pause/resume, and a
//! far-end PCM tap ready for Phase 2 echo cancellation.

use super::{
    convo::VOICE_STATE_CHANGED,
    piper::{
        detect_speech_language, find_piper_binary, find_piper_model, read_model_sample_rate,
        resolve_piper_config, resolve_piper_model_for_text, CancelToken, PcmChunk, PiperConfig,
        PiperSynthesizer, SpeechSynthesizer,
    },
    text::prepare_spoken_sentences,
};
use crate::runtime::Backend as EngineContext;
use crate::{audio_toolkit::audio::output_device_name, settings::get_settings};
use log::{debug, info, warn};
use rodio::{
    buffer::SamplesBuffer,
    cpal::{traits::HostTrait, BufferSize},
    DeviceSinkBuilder, MixerDeviceSink, Player, Source,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    num::NonZero,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Condvar, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

fn split_bilingual_clauses(sentence: &str) -> Vec<&str> {
    let mut chunks = Vec::new();
    let mut start = 0;
    let mut language = None;
    let mut offset = 0;

    for clause in sentence.split_inclusive([',', ';', ':', '—', '–']) {
        if let Some(next_language) = detect_speech_language(clause) {
            if language.is_some_and(|current| current != next_language) {
                chunks.push(sentence[start..offset].trim());
                start = offset;
            }
            language = Some(next_language);
        }
        offset += clause.len();
    }
    chunks.push(sentence[start..].trim());
    chunks
}

/// Optional observer receiving far-end PCM chunks just before speaker playback.
/// Phase 2 acoustic echo cancellation subscribes here.
pub type FarEndTap = Arc<dyn Fn(&[f32], u32) + Send + Sync + 'static>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackState {
    Idle,
    Speaking,
    Paused,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SpeakRequest {
    pub text: String,
    #[serde(default = "default_interrupt")]
    pub interrupt: bool,
    pub max_sentences: Option<usize>,
    pub length_scale: Option<f32>,
    pub model_path: Option<String>,
}

fn default_interrupt() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct VoiceStatus {
    pub state: PlaybackState,
    pub epoch: u64,
    pub speaking: bool,
    pub paused: bool,
    pub current_sentence: Option<String>,
    pub remaining_sentences: usize,
    pub spoken_sentences: usize,
    pub piper_available: bool,
    pub model_path: Option<String>,
    pub last_error: Option<String>,
    pub last_stop_latency_us: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct StopOutcome {
    pub stopped: bool,
    pub epoch: u64,
    pub latency_us: u64,
    pub reason: String,
}

/// Abstract handle for an active playback session so tests do not require audio hardware.
pub trait PlaybackHandle: Send + Sync {
    fn append_chunk(&self, chunk: PcmChunk);
    fn pause(&self);
    fn resume(&self);
    fn stop(&self);
    fn is_empty(&self) -> bool;
}

/// Abstract audio output opener.
pub trait AudioOutput: Send + Sync {
    fn open(
        &self,
        selected_device: Option<String>,
        volume: f32,
        far_end_tap: Option<FarEndTap>,
    ) -> Result<Arc<dyn PlaybackHandle>, String>;
}

/// Real-time audio tap wrapping `SamplesBuffer` so `far_end_tap` receives
/// speaker PCM at exact playback rate (never ahead at Piper synthesis speed).
struct TappedSource {
    inner: SamplesBuffer,
    tap: FarEndTap,
    rate_hz: u32,
    buf: [f32; 256],
    len: usize,
}

impl TappedSource {
    fn new(inner: SamplesBuffer, tap: FarEndTap, rate_hz: u32) -> Self {
        Self {
            inner,
            tap,
            rate_hz,
            buf: [0.0; 256],
            len: 0,
        }
    }

    fn flush(&mut self) {
        if self.len > 0 {
            (self.tap)(&self.buf[..self.len], self.rate_hz);
            self.len = 0;
        }
    }
}

impl Drop for TappedSource {
    fn drop(&mut self) {
        self.flush();
    }
}

impl Iterator for TappedSource {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        match self.inner.next() {
            Some(sample) => {
                self.buf[self.len] = sample;
                self.len += 1;
                if self.len == self.buf.len() {
                    self.flush();
                }
                Some(sample)
            }
            None => {
                self.flush();
                None
            }
        }
    }
}

impl Source for TappedSource {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }

    fn channels(&self) -> NonZero<u16> {
        self.inner.channels()
    }

    fn sample_rate(&self) -> NonZero<u32> {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
}

struct RodioPlaybackHandle {
    // Kept alive for the lifetime of the player; dropping it closes the output stream.
    _device_sink: Mutex<MixerDeviceSink>,
    player: Player,
    far_end_tap: Option<FarEndTap>,
}

impl PlaybackHandle for RodioPlaybackHandle {
    fn append_chunk(&self, chunk: PcmChunk) {
        if chunk.samples.is_empty() {
            return;
        }
        let channels = NonZero::new(1u16).expect("mono channel count is non-zero");
        let rate = NonZero::new(chunk.sample_rate)
            .unwrap_or_else(|| NonZero::new(22_050).expect("fallback sample rate is non-zero"));
        let buffer = SamplesBuffer::new(channels, rate, chunk.samples);
        if let Some(tap) = &self.far_end_tap {
            self.player
                .append(TappedSource::new(buffer, Arc::clone(tap), rate.get()));
        } else {
            self.player.append(buffer);
        }
    }

    fn pause(&self) {
        self.player.pause();
    }

    fn resume(&self) {
        self.player.play();
    }

    fn stop(&self) {
        self.player.stop();
    }

    fn is_empty(&self) -> bool {
        self.player.empty()
    }
}

struct RodioAudioOutput;

impl AudioOutput for RodioAudioOutput {
    fn open(
        &self,
        selected_device: Option<String>,
        volume: f32,
        far_end_tap: Option<FarEndTap>,
    ) -> Result<Arc<dyn PlaybackHandle>, String> {
        let sink_builder = match selected_device.as_deref() {
            Some(name) if !name.is_empty() && name != "Default" => {
                let host = crate::audio_toolkit::get_cpal_host();
                let found = host
                    .output_devices()
                    .map_err(|e| format!("Failed to enumerate output devices: {e}"))?
                    .find(|d| output_device_name(d).as_deref() == Some(name));
                match found {
                    Some(device) => DeviceSinkBuilder::from_device(device)
                        .map_err(|e| format!("Failed to configure output device '{name}': {e}"))?,
                    None => {
                        warn!("Output device '{name}' not found, using default device");
                        DeviceSinkBuilder::from_default_device()
                            .map_err(|e| format!("Failed to find default output device: {e}"))?
                    }
                }
            }
            _ => DeviceSinkBuilder::from_default_device()
                .map_err(|e| format!("Failed to find default output device: {e}"))?,
        };

        let device_sink = sink_builder
            .with_buffer_size(BufferSize::Default)
            .open_stream()
            .map_err(|e| format!("Failed to open audio output stream: {e}"))?;
        let player = Player::connect_new(device_sink.mixer());
        player.set_volume(volume);

        Ok(Arc::new(RodioPlaybackHandle {
            _device_sink: Mutex::new(device_sink),
            player,
            far_end_tap,
        }))
    }
}

struct QueuedUtterance {
    sentence: String,
    epoch: u64,
    synthesizer: Arc<dyn SpeechSynthesizer>,
    selected_device: Option<String>,
    volume: f32,
}

struct VoiceState {
    playback_state: PlaybackState,
    epoch: u64,
    current_sentence: Option<String>,
    pending: VecDeque<QueuedUtterance>,
    spoken_sentences: Vec<String>,
    last_error: Option<String>,
    last_stop_latency_us: Option<u64>,
    shutdown: bool,
}

impl Default for VoiceState {
    fn default() -> Self {
        Self {
            playback_state: PlaybackState::Idle,
            epoch: 0,
            current_sentence: None,
            pending: VecDeque::new(),
            spoken_sentences: Vec::new(),
            last_error: None,
            last_stop_latency_us: None,
            shutdown: false,
        }
    }
}

struct Shared {
    app: Option<EngineContext>,
    state: Mutex<VoiceState>,
    wake: Condvar,
    /// Lock-free mirror of `state.playback_state != PlaybackState::Idle`
    /// so global shortcut handlers pay one atomic load when idle.
    active: AtomicBool,
    epoch: AtomicU64,
    active_cancel: Mutex<Option<Arc<CancelToken>>>,
    active_playback: Mutex<Option<Arc<dyn PlaybackHandle>>>,
    far_end_tap: Mutex<Option<FarEndTap>>,
    output: Arc<dyn AudioOutput>,
}

impl Shared {
    fn emit_state_changed(&self) {
        if let Some(app) = &self.app {
            let _ = app.emit(VOICE_STATE_CHANGED, ());
            let speaking = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .playback_state
                == PlaybackState::Speaking;
            crate::events::publish_tts_state(app, speaking);
        }
    }

    fn stop_active_handles(&self) {
        if let Some(cancel) = self
            .active_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            cancel.cancel();
        }
        if let Some(playback) = self
            .active_playback
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            playback.stop();
        }
    }
}

pub struct TtsManager {
    shared: Arc<Shared>,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
}

impl TtsManager {
    pub fn new(app: EngineContext) -> Self {
        Self::with_output(Some(app), Arc::new(RodioAudioOutput))
    }

    #[cfg(test)]
    pub(crate) fn new_for_test(output: Arc<dyn AudioOutput>) -> Self {
        Self::with_output(None, output)
    }

    fn with_output(app: Option<EngineContext>, output: Arc<dyn AudioOutput>) -> Self {
        let shared = Arc::new(Shared {
            app,
            state: Mutex::new(VoiceState::default()),
            wake: Condvar::new(),
            active: AtomicBool::new(false),
            epoch: AtomicU64::new(0),
            active_cancel: Mutex::new(None),
            active_playback: Mutex::new(None),
            far_end_tap: Mutex::new(None),
            output,
        });

        let worker_shared = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("voice-tts-worker".into())
            .spawn(move || run_worker(worker_shared))
            .expect("spawn voice-tts-worker");

        Self {
            shared,
            worker: Mutex::new(Some(handle)),
        }
    }

    /// Lock-free hotpath check used by global shortcut handlers.
    #[inline]
    pub fn is_active(&self) -> bool {
        self.shared.active.load(Ordering::Acquire)
    }

    pub fn set_far_end_tap(&self, tap: Option<FarEndTap>) {
        *self
            .shared
            .far_end_tap
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = tap;
    }

    /// Enqueue spoken output using the local Piper voices.
    pub fn speak(&self, request: SpeakRequest) -> Result<VoiceStatus, String> {
        let app = self
            .shared
            .app
            .as_ref()
            .ok_or_else(|| "TtsManager has no EngineContext".to_string())?;
        let settings = get_settings(app);
        let app_data_dir = crate::portable::app_data_dir(app).ok();
        let config = resolve_piper_config(
            app_data_dir.as_deref(),
            &settings,
            request.model_path.as_deref(),
            request.length_scale,
        )?;
        let selected_device = settings.selected_output_device.clone();
        let volume = config.volume;
        if request.model_path.is_some() {
            return self.speak_with_synthesizer(
                request,
                Arc::new(PiperSynthesizer::new(config)),
                selected_device,
                volume,
            );
        }

        let sentences = prepare_spoken_sentences(&request.text, request.max_sentences);
        let piper_dir = app_data_dir.map(|dir| dir.join("tts/piper"));
        let chunks = sentences
            .iter()
            .flat_map(|sentence| split_bilingual_clauses(sentence))
            .map(|chunk| {
                let mut voice = config.clone();
                if let Some(model) =
                    resolve_piper_model_for_text(piper_dir.as_deref(), Some(&config.model), chunk)
                {
                    if model != voice.model {
                        voice.sample_rate = read_model_sample_rate(&model);
                        voice.model = model;
                    }
                }
                (
                    chunk.to_owned(),
                    Arc::new(PiperSynthesizer::new(voice)) as Arc<dyn SpeechSynthesizer>,
                )
            });
        self.enqueue_speech(request.interrupt, chunks, selected_device, volume)
    }

    pub fn speak_with_synthesizer(
        &self,
        request: SpeakRequest,
        synthesizer: Arc<dyn SpeechSynthesizer>,
        selected_device: Option<String>,
        volume: f32,
    ) -> Result<VoiceStatus, String> {
        let sentences = prepare_spoken_sentences(&request.text, request.max_sentences);
        self.enqueue_speech(
            request.interrupt,
            sentences
                .into_iter()
                .map(|sentence| (sentence, Arc::clone(&synthesizer))),
            selected_device,
            volume,
        )
    }

    fn enqueue_speech(
        &self,
        interrupt: bool,
        utterances: impl Iterator<Item = (String, Arc<dyn SpeechSynthesizer>)>,
        selected_device: Option<String>,
        volume: f32,
    ) -> Result<VoiceStatus, String> {
        let utterances: Vec<_> = utterances.collect();
        if utterances.is_empty() {
            return Err("No speakable text provided".to_string());
        }

        if interrupt {
            self.stop_now("new_utterance");
        }

        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        let epoch = if interrupt || state.playback_state == PlaybackState::Idle {
            let next = self.shared.epoch.fetch_add(1, Ordering::AcqRel) + 1;
            state.epoch = next;
            state.spoken_sentences.clear();
            next
        } else {
            state.epoch
        };

        let cleared_error = state.last_error.take().is_some();
        for (sentence, synthesizer) in utterances {
            state.pending.push_back(QueuedUtterance {
                sentence,
                epoch,
                synthesizer,
                selected_device: selected_device.clone(),
                volume,
            });
        }

        let started = state.playback_state == PlaybackState::Idle;
        if started {
            state.playback_state = PlaybackState::Speaking;
            self.shared.active.store(true, Ordering::Release);
        }

        let snapshot = self.snapshot_locked(&state);
        drop(state);
        self.shared.wake.notify_all();
        if started || cleared_error {
            self.shared.emit_state_changed();
        }
        Ok(snapshot)
    }

    /// Immediately halt active speech synthesis and audio playback.
    /// Designed to complete in microseconds on the caller's thread.
    pub fn stop_now(&self, reason: &str) -> StopOutcome {
        let started = Instant::now();
        let was_active = self.shared.active.swap(false, Ordering::AcqRel);
        let new_epoch = self.shared.epoch.fetch_add(1, Ordering::AcqRel) + 1;

        // Kill Piper subprocess and stop rodio playback before touching the queue mutex.
        self.shared.stop_active_handles();

        let latency_us = started.elapsed().as_micros() as u64;
        {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.epoch = new_epoch;
            state.playback_state = PlaybackState::Idle;
            state.current_sentence = None;
            state.pending.clear();
            if was_active {
                state.last_stop_latency_us = Some(latency_us);
            }
        }
        self.shared.wake.notify_all();

        if was_active {
            self.shared.emit_state_changed();
            info!(
                "Voice TTS interrupted (reason={reason}, epoch={new_epoch}, latency={latency_us}us)"
            );
        }

        StopOutcome {
            stopped: was_active,
            epoch: new_epoch,
            latency_us,
            reason: reason.to_string(),
        }
    }

    /// Pause playback while keeping the current playback position and remaining sentences.
    pub fn pause(&self) -> VoiceStatus {
        if let Some(playback) = self
            .shared
            .active_playback
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            playback.pause();
        }
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        let changed = state.playback_state == PlaybackState::Speaking;
        if changed {
            state.playback_state = PlaybackState::Paused;
        }
        let snapshot = self.snapshot_locked(&state);
        drop(state);
        self.shared.wake.notify_all();
        if changed {
            self.shared.emit_state_changed();
        }
        snapshot
    }

    /// Resume a paused voice session from the exact interrupted playback position.
    pub fn resume(&self) -> VoiceStatus {
        if let Some(playback) = self
            .shared
            .active_playback
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            playback.resume();
        }
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        let changed = state.playback_state == PlaybackState::Paused;
        if changed {
            state.playback_state = PlaybackState::Speaking;
            self.shared.active.store(true, Ordering::Release);
        }
        let snapshot = self.snapshot_locked(&state);
        drop(state);
        self.shared.wake.notify_all();
        if changed {
            self.shared.emit_state_changed();
        }
        snapshot
    }

    pub fn status(&self) -> VoiceStatus {
        let state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        self.snapshot_locked(&state)
    }

    /// Returns what was already spoken (plus the interrupted current sentence) so
    /// conversation history can truncate accurately on user barge-in.
    pub fn spoken_summary(&self) -> Option<String> {
        let state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut parts = state.spoken_sentences.clone();
        if let Some(current) = &state.current_sentence {
            parts.push(current.clone());
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join(" "))
        }
    }

    fn probe_piper(&self) -> (bool, Option<PathBuf>) {
        let Some(app) = &self.shared.app else {
            return (false, None);
        };
        let settings = get_settings(app);
        let app_data_dir = crate::portable::app_data_dir(app).ok();
        let binary = find_piper_binary(settings.voice_tts_piper_path.as_deref());
        let model = find_piper_model(
            app_data_dir.as_deref(),
            settings.voice_tts_model_path.as_deref(),
            None,
        );
        (binary.is_some() && model.is_some(), model)
    }

    fn snapshot_locked(&self, state: &VoiceState) -> VoiceStatus {
        let (piper_available, model_path) = self.probe_piper();
        let remaining = state.pending.len() + usize::from(state.current_sentence.is_some());
        VoiceStatus {
            state: state.playback_state,
            epoch: state.epoch,
            speaking: state.playback_state == PlaybackState::Speaking,
            paused: state.playback_state == PlaybackState::Paused,
            current_sentence: state.current_sentence.clone(),
            remaining_sentences: remaining,
            spoken_sentences: state.spoken_sentences.len(),
            piper_available,
            model_path: model_path.map(|p| p.display().to_string()),
            last_error: state.last_error.clone(),
            last_stop_latency_us: state.last_stop_latency_us,
        }
    }

    pub fn shutdown(&self) {
        self.stop_now("shutdown");
        {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.shutdown = true;
        }
        self.shared.wake.notify_all();
        if let Some(handle) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

impl Drop for TtsManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_worker(shared: Arc<Shared>) {
    loop {
        let next = {
            let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if state.shutdown {
                    return;
                }
                if state.playback_state == PlaybackState::Paused {
                    state = shared.wake.wait(state).unwrap_or_else(|e| e.into_inner());
                    continue;
                }
                if let Some(item) = state.pending.pop_front() {
                    if item.epoch != shared.epoch.load(Ordering::Acquire) {
                        continue;
                    }
                    state.current_sentence = Some(item.sentence.clone());
                    state.playback_state = PlaybackState::Speaking;
                    shared.active.store(true, Ordering::Release);
                    break item;
                }
                if state.playback_state != PlaybackState::Idle {
                    state.playback_state = PlaybackState::Idle;
                    state.current_sentence = None;
                    shared.active.store(false, Ordering::Release);
                    drop(state);
                    shared.emit_state_changed();
                    state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                    continue;
                }
                state = shared.wake.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };

        let epoch = next.epoch;
        let cancel = Arc::new(CancelToken::new());
        *shared
            .active_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&cancel));

        let far_end_tap = shared
            .far_end_tap
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        let playback =
            match shared
                .output
                .open(next.selected_device.clone(), next.volume, far_end_tap)
            {
                Ok(handle) => handle,
                Err(error) => {
                    warn!("Voice TTS audio output failed: {error}");
                    let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                    if state.epoch == epoch {
                        state.last_error = Some(error);
                        state.current_sentence = None;
                        state.pending.clear();
                        state.playback_state = PlaybackState::Idle;
                        shared.active.store(false, Ordering::Release);
                        drop(state);
                        shared.emit_state_changed();
                    }
                    *shared
                        .active_cancel
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = None;
                    continue;
                }
            };

        // Re-check epoch right after opening audio device so a stop_now() during open
        // never leaks a single audio chunk.
        if shared.epoch.load(Ordering::Acquire) != epoch {
            playback.stop();
            *shared
                .active_cancel
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            continue;
        }

        // Honor a pause that arrived before the audio stream opened.
        {
            let state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.playback_state == PlaybackState::Paused {
                playback.pause();
            }
        }

        *shared
            .active_playback
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&playback));

        debug!(
            "Voice TTS synthesizing sentence (epoch={epoch}, chars={})",
            next.sentence.len()
        );
        let playback_for_stream = Arc::clone(&playback);
        let shared_for_stream = Arc::clone(&shared);
        let synth_result =
            next.synthesizer
                .synthesize_sentence(&next.sentence, &cancel, &mut |chunk| {
                    if shared_for_stream.epoch.load(Ordering::Acquire) != epoch {
                        return false;
                    }
                    playback_for_stream.append_chunk(chunk);
                    true
                });

        *shared
            .active_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;

        if let Err(error) = synth_result {
            if shared.epoch.load(Ordering::Acquire) == epoch {
                warn!("Voice TTS synthesis failed: {error}");
                playback.stop();
                let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                if state.epoch == epoch {
                    state.last_error = Some(error);
                    state.current_sentence = None;
                    state.pending.clear();
                    state.playback_state = PlaybackState::Idle;
                    shared.active.store(false, Ordering::Release);
                    drop(state);
                    shared.emit_state_changed();
                }
            }
            *shared
                .active_playback
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            continue;
        }

        // Wait for playback to drain while remaining instantly responsive to stop/pause.
        loop {
            if shared.epoch.load(Ordering::Acquire) != epoch {
                playback.stop();
                break;
            }
            if playback.is_empty() {
                break;
            }
            let state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.shutdown || state.epoch != epoch {
                drop(state);
                playback.stop();
                break;
            }
            let _ = shared
                .wake
                .wait_timeout(state, Duration::from_millis(15))
                .unwrap_or_else(|e| e.into_inner());
        }

        *shared
            .active_playback
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;

        let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.epoch == epoch {
            if let Some(finished) = state.current_sentence.take() {
                state.spoken_sentences.push(finished);
            }
            if state.pending.is_empty() {
                state.playback_state = PlaybackState::Idle;
                shared.active.store(false, Ordering::Release);
                drop(state);
                shared.emit_state_changed();
            }
        }
    }
}

#[allow(dead_code)]
fn _assert_piper_config_send_sync(_: &PiperConfig) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct FakePlaybackHandle {
        chunks: Mutex<Vec<PcmChunk>>,
        paused: AtomicBool,
        stopped: AtomicBool,
        remaining_polls: AtomicUsize,
        far_end_tap: Option<FarEndTap>,
    }

    impl PlaybackHandle for FakePlaybackHandle {
        fn append_chunk(&self, chunk: PcmChunk) {
            if let Some(tap) = &self.far_end_tap {
                tap(&chunk.samples, chunk.sample_rate);
            }
            self.chunks.lock().unwrap().push(chunk);
        }

        fn pause(&self) {
            self.paused.store(true, Ordering::Release);
        }

        fn resume(&self) {
            self.paused.store(false, Ordering::Release);
        }

        fn stop(&self) {
            self.stopped.store(true, Ordering::Release);
            self.remaining_polls.store(0, Ordering::Release);
        }

        fn is_empty(&self) -> bool {
            if self.stopped.load(Ordering::Acquire) {
                return true;
            }
            if self.paused.load(Ordering::Acquire) {
                return false;
            }
            let prev = self.remaining_polls.load(Ordering::Acquire);
            if prev == 0 {
                return true;
            }
            self.remaining_polls.store(prev - 1, Ordering::Release);
            false
        }
    }

    struct FakeOutput {
        polls_per_sentence: usize,
        handles: Mutex<Vec<Arc<FakePlaybackHandle>>>,
    }

    impl FakeOutput {
        fn new(polls_per_sentence: usize) -> Self {
            Self {
                polls_per_sentence,
                handles: Mutex::new(Vec::new()),
            }
        }
    }

    impl AudioOutput for FakeOutput {
        fn open(
            &self,
            _selected_device: Option<String>,
            _volume: f32,
            far_end_tap: Option<FarEndTap>,
        ) -> Result<Arc<dyn PlaybackHandle>, String> {
            let handle = Arc::new(FakePlaybackHandle {
                chunks: Mutex::new(Vec::new()),
                paused: AtomicBool::new(false),
                stopped: AtomicBool::new(false),
                remaining_polls: AtomicUsize::new(self.polls_per_sentence),
                far_end_tap,
            });
            self.handles.lock().unwrap().push(Arc::clone(&handle));
            Ok(handle)
        }
    }

    struct FakeSynthesizer {
        delay_per_chunk: Duration,
        chunks_per_sentence: usize,
    }

    impl SpeechSynthesizer for FakeSynthesizer {
        fn synthesize_sentence(
            &self,
            _text: &str,
            cancel: &CancelToken,
            on_chunk: &mut dyn FnMut(PcmChunk) -> bool,
        ) -> Result<(), String> {
            for _ in 0..self.chunks_per_sentence {
                if cancel.is_cancelled() {
                    return Ok(());
                }
                if !self.delay_per_chunk.is_zero() {
                    thread::sleep(self.delay_per_chunk);
                }
                if cancel.is_cancelled() {
                    return Ok(());
                }
                if !on_chunk(PcmChunk {
                    samples: vec![0.25; 256],
                    sample_rate: 22_050,
                }) {
                    return Ok(());
                }
            }
            Ok(())
        }
    }

    fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if pred() {
                return true;
            }
            thread::sleep(Duration::from_millis(5));
        }
        pred()
    }

    #[test]
    fn splits_clauses_at_language_changes() {
        assert_eq!(
            split_bilingual_clauses("Привет, как дела?; I'm fine, thanks — и ты?"),
            ["Привет, как дела?;", "I'm fine, thanks —", "и ты?"]
        );
        assert_eq!(
            split_bilingual_clauses("Стоит 1,25 рубля."),
            ["Стоит 1,25 рубля."]
        );
    }

    #[test]
    fn stop_now_interrupts_speaking_well_under_50ms() {
        let output = Arc::new(FakeOutput::new(200));
        let manager = TtsManager::new_for_test(output.clone());
        let synth = Arc::new(FakeSynthesizer {
            delay_per_chunk: Duration::from_millis(5),
            chunks_per_sentence: 4,
        });

        let status = manager
            .speak_with_synthesizer(
                SpeakRequest {
                    text: "Первая фраза. Вторая фраза.".into(),
                    interrupt: true,
                    max_sentences: None,
                    length_scale: None,
                    model_path: None,
                },
                synth,
                None,
                1.0,
            )
            .unwrap();
        assert_eq!(status.state, PlaybackState::Speaking);
        assert!(wait_until(Duration::from_secs(1), || {
            !output.handles.lock().unwrap().is_empty()
        }));

        let outcome = manager.stop_now("shortcut");
        assert!(outcome.stopped);
        assert!(
            outcome.latency_us < 50_000,
            "stop_now took {}us, expected <50ms",
            outcome.latency_us
        );
        assert!(!manager.is_active());
        assert_eq!(manager.status().state, PlaybackState::Idle);
        assert!(wait_until(Duration::from_millis(200), || {
            output.handles.lock().unwrap()[0]
                .stopped
                .load(Ordering::Acquire)
        }));
    }

    #[test]
    fn pause_and_resume_preserve_position_and_complete_all_sentences() {
        let output = Arc::new(FakeOutput::new(3));
        let manager = TtsManager::new_for_test(output.clone());
        let tapped = Arc::new(AtomicUsize::new(0));
        let tapped_clone = Arc::clone(&tapped);
        manager.set_far_end_tap(Some(Arc::new(move |samples, rate| {
            assert_eq!(rate, 22_050);
            tapped_clone.fetch_add(samples.len(), Ordering::Relaxed);
        })));

        let synth = Arc::new(FakeSynthesizer {
            delay_per_chunk: Duration::ZERO,
            chunks_per_sentence: 2,
        });

        manager
            .speak_with_synthesizer(
                SpeakRequest {
                    text: "Раз. Два.".into(),
                    interrupt: true,
                    max_sentences: None,
                    length_scale: None,
                    model_path: None,
                },
                synth,
                None,
                1.0,
            )
            .unwrap();

        assert!(wait_until(Duration::from_secs(1), || {
            !output.handles.lock().unwrap().is_empty()
        }));

        let paused = manager.pause();
        assert_eq!(paused.state, PlaybackState::Paused);
        assert!(paused.paused);

        let resumed = manager.resume();
        assert_eq!(resumed.state, PlaybackState::Speaking);

        assert!(wait_until(Duration::from_secs(2), || {
            manager.status().state == PlaybackState::Idle
        }));
        let done = manager.status();
        assert_eq!(done.spoken_sentences, 2);
        assert_eq!(done.remaining_sentences, 0);
        assert_eq!(tapped.load(Ordering::Relaxed), 2 * 2 * 256);
    }

    #[test]
    fn interrupting_speak_bumps_epoch_and_discards_stale_utterance() {
        let output = Arc::new(FakeOutput::new(100));
        let manager = TtsManager::new_for_test(output.clone());
        let slow_synth = Arc::new(FakeSynthesizer {
            delay_per_chunk: Duration::from_millis(20),
            chunks_per_sentence: 10,
        });

        let first = manager
            .speak_with_synthesizer(
                SpeakRequest {
                    text: "Старый ответ. Который не должен договориться.".into(),
                    interrupt: true,
                    max_sentences: None,
                    length_scale: None,
                    model_path: None,
                },
                slow_synth,
                None,
                1.0,
            )
            .unwrap();

        assert!(wait_until(Duration::from_secs(1), || {
            !output.handles.lock().unwrap().is_empty()
        }));

        let fast_synth = Arc::new(FakeSynthesizer {
            delay_per_chunk: Duration::ZERO,
            chunks_per_sentence: 1,
        });
        let second = manager
            .speak_with_synthesizer(
                SpeakRequest {
                    text: "Новый ответ.".into(),
                    interrupt: true,
                    max_sentences: None,
                    length_scale: None,
                    model_path: None,
                },
                fast_synth,
                None,
                1.0,
            )
            .unwrap();

        assert!(second.epoch > first.epoch);
        assert!(wait_until(Duration::from_millis(200), || {
            output.handles.lock().unwrap()[0]
                .stopped
                .load(Ordering::Acquire)
        }));
    }
}
