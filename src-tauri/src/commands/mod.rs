pub mod audio;
pub mod automation;
pub mod history;
pub mod models;
pub mod transcription;
pub mod voice;

use crate::settings::{
    get_settings, update_checks_forced_disabled, write_settings, AppSettings, HudRenderer, LogLevel,
};
use crate::utils::cancel_current_operation;
use tauri::{AppHandle, Manager};
use tauri_plugin_opener::OpenerExt;

#[tauri::command]
#[specta::specta]
pub fn cancel_operation(app: AppHandle) {
    cancel_current_operation(&app);
}

#[tauri::command]
#[specta::specta]
pub fn is_portable() -> bool {
    crate::portable::is_portable()
}

#[tauri::command]
#[specta::specta]
pub fn is_update_checks_locked(app: AppHandle) -> bool {
    update_checks_forced_disabled(&app)
}

#[tauri::command]
#[specta::specta]
pub fn get_app_dir_path(app: AppHandle) -> Result<String, String> {
    let app_data_dir = crate::portable::app_data_dir(&app)
        .map_err(|e| format!("Failed to get app data directory: {}", e))?;

    Ok(app_data_dir.to_string_lossy().to_string())
}

#[tauri::command]
#[specta::specta]
pub fn get_app_settings(app: AppHandle) -> Result<AppSettings, String> {
    let mut settings = get_settings(&app);
    settings.stt_http_api_key.clear();
    Ok(settings)
}

#[tauri::command]
#[specta::specta]
pub fn get_default_settings() -> Result<AppSettings, String> {
    Ok(crate::settings::get_default_settings())
}

#[tauri::command]
#[specta::specta]
pub fn get_log_dir_path(app: AppHandle) -> Result<String, String> {
    let log_dir = crate::portable::app_log_dir(&app)
        .map_err(|e| format!("Failed to get log directory: {}", e))?;

    Ok(log_dir.to_string_lossy().to_string())
}

#[specta::specta]
#[tauri::command]
pub fn set_log_level(app: AppHandle, level: LogLevel) -> Result<(), String> {
    let tauri_log_level: tauri_plugin_log::LogLevel = level.into();
    let log_level: log::Level = tauri_log_level.into();
    // Update the file log level atomic so the filter picks up the new level
    crate::FILE_LOG_LEVEL.store(
        log_level.to_level_filter() as u8,
        std::sync::atomic::Ordering::Relaxed,
    );

    let mut settings = get_settings(&app);
    settings.log_level = level;
    write_settings(&app, settings);

    Ok(())
}

#[specta::specta]
#[tauri::command]
pub fn open_recordings_folder(app: AppHandle) -> Result<(), String> {
    let app_data_dir = crate::portable::app_data_dir(&app)
        .map_err(|e| format!("Failed to get app data directory: {}", e))?;

    let recordings_dir = app_data_dir.join("recordings");

    let path = recordings_dir.to_string_lossy().as_ref().to_string();
    app.opener()
        .open_path(path, None::<String>)
        .map_err(|e| format!("Failed to open recordings folder: {}", e))?;

    Ok(())
}

#[specta::specta]
#[tauri::command]
pub fn open_log_dir(app: AppHandle) -> Result<(), String> {
    let log_dir = crate::portable::app_log_dir(&app)
        .map_err(|e| format!("Failed to get log directory: {}", e))?;

    let path = log_dir.to_string_lossy().as_ref().to_string();
    app.opener()
        .open_path(path, None::<String>)
        .map_err(|e| format!("Failed to open log directory: {}", e))?;

    Ok(())
}

#[specta::specta]
#[tauri::command]
pub fn open_app_data_dir(app: AppHandle) -> Result<(), String> {
    let app_data_dir = crate::portable::app_data_dir(&app)
        .map_err(|e| format!("Failed to get app data directory: {}", e))?;

    let path = app_data_dir.to_string_lossy().as_ref().to_string();
    app.opener()
        .open_path(path, None::<String>)
        .map_err(|e| format!("Failed to open app data directory: {}", e))?;

    Ok(())
}

/// Check if Apple Intelligence is available on this device.
/// Called by the frontend when the user selects Apple Intelligence provider.
#[specta::specta]
#[tauri::command]
pub fn check_apple_intelligence_available() -> bool {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        crate::apple_intelligence::check_apple_intelligence_availability()
    }
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    {
        false
    }
}

