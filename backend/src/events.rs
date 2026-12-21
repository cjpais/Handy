//! Revisioned UI event bus for native HUD and Control API SSE subscribers.
//!
//! Snapshot mutations and broadcasts share one mutex so a subscriber that
//! subscribes *before* reading [`UiSnapshot`] can drop
//! `envelope.revision <= snapshot.revision` without gaps or reordering.
//! Microphone levels use a separate latest-value watch channel: audio
//! callbacks must never acquire the snapshot mutex or touch sockets.

use crate::runtime::Backend;
use serde::{Deserialize, Serialize};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex, MutexGuard, PoisonError,
};
use tokio::sync::{broadcast, watch};

const EVENT_CAPACITY: usize = 256;

/// Latest microphone meter sample. Updated from the audio path without locking
/// the snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MicLevel {
    pub rms: f32,
    pub peak: f32,
    pub seq: u64,
}

/// Authoritative UI projection. `revision` is monotonic for this process;
/// `generation` increments on a new recording or conversation turn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiSnapshot {
    pub instance_id: String,
    pub revision: u64,
    pub generation: u64,
    pub phase: String,
    pub recording_binding: Option<String>,
    #[serde(default)]
    pub dictation: Option<DictationContext>,
    pub profile: Option<String>,
    pub lang: Option<String>,
    pub overlay_state: Option<String>,
    pub partial_text: Option<String>,
    pub translated: Option<String>,
    pub final_text: Option<String>,
    pub original: Option<String>,
    pub notice_code: Option<String>,
    pub notice_level: Option<String>,
    pub notice_detail: Option<String>,
    pub notice_cleared: bool,
    pub secure_input: bool,
    pub tts_speaking: bool,
    pub voice_active: bool,
    pub voice_mode: String,
    pub voice_paused: bool,
    pub voice_speaking: bool,
    pub voice_status: Option<String>,
    pub hermes_pending_count: usize,
    pub hermes_approval_id: Option<String>,
    pub hermes_summary: Option<String>,
    pub pending_window_request: Option<WindowRequest>,
}

/// Durable request for the native desktop UI to open a window. Survives SSE
/// reconnects until [`ack_window_request`] matches `id`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowRequest {
    pub id: u64,
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DictationContext {
    pub post_process: bool,
    pub editor: bool,
    pub local: bool,
    pub translate_to_english: bool,
    pub started_at_ms: u64,
}

impl UiSnapshot {
    fn new(instance_id: String) -> Self {
        Self {
            instance_id,
            revision: 0,
            generation: 0,
            phase: "idle".into(),
            recording_binding: None,
            dictation: None,
            profile: None,
            lang: None,
            overlay_state: None,
            partial_text: None,
            translated: None,
            final_text: None,
            original: None,
            notice_code: None,
            notice_level: None,
            notice_detail: None,
            notice_cleared: true,
            secure_input: false,
            tts_speaking: false,
            voice_active: false,
            voice_mode: "off".into(),
            voice_paused: false,
            voice_speaking: false,
            voice_status: None,
            hermes_pending_count: 0,
            hermes_approval_id: None,
            hermes_summary: None,
            pending_window_request: None,
        }
    }
}

/// Tagged UI events. Serialized as `{ "type": "<snake_case>", ... }`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiEvent {
    Snapshot(UiSnapshot),
    Phase {
        phase: String,
        profile: Option<String>,
        lang: Option<String>,
        overlay_state: Option<String>,
    },
    MicLevel {
        rms: f32,
        peak: f32,
    },
    PartialText {
        text: String,
        translated: Option<String>,
    },
    FinalText {
        text: String,
        original: Option<String>,
    },
    Notice {
        code: String,
        level: String,
        detail: Option<String>,
        cleared: bool,
    },
    SecureInput {
        active: bool,
    },
    TtsState {
        speaking: bool,
    },
    VoiceState {
        active: bool,
        mode: String,
        paused: bool,
        speaking: bool,
        status: Option<String>,
    },
    HermesApproval {
        pending_count: usize,
        approval_id: Option<String>,
        summary: Option<String>,
    },
    SettingsChanged,
    OpenWindow {
        id: u64,
        target: String,
    },
    HistoryChanged {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<i64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        deleted: Vec<i64>,
    },
    NoticesChanged,
    VoiceUiChanged,
    VoiceDraft {
        id: u64,
        text: String,
    },
    ModelStateChanged,
    ModelDownloadProgress {
        model_id: String,
        progress: f32,
        status: String,
    },
}

