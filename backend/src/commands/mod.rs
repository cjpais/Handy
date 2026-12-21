pub mod audio;
pub mod models;
pub mod transcription;
pub mod voice;
use crate::runtime::Backend as EngineContext;
fn open_dir(path: std::path::PathBuf) -> Result<(), String> {
    std::fs::create_dir_all(&path).map_err(|e| e.to_string())?;
    let status = std::process::Command::new("/usr/bin/open")
        .arg(&path)
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("Failed to open {}: {status}", path.display()));
    }
    Ok(())
}
pub fn open_recordings_folder(app: EngineContext) -> Result<(), String> {
    open_dir(
        crate::portable::app_data_dir(&app)
            .map_err(|e| e.to_string())?
            .join("recordings"),
    )
}
pub fn open_log_dir(app: EngineContext) -> Result<(), String> {
    open_dir(crate::portable::app_log_dir(&app).map_err(|e| e.to_string())?)
}
pub fn open_app_data_dir(app: EngineContext) -> Result<(), String> {
    open_dir(crate::portable::app_data_dir(&app).map_err(|e| e.to_string())?)
}
pub fn initialize_enigo(app: EngineContext) -> Result<(), String> {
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
pub fn initialize_shortcuts(app: EngineContext) -> Result<(), String> {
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
pub fn complete_onboarding(app: EngineContext) -> Result<(), String> {
    let mut settings = crate::settings::get_settings(&app);
    settings.onboarding_completed = true;
    crate::settings::write_settings(&app, settings);
    Ok(())
}