/// Try to initialize Enigo (keyboard/mouse simulation).
/// On macOS, this will return an error if accessibility permissions are not granted.
#[specta::specta]
#[tauri::command]
pub fn initialize_enigo(app: AppHandle) -> Result<(), String> {
    use crate::input::EnigoState;

    // Check if already initialized
    if app.try_state::<EnigoState>().is_some() {
        log::debug!("Enigo already initialized");
        return Ok(());
    }

    // Try to initialize
    match EnigoState::new() {
        Ok(enigo_state) => {
            app.manage(enigo_state);
            log::info!("Enigo initialized successfully after permission grant");
            Ok(())
        }
        Err(e) => {
            if cfg!(target_os = "macos") {
                log::warn!(
                    "Failed to initialize Enigo: {} (accessibility permissions may not be granted)",
                    e
                );
            } else {
                log::warn!("Failed to initialize Enigo: {}", e);
            }
            Err(format!("Failed to initialize input system: {}", e))
        }
    }
}

/// Marker state to track if shortcuts have been initialized.
pub struct ShortcutsInitialized;

/// Initialize keyboard shortcuts.
/// On macOS, this should be called after accessibility permissions are granted.
/// This is idempotent - calling it multiple times is safe.
#[specta::specta]
#[tauri::command]
pub fn initialize_shortcuts(app: AppHandle) -> Result<(), String> {
    // Check if already initialized
    if app.try_state::<ShortcutsInitialized>().is_some() {
        log::debug!("Shortcuts already initialized");
        return Ok(());
    }

    // Initialize shortcuts
    crate::shortcut::init_shortcuts(&app);

    // Mark as initialized before reconciling the macOS Secure Input fallback.
    app.manage(ShortcutsInitialized);
    crate::secure_input::reconcile_fallback(&app);

    log::info!("Shortcuts initialized successfully");
    Ok(())
}

/// React calls this after the settings UI has mounted and registered listeners.
/// Flushes any Voice Canvas navigation queued while the window was lazy or closed.
#[specta::specta]
#[tauri::command]
pub fn frontend_ready(app: AppHandle) -> Result<(), String> {
    crate::mark_frontend_ready(&app);
    Ok(())
}

/// Mark onboarding as finished; called when its last screen closes, so quitting
/// midway resumes the flow.
#[specta::specta]
#[tauri::command]
pub fn complete_onboarding(app: AppHandle) -> Result<(), String> {
    let mut settings = crate::settings::get_settings(&app);
    settings.onboarding_completed = true;
    crate::settings::write_settings(&app, settings);
    Ok(())
}

#[specta::specta]
#[tauri::command]
pub async fn change_hud_renderer_setting(
    app: AppHandle,
    renderer: HudRenderer,
) -> Result<(), String> {
    let mut settings = get_settings(&app);
    if renderer == HudRenderer::NativeHud && !settings.control_api_enabled {
        return Err("Enable the Control API to use the Native macOS HUD".into());
    }
    settings.hud_renderer = renderer;
    write_settings(&app, settings);
    crate::events::publish_settings_changed(&app);
    let app_for_reconcile = app.clone();
    let _ = tokio::task::spawn_blocking(move || {
        crate::hud_supervisor::reconcile(&app_for_reconcile);
    })
    .await;
    Ok(())
}

#[specta::specta]
#[tauri::command]
pub fn change_lazy_main_window_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = get_settings(&app);
    settings.lazy_main_window = enabled;
    write_settings(&app, settings);
    crate::events::publish_settings_changed(&app);
    Ok(())
}

#[specta::specta]
#[tauri::command]
pub async fn change_native_editor_enabled_setting(
    app: AppHandle,
    enabled: bool,
) -> Result<(), String> {
    let previous = get_settings(&app);
    let mut settings = previous.clone();
    settings.native_editor_enabled = enabled;
    write_settings(&app, settings);
    if let Err(err) = crate::editor::runtime::reconcile_from_app_checked(&app).await {
        write_settings(&app, previous);
        let _ = crate::editor::runtime::reconcile_from_app_checked(&app).await;
        return Err(err);
    }
    crate::events::publish_settings_changed(&app);
    Ok(())
}

#[specta::specta]
#[tauri::command]
pub async fn change_native_editor_compat_port_setting(
    app: AppHandle,
    port: u16,
) -> Result<(), String> {
    let previous = get_settings(&app);
    let mut settings = previous.clone();
    settings.native_editor_compat_port = port;
    write_settings(&app, settings);
    if let Err(err) = crate::editor::runtime::reconcile_from_app_checked(&app).await {
        write_settings(&app, previous);
        let _ = crate::editor::runtime::reconcile_from_app_checked(&app).await;
        return Err(err);
    }
    crate::events::publish_settings_changed(&app);
    Ok(())
}