impl UiEvent {
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Snapshot(_) => "snapshot",
            Self::Phase { .. } => "phase",
            Self::MicLevel { .. } => "mic_level",
            Self::PartialText { .. } => "partial_text",
            Self::FinalText { .. } => "final_text",
            Self::Notice { .. } => "notice",
            Self::SecureInput { .. } => "secure_input",
            Self::TtsState { .. } => "tts_state",
            Self::VoiceState { .. } => "voice_state",
            Self::HermesApproval { .. } => "hermes_approval",
            Self::SettingsChanged => "settings_changed",
            Self::OpenWindow { .. } => "open_window",
            Self::HistoryChanged { .. } => "history_changed",
            Self::NoticesChanged => "notices_changed",
            Self::VoiceUiChanged => "voice_ui_changed",
            Self::VoiceDraft { .. } => "voice_draft",
            Self::ModelStateChanged => "model_state_changed",
            Self::ModelDownloadProgress { .. } => "model_download_progress",
        }
    }
}

/// Broadcast payload. Subscribers discard `revision <= snapshot.revision`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiEventEnvelope {
    pub instance_id: String,
    pub revision: u64,
    pub generation: u64,
    pub event: UiEvent,
}

struct BusState {
    snapshot: UiSnapshot,
}

/// Process-wide UI event bus. Managed as `Arc<UiEventBus>` in backend state.
pub struct UiEventBus {
    instance_id: String,
    state: Mutex<BusState>,
    events: broadcast::Sender<UiEventEnvelope>,
    mic_level: watch::Sender<MicLevel>,
    next_window_request_id: AtomicU64,
}

impl UiEventBus {
    pub fn new() -> Self {
        let instance_id = random_instance_id();
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        let (mic_level, _) = watch::channel(MicLevel::default());
        Self {
            instance_id: instance_id.clone(),
            state: Mutex::new(BusState {
                snapshot: UiSnapshot::new(instance_id),
            }),
            events,
            mic_level,
            next_window_request_id: AtomicU64::new(1),
        }
    }

    pub fn subscribe(
        &self,
    ) -> (
        broadcast::Receiver<UiEventEnvelope>,
        watch::Receiver<MicLevel>,
    ) {
        (self.events.subscribe(), self.mic_level.subscribe())
    }

    pub fn snapshot(&self) -> UiSnapshot {
        self.lock().snapshot.clone()
    }

    /// Increment generation for a new recording or conversation turn.
    /// Clears stale transcript fields and advances `revision` so subscribers
    /// never keep the previous turn's text on the new generation.
    pub fn bump_generation(&self, recording_binding: Option<&str>) -> u64 {
        let mut state = self.lock();
        state.snapshot.generation = state.snapshot.generation.saturating_add(1);
        state.snapshot.recording_binding = recording_binding.map(str::to_owned);
        state.snapshot.dictation = None;
        state.snapshot.profile = None;
        state.snapshot.lang = None;
        state.snapshot.partial_text = None;
        state.snapshot.translated = None;
        state.snapshot.final_text = None;
        state.snapshot.original = None;
        state.snapshot.revision = state.snapshot.revision.saturating_add(1);
        let envelope = UiEventEnvelope {
            instance_id: self.instance_id.clone(),
            revision: state.snapshot.revision,
            generation: state.snapshot.generation,
            event: UiEvent::Snapshot(state.snapshot.clone()),
        };
        let generation = state.snapshot.generation;
        let _ = self.events.send(envelope);
        generation
    }

    /// Latest-value meter update. Never takes the snapshot mutex.
    pub fn update_mic_level(&self, rms: f32, peak: f32) {
        let seq = self.mic_level.borrow().seq.saturating_add(1);
        self.mic_level.send_replace(MicLevel {
            rms: finite_or_zero(rms),
            peak: finite_or_zero(peak),
            seq,
        });
    }

