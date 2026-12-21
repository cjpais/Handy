//! Native HUD projection. Swift owns all window geometry and rendering.
use crate::{events, runtime::Backend};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

#[derive(Clone, Debug, serde::Serialize)]
pub struct VoiceOverlayPayload {
    pub active: bool,
    pub state: crate::voice::ConversationState,
    pub mode: crate::voice::ConversationMode,
    pub turn_count: usize,
    pub active_tasks: usize,
    pub t3_bound: bool,
}

#[derive(Default)]
struct Overlay {
    enabled: bool,
    session: bool,
    live: bool,
    notice: Option<u64>,
    generation: u64,
}

fn overlay() -> MutexGuard<'static, Overlay> {
    static OVERLAY: std::sync::LazyLock<Mutex<Overlay>> = std::sync::LazyLock::new(Mutex::default);
    OVERLAY.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Overlay {
    fn hide(&mut self, app: &Backend) {
        self.notice = None;
        self.session = false;
        self.live = false;
        events::publish_phase(app, "idle", None, None, Some("hidden".into()));
    }
}

pub fn update_overlay_enabled_cache(enabled: bool) {
    overlay().enabled = enabled;
}

pub fn update_overlay_position(app: &Backend) {
    events::publish_settings_changed(app);
}

fn show_overlay_state(app: &Backend, state: &str) {
    let mut hud = overlay();
    hud.notice = None;
    hud.session = hud.enabled;
    hud.live = state == "streaming";
    events::publish_phase(app, state, None, None, Some(state.into()));
}

pub fn emit_recording_ready(app: &Backend) {
    if overlay().enabled {
        let _ = app.emit("recording-ready", ());
    }
}

/// Shows the recording overlay window with fade-in animation
pub fn show_recording_overlay(app_handle: &Backend) {
    show_overlay_state(app_handle, "recording");
}

/// Shows the larger streaming overlay that displays live transcription text
pub fn show_streaming_overlay(app_handle: &Backend) {
    show_overlay_state(app_handle, "streaming");
}

/// Shows the transcribing overlay window
pub fn show_transcribing_overlay(app_handle: &Backend) {
    show_overlay_state(app_handle, "transcribing");
}

/// Shows the processing overlay window
pub fn show_processing_overlay(app_handle: &Backend) {
    show_overlay_state(app_handle, "processing");
}

pub fn show_voice_overlay(app: &Backend, payload: VoiceOverlayPayload) {
    let mut hud = overlay();
    hud.notice = None;
    hud.session = true;
    hud.live = false;
    update_voice_overlay(app, payload);
}

pub fn update_voice_overlay(app: &Backend, payload: VoiceOverlayPayload) {
    publish_voice_overlay_state(app, &payload);
    let _ = app.emit("voice-overlay-state", payload);
}

pub fn hide_voice_overlay(app: &Backend) {
    hide_recording_overlay(app);
}

pub fn show_overlay_notice(app: &Backend) {
    let mut hud = overlay();
    if !hud.enabled {
        hud.hide(app);
        return;
    }
    hud.session = false;
    let state = if hud.live { "live_notice" } else { "notice" };
    hud.generation += 1;
    let generation = hud.generation;
    hud.notice = Some(generation);
    events::publish_phase(app, state, None, None, Some(state.into()));
    let app = app.clone();
    crate::runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(4)).await;
        let mut hud = overlay();
        if hud.notice == Some(generation) {
            hud.hide(&app);
        }
    });
}

pub fn is_session_showing() -> bool {
    overlay().session
}

pub fn hide_recording_overlay(app: &Backend) {
    overlay().hide(app);
}

pub fn publish_live_preview(app_handle: &Backend, text: &str, translated: Option<String>) {
    crate::events::publish_partial_text(app_handle, text, translated);
}

fn publish_voice_overlay_state(app_handle: &Backend, payload: &VoiceOverlayPayload) {
    let mode = serde_json::to_value(payload.mode)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "brainstorm".into());
    let status = serde_json::to_value(payload.state)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned));
    let paused = matches!(payload.state, crate::voice::ConversationState::Paused);
    let speaking = matches!(payload.state, crate::voice::ConversationState::Speaking);
    crate::events::publish_voice_state(app_handle, payload.active, mode, paused, speaking, status);
}

fn mic_level_from_bars(levels: &[f32]) -> (f32, f32) {
    if levels.is_empty() {
        return (0.0, 0.0);
    }
    let mut sum_squares = 0.0f32;
    let mut peak = 0.0f32;
    for &level in levels {
        let value = if level.is_finite() { level.abs() } else { 0.0 };
        sum_squares += value * value;
        if value > peak {
            peak = value;
        }
    }
    ((sum_squares / levels.len() as f32).sqrt(), peak)
}

pub fn emit_levels(app_handle: &Backend, levels: &[f32]) {
    let (rms, peak) = mic_level_from_bars(levels);
    events::update_mic_level(app_handle, rms, peak);
}
