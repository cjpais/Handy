use crate::runtime::Backend;
use log::warn;
use std::sync::Arc;

use crate::actions::ACTION_MAP;
use crate::managers::audio::AudioRecordingManager;
use crate::settings::get_settings;
use crate::transcription_coordinator::is_transcribe_binding;
use crate::TranscriptionCoordinator;

pub fn handle_shortcut_event(
    app: &Backend,
    binding_id: &str,
    hotkey_string: &str,
    is_pressed: bool,
) {
    // Silence active TTS immediately on any dictation or cancel keypress before
    // loading settings or entering the coordinator. When idle this is a single atomic load.
    let interrupted_tts =
        if is_pressed && (is_transcribe_binding(binding_id) || binding_id == "cancel") {
            app.try_state::<Arc<crate::voice::TtsManager>>()
                .is_some_and(|tts| {
                    if tts.is_active() {
                        tts.stop_now(binding_id).stopped
                    } else {
                        false
                    }
                })
        } else {
            false
        };

    let settings = get_settings(app);

    // Transcribe bindings are handled by the coordinator.
    if is_transcribe_binding(binding_id) {
        if let Some(coordinator) = app.try_state::<TranscriptionCoordinator>() {
            coordinator.send_input(
                binding_id,
                hotkey_string,
                is_pressed,
                settings.shortcut_activation,
                std::time::Duration::from_millis(settings.hold_threshold_ms),
            );
        } else {
            warn!("TranscriptionCoordinator is not initialized");
        }
        return;
    }

    let Some(action) = ACTION_MAP.get(binding_id) else {
        warn!(
            "No action defined in ACTION_MAP for shortcut ID '{}'. Shortcut: '{}', Pressed: {}",
            binding_id, hotkey_string, is_pressed
        );
        return;
    };

    // Cancel is available during recording, Edit Mode startup, or active TTS playback.
    if binding_id == "cancel" {
        let audio_manager = app.state::<Arc<AudioRecordingManager>>();
        if is_pressed
            && (audio_manager.is_recording() || crate::actions::edit_selection_is_starting())
        {
            action.start(app, binding_id, hotkey_string);
        } else if interrupted_tts {
            return;
        }
        return;
    }

    // Remaining bindings (e.g. "test") use simple start/stop on press/release.
    if is_pressed {
        action.start(app, binding_id, hotkey_string);
    } else {
        action.stop(app, binding_id, hotkey_string, std::time::Instant::now());
    }
}