    pub fn publish_phase(
        &self,
        phase: impl Into<String>,
        profile: Option<String>,
        lang: Option<String>,
        overlay_state: Option<String>,
    ) {
        let phase = phase.into();
        self.commit(|snapshot| {
            if matches!(phase.as_str(), "idle" | "cancelled" | "hidden") {
                snapshot.dictation = None;
            }
            let (profile, lang) = if snapshot.dictation.is_some() {
                (
                    profile.or_else(|| snapshot.profile.clone()),
                    lang.or_else(|| snapshot.lang.clone()),
                )
            } else {
                (profile, lang)
            };
            snapshot.phase = phase.clone();
            snapshot.profile = profile.clone();
            snapshot.lang = lang.clone();
            snapshot.overlay_state = overlay_state.clone();
            UiEvent::Phase {
                phase,
                profile,
                lang,
                overlay_state,
            }
        });
    }

    pub fn publish_partial_text(&self, text: impl Into<String>, translated: Option<String>) {
        let text = text.into();
        self.commit(|snapshot| {
            snapshot.partial_text = Some(text.clone());
            if translated.is_some() {
                snapshot.translated = translated.clone();
            }
            UiEvent::PartialText {
                text,
                translated: translated.or_else(|| snapshot.translated.clone()),
            }
        });
    }

    pub fn publish_partial_translation(&self, translated: impl Into<String>) {
        let translated = translated.into();
        self.commit(|snapshot| {
            snapshot.translated = Some(translated.clone());
            UiEvent::PartialText {
                text: snapshot.partial_text.clone().unwrap_or_default(),
                translated: Some(translated),
            }
        });
    }

    pub fn publish_final_text(&self, text: impl Into<String>, original: Option<String>) {
        let text = text.into();
        self.commit(|snapshot| {
            snapshot.final_text = Some(text.clone());
            snapshot.original = original.clone();
            snapshot.partial_text = None;
            snapshot.translated = None;
            UiEvent::FinalText { text, original }
        });
    }

    pub fn publish_notice(
        &self,
        code: impl Into<String>,
        level: impl Into<String>,
        detail: Option<String>,
        cleared: bool,
    ) {
        let code = code.into();
        let level = level.into();
        self.commit(|snapshot| {
            if cleared {
                snapshot.notice_code = None;
                snapshot.notice_level = None;
                snapshot.notice_detail = None;
                snapshot.notice_cleared = true;
            } else {
                snapshot.notice_code = Some(code.clone());
                snapshot.notice_level = Some(level.clone());
                snapshot.notice_detail = detail.clone();
                snapshot.notice_cleared = false;
            }
            UiEvent::Notice {
                code,
                level,
                detail,
                cleared,
            }
        });
    }

    pub fn publish_secure_input(&self, active: bool) {
        self.commit(|snapshot| {
            snapshot.secure_input = active;
            UiEvent::SecureInput { active }
        });
    }

    pub fn publish_tts_state(&self, speaking: bool) {
        self.commit(|snapshot| {
            snapshot.tts_speaking = speaking;
            snapshot.voice_speaking = speaking;
            UiEvent::TtsState { speaking }
        });
    }

    pub fn publish_voice_state(
        &self,
        active: bool,
        mode: impl Into<String>,
        paused: bool,
        speaking: bool,
        status: Option<String>,
    ) {
        let mode = mode.into();
        self.commit(|snapshot| {
            snapshot.voice_active = active;
            snapshot.voice_mode = mode.clone();
            snapshot.voice_paused = paused;
            snapshot.voice_speaking = speaking;
            snapshot.voice_status = status.clone();
            UiEvent::VoiceState {
                active,
                mode,
                paused,
                speaking,
                status,
            }
        });
    }

    pub fn publish_hermes_approval(
        &self,
        pending_count: usize,
        approval_id: Option<String>,
        summary: Option<String>,
    ) {
        self.commit(|snapshot| {
            snapshot.hermes_pending_count = pending_count;
            snapshot.hermes_approval_id = approval_id.clone();
            snapshot.hermes_summary = summary.clone();
            UiEvent::HermesApproval {
                pending_count,
                approval_id,
                summary,
            }
        });
    }

    pub fn publish_settings_changed(&self) {
        self.commit(|_| UiEvent::SettingsChanged);
    }

    pub fn request_open_window(&self, target: impl Into<String>) -> WindowRequest {
        let target = target.into();
        let id = self.next_window_request_id.fetch_add(1, Ordering::SeqCst);
        let request = WindowRequest {
            id,
            target: target.clone(),
        };
        self.commit(|snapshot| {
            snapshot.pending_window_request = Some(request.clone());
            UiEvent::OpenWindow { id, target }
        });
        request
    }

    /// Clear the durable request when `id` matches. Returns whether it cleared.
    ///
    /// The id check and the clear share one snapshot mutex critical section so a
    /// newer request that arrives concurrently is never discarded.
    pub fn ack_window_request(&self, id: u64) -> bool {
        let mut state = self.lock();
        let matches = state
            .snapshot
            .pending_window_request
            .as_ref()
            .is_some_and(|request| request.id == id);
        if !matches {
            return false;
        }
        state.snapshot.pending_window_request = None;
        state.snapshot.revision = state.snapshot.revision.saturating_add(1);
        let envelope = UiEventEnvelope {
            instance_id: self.instance_id.clone(),
            revision: state.snapshot.revision,
            generation: state.snapshot.generation,
            event: UiEvent::Snapshot(state.snapshot.clone()),
        };
        let _ = self.events.send(envelope);
        true
    }

    pub fn publish_notices_changed(&self) {
        self.commit(|_| UiEvent::NoticesChanged);
    }

    pub fn publish_voice_ui_changed(&self) {
        self.commit(|_| UiEvent::VoiceUiChanged);
    }

    pub fn publish_model_state_changed(&self) {
        self.commit(|_| UiEvent::ModelStateChanged);
    }

    pub fn publish_model_download_progress(
        &self,
        model_id: impl Into<String>,
        progress: f32,
        status: impl Into<String>,
    ) {
        let model_id = model_id.into();
        let status = status.into();
        let progress = if progress.is_finite() {
            progress.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.commit(|_| UiEvent::ModelDownloadProgress {
            model_id,
            progress,
            status,
        });
    }

    fn commit(&self, mutate: impl FnOnce(&mut UiSnapshot) -> UiEvent) {
        let mut state = self.lock();
        state.snapshot.revision = state.snapshot.revision.saturating_add(1);
        let event = mutate(&mut state.snapshot);
        let envelope = UiEventEnvelope {
            instance_id: self.instance_id.clone(),
            revision: state.snapshot.revision,
            generation: state.snapshot.generation,
            event,
        };
        // Broadcast inside the same critical section as the snapshot write so a
        // subscriber that subscribed first can drop revision <= snapshot.revision.
        let _ = self.events.send(envelope);
    }

    fn lock(&self) -> MutexGuard<'_, BusState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Default for UiEventBus {
    fn default() -> Self {
        Self::new()
    }
}

fn bus(app: &Backend) -> Option<&UiEventBus> {
    app.try_state::<Arc<UiEventBus>>().map(Arc::as_ref)
}

pub fn publish_phase(
    app: &Backend,
    phase: impl Into<String>,
    profile: Option<String>,
    lang: Option<String>,
    overlay_state: Option<String>,
) {
    if let Some(bus) = bus(app) {
        bus.publish_phase(phase, profile, lang, overlay_state);
    }
}

pub fn publish_partial_text(app: &Backend, text: impl Into<String>, translated: Option<String>) {
    if let Some(bus) = bus(app) {
        bus.publish_partial_text(text, translated);
    }
}

pub fn publish_partial_translation(app: &Backend, translated: impl Into<String>) {
    if let Some(bus) = bus(app) {
        bus.publish_partial_translation(translated);
    }
}

pub fn publish_final_text(app: &Backend, text: impl Into<String>, original: Option<String>) {
    if let Some(bus) = bus(app) {
        bus.publish_final_text(text, original);
    }
}

pub fn publish_notice(
    app: &Backend,
    code: impl Into<String>,
    level: impl Into<String>,
    detail: Option<String>,
    cleared: bool,
) {
    if let Some(bus) = bus(app) {
        bus.publish_notice(code, level, detail, cleared);
    }
}

pub fn publish_secure_input(app: &Backend, active: bool) {
    if let Some(bus) = bus(app) {
        bus.publish_secure_input(active);
    }
}

pub fn publish_tts_state(app: &Backend, speaking: bool) {
    if let Some(bus) = bus(app) {
        bus.publish_tts_state(speaking);
    }
}

pub fn publish_voice_state(
    app: &Backend,
    active: bool,
    mode: impl Into<String>,
    paused: bool,
    speaking: bool,
    status: Option<String>,
) {
    if let Some(bus) = bus(app) {
        bus.publish_voice_state(active, mode, paused, speaking, status);
    }
}

pub fn publish_hermes_approval(
    app: &Backend,
    pending_count: usize,
    approval_id: Option<String>,
    summary: Option<String>,
) {
    if let Some(bus) = bus(app) {
        bus.publish_hermes_approval(pending_count, approval_id, summary);
    }
}

pub fn publish_settings_changed(app: &Backend) {
    if let Some(bus) = bus(app) {
        bus.publish_settings_changed();
    }
}

pub fn request_open_window(app: &Backend, target: impl Into<String>) -> Option<WindowRequest> {
    bus(app).map(|bus| bus.request_open_window(target))
}

pub fn ack_window_request(app: &Backend, id: u64) -> bool {
    bus(app)
        .map(|bus| bus.ack_window_request(id))
        .unwrap_or(false)
}

pub fn publish_history_changed(app: &Backend, id: i64) {
    if let Some(bus) = bus(app) {
        bus.commit(|_| UiEvent::HistoryChanged {
            id: Some(id),
            deleted: Vec::new(),
        });
    }
}

pub(crate) fn publish_history_invalidated(app: &Backend) {
    if let Some(bus) = bus(app) {
        bus.commit(|_| UiEvent::HistoryChanged {
            id: None,
            deleted: Vec::new(),
        });
    }
}

pub fn publish_history_deleted(app: &Backend, deleted: Vec<i64>) {
    if !deleted.is_empty() {
        if let Some(bus) = bus(app) {
            bus.commit(|_| UiEvent::HistoryChanged { id: None, deleted });
        }
    }
}

pub fn publish_notices_changed(app: &Backend) {
    if let Some(bus) = bus(app) {
        bus.publish_notices_changed();
    }
}

pub(crate) fn publish_voice_draft(app: &Backend, id: u64, text: &str) {
    if let Some(bus) = bus(app) {
        bus.commit(|_| UiEvent::VoiceDraft {
            id,
            text: text.to_owned(),
        });
    }
}

pub fn publish_voice_ui_changed(app: &Backend) {
    if let Some(bus) = bus(app) {
        bus.publish_voice_ui_changed();
    }
}

pub fn publish_model_download_progress(
    app: &Backend,
    model_id: impl Into<String>,
    progress: f32,
    status: impl Into<String>,
) {
    if let Some(bus) = bus(app) {
        bus.publish_model_download_progress(model_id, progress, status);
    }
}

pub fn update_mic_level(app: &Backend, rms: f32, peak: f32) {
    if let Some(bus) = bus(app) {
        bus.update_mic_level(rms, peak);
    }
}

pub fn set_dictation_context(
    app: &Backend,
    settings: &crate::settings::AppSettings,
    profile: Option<&str>,
    post_process: bool,
) {
    let Some(bus) = bus(app) else { return };
    let provider = settings.active_post_process_provider();
    let editor = provider.is_some_and(|p| p.is_editor_target());
    let local = provider.is_some_and(|p| {
        p.id == crate::settings::APPLE_INTELLIGENCE_PROVIDER_ID
            || crate::settings::loopback_port_61966(&p.base_url)
    });
    bus.commit(|snapshot| {
        snapshot.profile = profile.map(str::to_owned);
        snapshot.lang = Some(settings.selected_language.clone());
        snapshot.dictation = Some(DictationContext {
            post_process,
            editor,
            local,
            translate_to_english: settings.translate_to_english,
            started_at_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
        });
        UiEvent::Snapshot(snapshot.clone())
    });
}

pub fn begin_dictation(app: &Backend, binding: &str) {
    if let Some(bus) = bus(app) {
        bus.bump_generation(Some(binding));
    }
}

pub fn bump_generation(app: &Backend) -> Option<u64> {
    bus(app).map(|bus| bus.bump_generation(None))
}

fn finite_or_zero(value: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

fn random_instance_id() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        let fallback = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        return format!("{fallback:032x}");
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::broadcast::error::TryRecvError;

    #[test]
    fn instance_id_is_hex_and_unique_per_bus() {
        let first = UiEventBus::new();
        let second = UiEventBus::new();
        assert_eq!(first.snapshot().instance_id.len(), 32);
        assert!(first
            .snapshot()
            .instance_id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(first.snapshot().instance_id, second.snapshot().instance_id);
        assert_eq!(first.snapshot().revision, 0);
    }

    #[test]
    fn subscribe_before_snapshot_discards_stale_revisions_without_gaps() {
        let bus = UiEventBus::new();
        bus.publish_phase("recording", None, None, Some("recording".into()));
        let (mut rx, _) = bus.subscribe();
        let snapshot = bus.snapshot();
        bus.publish_partial_text("hello", None);
        bus.publish_final_text("hello world", Some("hello world".into()));

        let mut seen = Vec::new();
        loop {
            match rx.try_recv() {
                Ok(envelope) => {
                    if envelope.revision <= snapshot.revision {
                        continue;
                    }
                    seen.push(envelope);
                }
                Err(TryRecvError::Empty) => break,
                Err(error) => panic!("unexpected recv error: {error}"),
            }
        }
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].revision, snapshot.revision + 1);
        assert_eq!(seen[1].revision, snapshot.revision + 2);
        assert!(matches!(seen[0].event, UiEvent::PartialText { .. }));
        assert!(matches!(seen[1].event, UiEvent::FinalText { .. }));
        assert_eq!(bus.snapshot().revision, seen[1].revision);
        assert_eq!(bus.snapshot().final_text.as_deref(), Some("hello world"));
    }

    #[test]
    fn revisions_are_monotonic_and_generation_bumps_independently() {
        let bus = UiEventBus::new();
        let (mut rx, _) = bus.subscribe();
        assert_eq!(bus.bump_generation(None), 1);
        bus.publish_phase("recording", None, None, Some("recording".into()));
        bus.publish_secure_input(true);
        let first = rx.try_recv().unwrap();
        let second = rx.try_recv().unwrap();
        let third = rx.try_recv().unwrap();
        assert_eq!(first.revision, 1);
        assert_eq!(second.revision, 2);
        assert_eq!(third.revision, 3);
        assert_eq!(first.generation, 1);
        assert_eq!(second.generation, 1);
        assert_eq!(third.generation, 1);
        assert_eq!(bus.snapshot().generation, 1);
        assert!(matches!(first.event, UiEvent::Snapshot(_)));
    }

    #[test]
    fn dictation_binding_survives_reconnect_until_the_next_turn() {
        let bus = UiEventBus::new();
        bus.bump_generation(Some("transcribe_with_post_process"));
        bus.publish_phase("locked", None, None, None);
        assert_eq!(
            bus.snapshot().recording_binding.as_deref(),
            Some("transcribe_with_post_process")
        );
        bus.bump_generation(None);
        assert_eq!(bus.snapshot().recording_binding, None);
    }

    #[test]
    fn dictation_context_survives_phase_changes_but_not_idle() {
        let bus = UiEventBus::new();
        bus.commit(|snapshot| {
            snapshot.profile = Some("Cursor".into());
            snapshot.lang = Some("ru".into());
            snapshot.dictation = Some(DictationContext {
                post_process: true,
                editor: true,
                local: true,
                translate_to_english: true,
                started_at_ms: 1234,
            });
            UiEvent::Snapshot(snapshot.clone())
        });
        bus.publish_phase("locked", None, None, None);
        assert_eq!(bus.snapshot().profile.as_deref(), Some("Cursor"));
        assert_eq!(bus.snapshot().lang.as_deref(), Some("ru"));
        bus.publish_phase("idle", None, None, None);
        assert!(bus.snapshot().dictation.is_none());
        assert!(bus.snapshot().profile.is_none());
    }

    #[test]
    fn bump_generation_clears_stale_transcript_fields() {
        let bus = UiEventBus::new();
        bus.publish_partial_text("old partial", Some("old translated".into()));
        bus.publish_final_text("old final", Some("old original".into()));
        assert_eq!(bus.bump_generation(None), 1);
        let snapshot = bus.snapshot();
        assert_eq!(snapshot.generation, 1);
        assert_eq!(snapshot.partial_text, None);
        assert_eq!(snapshot.translated, None);
        assert_eq!(snapshot.final_text, None);
        assert_eq!(snapshot.original, None);
        assert!(snapshot.revision >= 3);
    }

    #[tokio::test]
    async fn lagged_receiver_must_resync_from_snapshot() {
        let bus = UiEventBus::new();
        let (mut rx, _) = bus.subscribe();
        for index in 0..(EVENT_CAPACITY + 8) {
            bus.publish_partial_text(format!("t{index}"), None);
        }
        match rx.recv().await {
            Err(broadcast::error::RecvError::Lagged(_)) => {
                let snapshot = bus.snapshot();
                assert_eq!(snapshot.revision, (EVENT_CAPACITY + 8) as u64);
                assert_eq!(
                    snapshot.partial_text.as_deref(),
                    Some(format!("t{}", EVENT_CAPACITY + 7).as_str())
                );
            }
            other => panic!("expected lagged receiver, got {other:?}"),
        }
    }

    #[test]
    fn mic_level_watch_does_not_touch_snapshot_revision() {
        let bus = UiEventBus::new();
        let (_, mut mic) = bus.subscribe();
        bus.update_mic_level(0.25, 0.8);
        assert!(mic.has_changed().unwrap());
        let sample = *mic.borrow_and_update();
        assert_eq!(sample.rms, 0.25);
        assert_eq!(sample.peak, 0.8);
        assert_eq!(sample.seq, 1);
        assert_eq!(bus.snapshot().revision, 0);
        bus.update_mic_level(f32::NAN, f32::INFINITY);
        assert!(mic.has_changed().unwrap());
        let sample = *mic.borrow_and_update();
        assert_eq!(sample.rms, 0.0);
        assert_eq!(sample.peak, 0.0);
        assert_eq!(sample.seq, 2);
    }

    #[test]
    fn ui_event_serializes_with_snake_case_tag() {
        let event = UiEvent::Phase {
            phase: "recording".into(),
            profile: None,
            lang: Some("en".into()),
            overlay_state: Some("recording".into()),
        };
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["type"], "phase");
        assert_eq!(value["phase"], "recording");
        assert_eq!(event.type_name(), "phase");
    }

    #[test]
    fn request_open_window_is_durable_until_matching_ack() {
        let bus = UiEventBus::new();
        let (mut rx, _) = bus.subscribe();
        let first = bus.request_open_window("settings");
        assert_eq!(first.id, 1);
        assert_eq!(bus.snapshot().pending_window_request.as_ref(), Some(&first));
        let envelope = rx.try_recv().unwrap();
        assert!(matches!(
            envelope.event,
            UiEvent::OpenWindow { id: 1, ref target } if target == "settings"
        ));

        assert!(!bus.ack_window_request(99));
        assert_eq!(
            bus.snapshot().pending_window_request.as_ref().map(|r| r.id),
            Some(1)
        );

        let second = bus.request_open_window("voice-canvas");
        assert_eq!(second.id, 2);
        assert!(
            !bus.ack_window_request(1),
            "stale ack must not clear a newer request"
        );
        assert_eq!(
            bus.snapshot()
                .pending_window_request
                .as_ref()
                .map(|request| request.target.as_str()),
            Some("voice-canvas")
        );
        assert!(bus.ack_window_request(2));
        assert_eq!(bus.snapshot().pending_window_request, None);
    }
}
