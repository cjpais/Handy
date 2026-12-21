mod actions;
mod app_context;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod apple_intelligence;
mod audio_feedback;
pub mod audio_toolkit;
mod autostart;
mod catalog;
mod chinese_script;
pub mod cli;
mod clipboard;
mod commands;
mod control_api;
mod dictation_history;
mod dictation_perf;
pub mod editor;
pub mod engine_supervisor;
pub(crate) mod events;
mod helpers;
mod hud_supervisor;
mod input;
mod language_detection;
mod languages;
mod llm_client;
mod macos_ax;
mod managers;
mod memory;
mod notices;
mod overlay;
mod paste_tx;
pub mod portable;
#[cfg(target_os = "linux")]
mod primary_selection;
pub mod secrets;
mod secure_input;
mod settings;
mod shortcut;
mod signal_handle;
mod stt_http;
mod system_languages;
mod transcription_coordinator;
mod transcription_hook;
mod tray;
mod tray_i18n;
mod utils;
pub mod voice;
pub mod webkit_renderer;

pub use cli::CliArgs;
#[cfg(debug_assertions)]
use specta_typescript::{BigIntExportBehavior, Typescript};
use tauri_specta::{collect_commands, collect_events, Builder};
#[cfg(target_os = "linux")]
pub use utils::apply_handy_gdk_backend;
pub use utils::env_flag_enabled;
#[cfg(target_os = "linux")]
pub use utils::{disable_gamescope_wsi_layer, gamescope_wsi_disabled_by_handy};

use env_filter::Builder as EnvFilterBuilder;
use managers::audio::AudioRecordingManager;
use managers::history::HistoryManager;
use managers::model::ModelManager;
use managers::transcription::TranscriptionManager;
use managers::transcription_jobs::TranscriptionJobManager;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use tauri::image::Image;
pub use transcription_coordinator::TranscriptionCoordinator;

use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Listener, Manager};
use tauri_plugin_autostart::MacosLauncher;
use tauri_plugin_log::{Builder as LogBuilder, RotationStrategy, Target, TargetKind};

use crate::settings::get_settings;

// Global atomic to store the file log level filter
// We use u8 to store the log::LevelFilter as a number
pub static FILE_LOG_LEVEL: AtomicU8 = AtomicU8::new(log::LevelFilter::Debug as u8);

/// When `true`, log records are also forwarded to the webview via the
/// `log://log` event for the debug panel's live log viewer. Gated on debug
/// mode — the live log viewer is its only consumer and only exists in debug
/// mode — so normal runs never broadcast log records (which can include file
/// paths or transcribed text) onto the frontend event bus. Synced at startup
/// and whenever debug mode is toggled (see `shortcut::change_debug_mode_setting`).
pub static WEBVIEW_LOG_STREAMING: AtomicBool = AtomicBool::new(false);

fn level_filter_from_u8(value: u8) -> log::LevelFilter {
    match value {
        0 => log::LevelFilter::Off,
        1 => log::LevelFilter::Error,
        2 => log::LevelFilter::Warn,
        3 => log::LevelFilter::Info,
        4 => log::LevelFilter::Debug,
        5 => log::LevelFilter::Trace,
        _ => log::LevelFilter::Trace,
    }
}

fn build_console_filter() -> env_filter::Filter {
    let mut builder = EnvFilterBuilder::new();

    match std::env::var("RUST_LOG") {
        Ok(spec) if !spec.trim().is_empty() => {
            if let Err(err) = builder.try_parse(&spec) {
                log::warn!(
                    "Ignoring invalid RUST_LOG value '{}': {}. Falling back to info-level console logging",
                    spec,
                    err
                );
                builder.filter_level(log::LevelFilter::Info);
            }
        }
        _ => {
            builder.filter_level(log::LevelFilter::Info);
        }
    }

    builder.build()
}

/// Frontend readiness and any Voice Canvas navigation queued until React mounts.
/// Both fields live under one mutex so a ready check cannot race a queued navigation.
#[derive(Default)]
struct MainWindowNavState {
    ready: bool,
    pending_navigation: Option<String>,
}

pub struct FrontendUiState {
    inner: std::sync::Mutex<MainWindowNavState>,
}

impl Default for FrontendUiState {
    fn default() -> Self {
        Self {
            inner: std::sync::Mutex::new(MainWindowNavState::default()),
        }
    }
}

fn lock_nav_state(state: &FrontendUiState) -> std::sync::MutexGuard<'_, MainWindowNavState> {
    state.inner.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn mark_frontend_unready(app: &AppHandle) {
    if let Some(state) = app.try_state::<FrontendUiState>() {
        lock_nav_state(&state).ready = false;
    }
}

/// Queue `navigate-voice-mode` until the settings frontend signals ready.
pub(crate) fn request_voice_canvas_navigation(app: &AppHandle) {
    let Some(state) = app.try_state::<FrontendUiState>() else {
        return;
    };
    let emit_now = {
        let mut nav = lock_nav_state(&state);
        if nav.ready && app.get_webview_window("main").is_some() {
            true
        } else {
            nav.pending_navigation = Some("navigate-voice-mode".into());
            false
        }
    };
    if emit_now {
        let _ = app.emit("navigate-voice-mode", ());
    }
}

pub(crate) fn mark_frontend_ready(app: &AppHandle) {
    let pending = app.try_state::<FrontendUiState>().and_then(|state| {
        let mut nav = lock_nav_state(&state);
        nav.ready = true;
        nav.pending_navigation.take()
    });
    if pending.as_deref() == Some("navigate-voice-mode") {
        let _ = app.emit("navigate-voice-mode", ());
    }
}

/// Create the settings `WKWebView` if it does not already exist.
pub(crate) fn create_main_window(app: &AppHandle) -> Result<tauri::WebviewWindow, String> {
    if let Some(existing) = app.get_webview_window("main") {
        return Ok(existing);
    }

    mark_frontend_unready(app);

    let mut win_builder =
        tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::App("/".into()))
            .title("Handy")
            .inner_size(utils::MAIN_WINDOW_SIZE.0, utils::MAIN_WINDOW_SIZE.1)
            .min_inner_size(utils::MAIN_WINDOW_SIZE.0, utils::MAIN_WINDOW_SIZE.1)
            .resizable(true)
            .maximizable(true)
            .visible(false);

    if let Some(data_dir) = portable::data_dir() {
        win_builder = win_builder.data_directory(data_dir.join("webview"));
    }

    let main_window = win_builder.build().map_err(|e| e.to_string())?;

    #[cfg(target_os = "macos")]
    {
        let bar = utils::measure_title_bar(&main_window);
        if bar > 0.0 {
            let (width, height) = utils::MAIN_WINDOW_SIZE;
            let size = tauri::LogicalSize::new(width, height + bar);
            let _ = main_window.set_min_size(Some(size));
            let _ = main_window.set_size(size);
            let _ = main_window.center();
        }
    }

    #[cfg(target_os = "windows")]
    {
        let _ = main_window.with_webview(|webview| unsafe {
            use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings3;
            use windows::core::Interface;

            let result = webview
                .controller()
                .CoreWebView2()
                .and_then(|core| core.Settings())
                .and_then(|settings| settings.cast::<ICoreWebView2Settings3>())
                .and_then(|settings| settings.SetAreBrowserAcceleratorKeysEnabled(false));

            if let Err(error) = result {
                log::warn!("Failed to disable WebView2 browser accelerators: {error}");
            }
        });
    }

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    shortcut::apply_window_theme(app, settings::get_settings(app).theme);

    Ok(main_window)
}

/// True when window opens should go to HandyUI rather than the legacy WebView.
///
/// `--legacy-webview` always keeps the WebView path. Native desktop queues
/// requests even before the helper handshake so startup never allocates a
/// `WKWebView`; a failed or exhausted supervisor falls back so Settings stays
/// reachable.
pub(crate) fn should_route_window_to_native_hud(
    mode: crate::settings::DesktopUiMode,
    native_desktop_owns_ui: bool,
) -> bool {
    mode == crate::settings::DesktopUiMode::NativeDesktop && native_desktop_owns_ui
}

/// True when startup should allocate the settings and overlay `WKWebView`s.
pub(crate) fn should_create_startup_webviews(mode: crate::settings::DesktopUiMode) -> bool {
    mode != crate::settings::DesktopUiMode::NativeDesktop
}

/// Open settings or Voice Canvas. When native desktop still owns the UI,
/// HandyUI owns the window and the request is stored durably until Swift
/// acknowledges it.
pub(crate) fn request_desktop_window(app: &AppHandle, target: &str) {
    if should_route_window_to_native_hud(
        crate::settings::desktop_ui_mode(app),
        !crate::hud_supervisor::is_native_hud_fallback(),
    ) {
        crate::events::request_open_window(app, target);
        return;
    }
    show_main_window(app);
    if target == "voice-canvas" {
        request_voice_canvas_navigation(app);
    }
}

pub(crate) fn show_main_window(app: &AppHandle) {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let handle = app.clone();
    if let Err(error) = app.run_on_main_thread(move || {
        show_main_window_on_main(&handle);
        let _ = tx.send(());
    }) {
        log::error!("Failed to dispatch main window show onto the main thread: {error}");
        return;
    }
    // `run_on_main_thread` runs inline on the main thread, so this never deadlocks.
    let _ = rx.recv();
}

fn show_main_window_on_main(app: &AppHandle) {
    if app.get_webview_window("main").is_none() {
        if let Err(e) = create_main_window(app) {
            log::error!("Failed to create main window: {}", e);
            return;
        }
    }

    if let Some(main_window) = app.get_webview_window("main") {
        if let Err(e) = main_window.unminimize() {
            log::error!("Failed to unminimize webview window: {}", e);
        }
        if let Err(e) = main_window.show() {
            log::error!("Failed to show webview window: {}", e);
        }
        if let Err(e) = main_window.set_focus() {
            log::error!("Failed to focus webview window: {}", e);
        }
        #[cfg(target_os = "macos")]
        {
            if let Err(e) = app.set_activation_policy(tauri::ActivationPolicy::Regular) {
                log::error!("Failed to set activation policy to Regular: {}", e);
            }
        }
        return;
    }

    let webview_labels = app.webview_windows().keys().cloned().collect::<Vec<_>>();
    log::error!(
        "Main window not found. Webview labels: {:?}",
        webview_labels
    );
}

#[cfg(target_os = "macos")]
fn accessibility_trusted() -> bool {
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrusted() -> i32;
    }
    unsafe { AXIsProcessTrusted() != 0 }
}

/// `Some(true)` when macOS reports microphone access denied or restricted.
/// `None` when the status cannot be read.
#[cfg(target_os = "macos")]
fn macos_microphone_denied() -> Option<bool> {
    #[link(name = "AVFoundation", kind = "framework")]
    extern "C" {}

    use objc2::msg_send;
    use objc2::runtime::AnyClass;
    use objc2_foundation::NSString;

    let class = AnyClass::get(c"AVCaptureDevice")?;
    let media_type = NSString::from_str("soun");
    // AVAuthorizationStatus: 1 restricted, 2 denied.
    let status: isize = unsafe { msg_send![class, authorizationStatusForMediaType: &*media_type] };
    Some(status == 1 || status == 2)
}

/// Initialize Enigo and global shortcuts from Rust when permissions already
/// allow it. Idempotent: React's later `initialize_*` calls stay no-ops.
fn maybe_initialize_input_from_rust(app: &AppHandle) {
    let settings = settings::get_settings(app);
    if !settings.onboarding_completed {
        return;
    }

    #[cfg(target_os = "macos")]
    if !accessibility_trusted() {
        log::debug!("Skipping Rust-side input init: accessibility permission is not granted");
        return;
    }

    if let Err(e) = commands::initialize_enigo(app.clone()) {
        log::warn!("Rust-side Enigo initialization failed: {e}");
    }
    if let Err(e) = commands::initialize_shortcuts(app.clone()) {
        log::warn!("Rust-side shortcut initialization failed: {e}");
    }
}

/// Choose the macOS activation policy the process *launches* with.
///
/// Must run between `build()` and `run()`: that is the only point where
/// `App::set_activation_policy` sets tao's initial policy, which
/// `applicationDidFinishLaunching` then applies directly. Calling the
/// `AppHandle` variant from `setup` (which Tauri runs on `RunEvent::Ready`,
/// i.e. after launch) is instead a runtime Regular → Accessory demotion of an
/// already-activated foreground app — the transition Apple documents as
/// unreliable, and what left a Dock icon behind for start-hidden and
/// login-item launches on macOS 26+ (#1787). Launching as Accessory avoids the
/// transition entirely; showing the window later promotes to Regular, which is
/// the supported direction.
///
/// Only a hidden start into the menu bar drops the Dock icon; with the tray off
/// Handy lives in the Dock. Headless one-shot runs are left alone.
#[cfg(target_os = "macos")]
fn apply_startup_activation_policy(app: &mut tauri::App, headless_mode: bool) {
    if headless_mode {
        return;
    }

    let cli_args = app.state::<CliArgs>().inner().clone();
    let settings = settings::get_settings(app.handle());

    if tray::starts_hidden(&settings, &cli_args) && tray::tray_enabled(&settings, &cli_args) {
        log::info!("Starting hidden in the menu bar: launching as Accessory (no Dock icon)");
        app.set_activation_policy(tauri::ActivationPolicy::Accessory);
    }
}

#[allow(unused_variables)]
fn should_force_show_permissions_window(app: &AppHandle) -> bool {
    #[cfg(target_os = "windows")]
    {
        let model_manager = app.state::<Arc<ModelManager>>();
        let has_downloaded_models = model_manager
            .get_available_models()
            .iter()
            .any(|model| model.is_downloaded);

        if !has_downloaded_models {
            return false;
        }

        let status = commands::audio::get_windows_microphone_permission_status();
        if status.supported && status.overall_access == commands::audio::PermissionAccess::Denied {
            log::info!(
                "Windows microphone permissions are denied; forcing main window visible for onboarding"
            );
            return true;
        }
    }

    #[cfg(target_os = "macos")]
    {
        let settings = get_settings(app);
        if settings.lazy_main_window {
            if !accessibility_trusted() {
                log::info!(
                    "macOS Accessibility permission is missing; forcing main window visible for onboarding"
                );
                return true;
            }
            if macos_microphone_denied() == Some(true) {
                log::info!(
                    "macOS microphone permission is denied; forcing main window visible for onboarding"
                );
                return true;
            }
        }
    }

    false
}

fn initialize_core_logic(app_handle: &AppHandle) {
    // Note: Enigo (keyboard/mouse simulation) is NOT initialized here.
    // The frontend is responsible for calling the `initialize_enigo` command
    // after onboarding completes. This avoids triggering permission dialogs
    // on macOS before the user is ready.

    // Initialize the managers. The audio recorder receives the streaming router
    // explicitly, so always-on microphone startup can wire live-preview frames
    // even before Tauri state is populated.
    let model_manager =
        Arc::new(ModelManager::new(app_handle).expect("Failed to initialize model manager"));
    let transcription_manager = Arc::new(
        TranscriptionManager::new(app_handle, model_manager.clone())
            .expect("Failed to initialize transcription manager"),
    );
    let recording_manager = Arc::new(
        AudioRecordingManager::new(app_handle, transcription_manager.stream_router())
            .expect("Failed to initialize recording manager"),
    );
    let history_manager =
        Arc::new(HistoryManager::new(app_handle).expect("Failed to initialize history manager"));

    // Add managers to Tauri's managed state
    app_handle.manage(recording_manager.clone());
    app_handle.manage(model_manager.clone());
    app_handle.manage(transcription_manager.clone());
    app_handle.manage(history_manager.clone());
    app_handle.manage(dictation_history::Writer::new().expect("Failed to start history writer"));
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(e) = recording_manager.preload_vad() {
            log::debug!("VAD pre-load failed: {e}");
        }
    });
    app_handle.manage(tray::TrayState::new());
    app_handle.manage(TranscriptionJobManager::new(app_handle));
    let tts_manager = Arc::new(voice::TtsManager::new(app_handle.clone()));
    let voice_session = Arc::new(voice::VoiceSessionManager::new(
        app_handle.clone(),
        tts_manager.clone(),
    ));
    let voice_convo = Arc::new(voice::VoiceConversationManager::new(
        app_handle.clone(),
        voice_session.clone(),
        tts_manager.clone(),
    ));
    app_handle.manage(tts_manager);
    app_handle.manage(voice_session);
    app_handle.manage(voice_convo);

    // Note: Shortcuts are NOT initialized here.
    // The frontend is responsible for calling the `initialize_shortcuts` command
    // after permissions are confirmed (on macOS) or after onboarding completes.
    // This matches the pattern used for Enigo initialization.

    // Set up signal handlers for toggling transcription. On Linux, SIGUSR1 is
    // deliberately not handled — it belongs to WebKitGTK's garbage collector
    // (#1660) — see signal_handle.rs.
    #[cfg(unix)]
    signal_handle::setup_signal_handler(app_handle.clone());

    // The macOS activation policy for a start-hidden launch is applied before
    // the event loop runs (see `apply_startup_activation_policy`), not here:
    // by the time `setup` runs the app has already launched as a Regular
    // (Dock) app, and demoting it at runtime is unreliable (#1787).

    // Get the current theme to set the appropriate initial icon
    let initial_theme = tray::get_current_theme(app_handle);

    // Choose the appropriate initial icon based on theme
    let initial_icon_path = tray::get_icon_path(initial_theme, tray::TrayIconState::Idle, false);

    let mut tray_builder = TrayIconBuilder::with_id("handy")
        .icon(
            Image::from_path(
                app_handle
                    .path()
                    .resolve(initial_icon_path, tauri::path::BaseDirectory::Resource)
                    .unwrap(),
            )
            .unwrap(),
        )
        .tooltip(tray::tray_tooltip())
        .icon_as_template(true);

    // Windows notification-area convention: left click opens the app, right click
    // shows the menu. Elsewhere (macOS menu bar, Linux) the menu stays on left click.
    #[cfg(target_os = "windows")]
    {
        tray_builder = tray_builder
            .show_menu_on_left_click(false)
            .on_tray_icon_event(|tray, event| {
                use tauri::tray::{MouseButton, MouseButtonState, TrayIconEvent};
                let opens_window = matches!(
                    event,
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } | TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    }
                );
                if opens_window {
                    request_desktop_window(tray.app_handle(), "settings");
                }
            });
    }
    #[cfg(not(target_os = "windows"))]
    {
        tray_builder = tray_builder.show_menu_on_left_click(true);
    }

    let tray = tray_builder
        .on_menu_event(|app, event| match event.id.as_ref() {
            "settings" => {
                request_desktop_window(app, "settings");
            }
            "secure_input_warning" => {
                // Full explanation lives in the settings-window banner
                request_desktop_window(app, "settings");
            }
            "notice" => {
                request_desktop_window(app, "settings");
            }
            "check_updates" => {
                let settings = settings::get_settings(app);
                if settings::update_checks_effectively_enabled(app, &settings) {
                    request_desktop_window(app, "settings");
                    let _ = app.emit("check-for-updates", ());
                }
            }
            "copy_last_transcript" => {
                let handle = app.clone();
                app.state::<dictation_history::Writer>().enqueue(move || {
                    tray::copy_last_transcript(&handle);
                });
            }
            "unload_model" => {
                let transcription_manager = app.state::<Arc<TranscriptionManager>>();
                if !transcription_manager.is_model_loaded() {
                    log::warn!("No model is currently loaded.");
                    return;
                }
                if let Err(e) = transcription_manager.ensure_model_unlocked() {
                    log::warn!("{}", e);
                    return;
                }
                transcription_manager.request_unload();
                log::info!("Model unloaded via tray.");
            }
            "cancel" => {
                use crate::utils::cancel_current_operation;

                // Use centralized cancellation that handles all operations
                cancel_current_operation(app);
            }
            "quit" => {
                app.exit(0);
            }
            id if id.starts_with("model_select:") => {
                let model_id = id.strip_prefix("model_select:").unwrap().to_string();
                let current_model = settings::get_settings(app).selected_model;
                if model_id == current_model {
                    return;
                }
                let app_clone = app.clone();
                std::thread::spawn(move || {
                    match commands::models::switch_active_model(&app_clone, &model_id) {
                        Ok(()) => {
                            log::info!("Model switched to {} via tray.", model_id);
                        }
                        Err(e) => {
                            log::error!("Failed to switch model via tray: {}", e);
                        }
                    }
                    tray::update_tray_menu(&app_clone);
                });
            }
            "post_processing_toggle" => tray::switch_post_processing(app, None),
            id if id.starts_with("post_processing_prompt:") => {
                tray::switch_post_processing(app, id.strip_prefix("post_processing_prompt:"));
            }
            id if id.starts_with("language_select:") => {
                let language = id.strip_prefix("language_select:").unwrap().to_string();
                if let Err(e) =
                    shortcut::change_selected_language_setting(app.clone(), language.clone())
                {
                    log::error!("Failed to switch language via tray: {}", e);
                    return;
                }
                log::info!("Language switched to {} via tray.", language);
                tray::rebuild_tray_menu(app);
            }
            _ => {}
        })
        .build(app_handle)
        .unwrap();
    app_handle.manage(tray);

    // Initialize tray menu with idle state
    tray::update_tray_menu(app_handle);

    if !tray::tray_enabled_for(app_handle) {
        tray::set_tray_visibility(app_handle, false);
    }

    let app_for_settings = app_handle.clone();
    app_handle.listen("settings-changed", move |_| {
        tray::update_tray_menu(&app_for_settings);
    });

    // Refresh tray menu when model state changes
    let app_handle_for_listener = app_handle.clone();
    app_handle.listen("model-state-changed", move |_| {
        tray::update_tray_menu(&app_handle_for_listener);
    });
    // A download or delete can change what the language submenu offers (the
    // language detector arriving makes Auto usable).
    for event in ["model-download-complete", "model-deleted"] {
        let app_handle_for_listener = app_handle.clone();
        app_handle.listen(event, move |_| {
            tray::update_tray_menu(&app_handle_for_listener);
        });
    }

    // Apply the autostart preference (SMAppService login item on macOS 13+,
    // tauri-plugin-autostart elsewhere)
    autostart::apply_autostart(
        app_handle,
        settings::get_settings(app_handle).autostart_enabled,
    );

    // Native desktop owns drawing once the helper is configured; skip
    // allocating the recording_overlay WebView until native HUD fails or
    // `--legacy-webview` keeps the WebView path.
    if should_create_startup_webviews(settings::desktop_ui_mode(app_handle)) {
        utils::create_recording_overlay(app_handle);
    }
}

#[tauri::command]
#[specta::specta]
fn trigger_update_check(app: AppHandle) -> Result<(), String> {
    let settings = settings::get_settings(&app);
    if !settings::update_checks_effectively_enabled(&app, &settings) {
        return Ok(());
    }
    app.emit("check-for-updates", ())
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Whether `--no-tray` was passed; the settings page then treats the tray as off.
#[tauri::command]
#[specta::specta]
fn is_no_tray_flag_set(app: AppHandle) -> bool {
    app.state::<CliArgs>().no_tray
}

#[tauri::command]
#[specta::specta]
fn show_main_window_command(app: AppHandle) -> Result<(), String> {
    request_desktop_window(&app, "settings");
    Ok(())
}

/// Convert an unexpected panic on the headless worker into a normal CLI
/// failure. Without this guard the Tauri event loop remains alive after the
/// worker exits, leaving `--transcribe-file` hung indefinitely.
fn run_headless_guarded<F>(operation: F) -> i32
where
    F: FnOnce() -> i32,
{
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(operation)) {
        Ok(code) => code,
        Err(payload) => {
            let message = if let Some(message) = payload.downcast_ref::<&str>() {
                (*message).to_string()
            } else if let Some(message) = payload.downcast_ref::<String>() {
                message.clone()
            } else {
                "unknown panic".to_string()
            };
            eprintln!("error: headless transcription panicked: {message}");
            1
        }
    }
}

#[cfg(test)]
mod headless_guard_tests {
    use super::run_headless_guarded;

    #[test]
    fn preserves_normal_exit_codes() {
        assert_eq!(run_headless_guarded(|| 2), 2);
    }

    #[test]
    fn converts_worker_panics_to_runtime_failures() {
        assert_eq!(run_headless_guarded(|| panic!("simulated failure")), 1);
    }
}

#[cfg(test)]
mod desktop_window_routing_tests {
    use super::should_route_window_to_native_hud;
    use crate::settings::DesktopUiMode;

    #[test]
    fn legacy_webview_never_routes_to_native_hud() {
        assert!(!should_route_window_to_native_hud(
            DesktopUiMode::LegacyWebview,
            true
        ));
        assert!(!should_route_window_to_native_hud(
            DesktopUiMode::LegacyWebview,
            false
        ));
    }

    #[test]
    fn native_desktop_routes_until_fallback() {
        assert!(should_route_window_to_native_hud(
            DesktopUiMode::NativeDesktop,
            true
        ));
        assert!(!should_route_window_to_native_hud(
            DesktopUiMode::NativeDesktop,
            false
        ));
    }

    #[test]
    fn native_desktop_skips_startup_webviews() {
        use super::should_create_startup_webviews;
        assert!(!should_create_startup_webviews(
            DesktopUiMode::NativeDesktop
        ));
        assert!(should_create_startup_webviews(DesktopUiMode::LegacyWebview));
    }
}

/// Headless one-shot transcription for the `--transcribe-file` / `--list-devices`
/// path. Drives the same `TranscriptionManager::transcribe` the app uses; no
/// mic, no VAD, no download. Returns a process exit code (0 ok, 1 runtime
/// failure, 2 bad input/usage).
fn run_headless_transcription(app: &AppHandle, args: &CliArgs) -> i32 {
    use std::time::Instant;

    // --list-devices: print registered compute devices (with indices) and exit.
    // Useful on multi-GPU machines to discover the index for --device-index.
    if args.list_devices {
        let tm = app.state::<Arc<TranscriptionManager>>();
        let devices = match crate::managers::transcription::describe_compute_devices(&tm) {
            Ok(devices) => devices,
            Err(e) => {
                eprintln!("error: {}", e);
                return 1;
            }
        };
        if devices.is_empty() {
            println!("No transcribe-cpp compute devices registered.");
        } else {
            println!("transcribe-cpp compute devices:");
            for d in &devices {
                println!("  {}", d);
            }
        }
        if args.transcribe_file.is_none() {
            return 0;
        }
    }

    // --list-models: print the model registry (catalog + on-disk + custom) with
    // their ids — the same ids `--model` accepts — then exit. `--json` emits the
    // full ModelInfo array for scripting.
    if args.list_models {
        let model_manager = app.state::<Arc<ModelManager>>();
        let models = model_manager.get_available_models();
        if args.json {
            match serde_json::to_string_pretty(&models) {
                Ok(s) => println!("{}", s),
                Err(e) => {
                    eprintln!("error: failed to serialize models: {}", e);
                    return 1;
                }
            }
        } else if models.is_empty() {
            println!("No models available.");
        } else {
            println!("Available models (✓ = installed):");
            let width = models.iter().map(|m| m.id.len()).max().unwrap_or(0);
            for m in &models {
                let mark = if m.is_downloaded { "✓" } else { " " };
                let rec = if m.is_recommended {
                    "  [recommended]"
                } else {
                    ""
                };
                println!(
                    "  {}  {:<width$}  {}{}",
                    mark,
                    m.id,
                    m.name,
                    rec,
                    width = width
                );
            }
        }
        if args.transcribe_file.is_none() {
            return 0;
        }
    }

    let Some(wav) = args.transcribe_file.clone() else {
        return 0;
    };

    // read_wav_samples reads 16-bit int samples and does no validation; the app
    // only ever saves 16 kHz mono 16-bit PCM, so reject anything else rather than
    // transcribe garbage / mis-time / mis-decode.
    match hound::WavReader::open(&wav) {
        Ok(reader) => {
            let spec = reader.spec();
            if spec.sample_rate != 16_000
                || spec.channels != 1
                || spec.bits_per_sample != 16
                || spec.sample_format != hound::SampleFormat::Int
            {
                eprintln!(
                    "error: expected 16 kHz mono 16-bit PCM WAV, got {} Hz / {} ch / {}-bit {:?}",
                    spec.sample_rate, spec.channels, spec.bits_per_sample, spec.sample_format
                );
                return 2;
            }
        }
        Err(e) => {
            eprintln!("error: cannot open {}: {}", wav.display(), e);
            return 2;
        }
    }

    let samples = match crate::audio_toolkit::read_wav_samples(&wav) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: failed to read {}: {}", wav.display(), e);
            return 2;
        }
    };
    let audio_secs = samples.len() as f64 / 16_000.0;

    let tm = app.state::<Arc<TranscriptionManager>>();

    let settings = get_settings(app);
    let http = settings.uses_http_stt();
    let model_id = if http {
        settings.stt_http_model
    } else {
        args.model.clone().unwrap_or(settings.selected_model)
    };
    if !http && model_id.is_empty() {
        eprintln!("error: no model selected (pass --model or pick one in the app)");
        return 2;
    }

    // --device-index hard-selects a compute device by its --list-devices registry
    // index (transcribe-cpp / whisper-family models only; not persisted). Omit it
    // to use the persisted accelerator setting.
    let device_index = args.device_index;
    let requested_device = match device_index {
        Some(idx) => format!("index {}", idx),
        None => "settings".to_string(),
    };

    // Cold load (timed).
    let load_start = Instant::now();
    let bound_backend = if http {
        Some("http".to_string())
    } else {
        if let Err(e) = tm.load_model_with_device(&model_id, device_index) {
            eprintln!("error: load_model('{}') failed: {}", model_id, e);
            return 1;
        }
        tm.current_backend()
    };
    let load_ms = load_start.elapsed().as_millis() as u64;

    let runs = args.repeat.unwrap_or(1).max(1);
    let mut times_ms: Vec<u64> = Vec::new();
    let mut text = String::new();
    for i in 0..runs {
        // If the model's unload-timeout is "Immediately", transcribe() unloads
        // the engine after each run; reload (untimed) so repeats keep working
        // and the inference timing below stays clean.
        if !http && !tm.is_model_loaded() {
            if let Err(e) = tm.load_model_with_device(&model_id, device_index) {
                eprintln!("error: reload before run {} failed: {}", i + 1, e);
                return 1;
            }
        }
        let t = Instant::now();
        match tm.transcribe(samples.clone()) {
            Ok(out) => text = out,
            Err(e) => {
                eprintln!("error: transcribe failed: {}", e);
                return 1;
            }
        }
        times_ms.push(t.elapsed().as_millis() as u64);
    }
    let best_ms = times_ms.iter().copied().min().unwrap_or(0);
    let rtf = if best_ms > 0 {
        audio_secs / (best_ms as f64 / 1000.0)
    } else {
        0.0
    };

    if args.json {
        println!(
            "{}",
            serde_json::json!({
                "model": model_id,
                "requested_device": requested_device,
                "bound_backend": bound_backend,
                "audio_secs": audio_secs,
                "load_ms": load_ms,
                "transcribe_ms": times_ms,
                "best_ms": best_ms,
                "rtf": rtf,
                "text": text,
            })
        );
    } else {
        println!(
            "model={} device={} backend={} audio={:.2}s load={}ms best={}ms rtf={:.2}x",
            model_id,
            requested_device,
            bound_backend.as_deref().unwrap_or("?"),
            audio_secs,
            load_ms,
            best_ms,
            rtf,
        );
        println!("text: {}", text);
    }
    0
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run(cli_args: CliArgs) {
    // Avoid ggml-metal residency-set teardown assertions when a native engine
    // outlives the Tauri shutdown sequence (#1902). This must happen before
    // transcribe-cpp initializes its Metal device. Advanced users can restore
    // upstream residency behavior with HANDY_METAL_RESIDENCY=1.
    #[cfg(target_os = "macos")]
    if std::env::var("HANDY_METAL_RESIDENCY").as_deref() == Ok("1") {
        // ggml treats GGML_METAL_NO_RESIDENCY as presence-based, so remove an
        // inherited value as well when explicitly opting back in.
        std::env::remove_var("GGML_METAL_NO_RESIDENCY");
    } else {
        std::env::set_var("GGML_METAL_NO_RESIDENCY", "1");
    }

    // Pin glibc's dynamic mmap threshold before the first large allocation,
    // so per-dictation transient buffers are returned to the OS on free
    // instead of accumulating in malloc arenas (#1792). No-op off Linux/glibc.
    memory::init_allocator();

    // Detect portable mode before anything else
    portable::init();

    // Parse console logging directives from RUST_LOG, falling back to info-level logging
    // when the variable is unset
    let console_filter = build_console_filter();

    let specta_builder = Builder::<tauri::Wry>::new()
        .commands(collect_commands![
            commands::automation::update_automation_setting,
            commands::automation::update_automation_item,
            commands::voice::voice_get_state,
            commands::voice::voice_get_input_status,
            commands::voice::voice_check_hermes_status,
            commands::voice::voice_start_conversation,
            commands::voice::voice_stop_conversation,
            commands::voice::voice_send_turn,
            commands::voice::voice_speak_test,
            commands::voice::voice_stop_speaking,
            commands::voice::voice_list_t3_threads,
            commands::voice::voice_delegate_task,
            commands::voice::voice_steer_hermes_task,
            commands::voice::voice_approve_hermes_task,
            commands::voice::voice_cancel_task,
            commands::voice::voice_pause_conversation,
            commands::voice::voice_resume_conversation,
            commands::voice::voice_open_main_window,
            commands::voice::voice_send_plan_to_t3,
            commands::voice::voice_save_session_record,
            commands::voice::voice_list_session_records,
            commands::voice::voice_promote_session_record,
            commands::voice::voice_get_overlay_position,
            commands::voice::voice_move_overlay,
            commands::voice::voice_reset_overlay_position,
            shortcut::change_binding,
            shortcut::reset_binding,
            shortcut::change_shortcut_activation_setting,
            shortcut::change_hold_threshold_ms_setting,
            shortcut::change_audio_feedback_setting,
            shortcut::change_audio_feedback_volume_setting,
            shortcut::change_sound_theme_setting,
            shortcut::change_theme_setting,
            shortcut::change_start_hidden_setting,
            shortcut::change_autostart_setting,
            shortcut::change_translate_to_english_setting,
            shortcut::change_selected_language_setting,
            shortcut::change_spoken_languages_setting,
            shortcut::change_overlay_position_setting,
            shortcut::change_overlay_style_setting,
            shortcut::change_debug_mode_setting,
            shortcut::change_word_correction_threshold_setting,
            shortcut::change_extra_recording_buffer_setting,
            shortcut::change_language_detection_setting,
            shortcut::change_language_detection_window_setting,
            shortcut::change_paste_delay_ms_setting,
            shortcut::change_paste_delay_after_ms_setting,
            shortcut::change_reliable_paste_setting,
            shortcut::change_paste_method_setting,
            shortcut::get_available_typing_tools,
            shortcut::change_typing_tool_setting,
            shortcut::change_external_script_path_setting,
            shortcut::change_clipboard_handling_setting,
            shortcut::change_auto_submit_setting,
            shortcut::change_auto_submit_key_setting,
            shortcut::change_post_process_enabled_setting,
            shortcut::change_experimental_enabled_setting,
            shortcut::change_post_process_base_url_setting,
            shortcut::change_post_process_api_format_setting,
            shortcut::change_post_process_api_key_setting,
            shortcut::change_post_process_model_setting,
            shortcut::set_post_process_provider,
            shortcut::fetch_post_process_models,
            shortcut::add_post_process_prompt,
            shortcut::update_post_process_prompt,
            shortcut::delete_post_process_prompt,
            shortcut::set_post_process_selected_prompt,
            shortcut::update_custom_words,
            shortcut::suspend_all_bindings,
            shortcut::resume_all_bindings,
            shortcut::change_mute_while_recording_setting,
            shortcut::change_append_trailing_space_setting,
            shortcut::change_lazy_stream_close_setting,
            shortcut::change_vad_enabled_setting,
            shortcut::change_long_form_chunking_setting,
            shortcut::change_vad_backend_setting,
            shortcut::change_filler_word_removal_enabled_setting,
            shortcut::change_chinese_script_setting,
            shortcut::change_app_language_setting,
            shortcut::change_update_checks_setting,
            shortcut::change_show_whats_new_on_update_setting,
            shortcut::change_whats_new_last_seen_version_setting,
            shortcut::change_keyboard_implementation_setting,
            shortcut::get_keyboard_implementation,
            shortcut::change_show_tray_icon_setting,
            shortcut::change_transcribe_accelerator_setting,
            shortcut::change_transcribe_gpu_device,
            shortcut::get_available_accelerators,
            shortcut::handy_keys::start_handy_keys_recording,
            shortcut::handy_keys::stop_handy_keys_recording,
            secure_input::get_secure_input_status,
            secure_input::run_keyboard_diagnostic,
            trigger_update_check,
            show_main_window_command,
            is_no_tray_flag_set,
            commands::cancel_operation,
            commands::is_portable,
            commands::is_update_checks_locked,
            commands::get_app_dir_path,
            commands::get_app_settings,
            commands::get_default_settings,
            commands::get_log_dir_path,
            commands::set_log_level,
            commands::open_recordings_folder,
            commands::open_log_dir,
            commands::open_app_data_dir,
            commands::check_apple_intelligence_available,
            commands::initialize_enigo,
            commands::initialize_shortcuts,
            commands::frontend_ready,
            commands::complete_onboarding,
            commands::change_hud_renderer_setting,
            commands::change_lazy_main_window_setting,
            commands::change_native_editor_enabled_setting,
            commands::change_native_editor_compat_port_setting,
            commands::models::get_available_models,
            commands::models::get_model_info,
            commands::models::download_model,
            commands::models::download_language_detector,
            commands::models::is_language_detector_downloaded,
            commands::models::delete_model,
            commands::models::get_retired_models,
            commands::models::delete_retired_model,
            commands::models::cancel_download,
            commands::models::set_active_model,
            commands::models::get_current_model,
            commands::models::get_transcription_model_status,
            commands::models::is_model_loading,
            commands::models::rescan_local_models,
            commands::audio::update_microphone_mode,
            commands::audio::get_microphone_mode,
            commands::audio::get_windows_microphone_permission_status,
            commands::audio::open_microphone_privacy_settings,
            commands::audio::get_available_microphones,
            commands::audio::set_selected_microphone,
            commands::audio::get_selected_microphone,
            commands::audio::get_available_output_devices,
            commands::audio::set_selected_output_device,
            commands::audio::get_selected_output_device,
            commands::audio::play_test_sound,
            commands::audio::check_custom_sounds,
            commands::audio::set_clamshell_microphone,
            commands::audio::get_clamshell_microphone,
            commands::audio::is_recording,
            commands::audio::get_microphone_channels,
            commands::audio::set_selected_channel,
            commands::audio::change_airpods_mode_setting,
            commands::transcription::set_model_unload_timeout,
            commands::transcription::get_model_load_status,
            commands::transcription::get_language_status,
            commands::transcription::unload_model_manually,
            commands::history::get_history_entries,
            commands::history::toggle_history_entry_saved,
            commands::history::get_audio_file_path,
            commands::history::delete_history_entry,
            commands::history::retry_history_entry_transcription,
            commands::history::cancel_history_entry_transcription,
            commands::history::transcribe_file,
            commands::history::update_history_limit,
            commands::history::update_recording_retention_period,
            helpers::clamshell::is_laptop,
            notices::get_active_notices,
            notices::dismiss_notice,
            notices::dismiss_overlay_notice,
        ])
        .events(collect_events![
            managers::history::HistoryUpdatePayload,
            managers::transcription_jobs::TranscriptionJob,
            managers::transcription::StreamTextEvent,
            managers::transcription::StreamPhaseEvent,
            transcription_coordinator::RecordingStateEvent,
            actions::TranscriptionCompleteEvent,
            notices::NoticesChanged,
        ]);

    #[cfg(debug_assertions)] // <- Only export on non-release builds
    specta_builder
        .export(
            Typescript::default().bigint(BigIntExportBehavior::Number),
            "../src/bindings.ts",
        )
        .expect("Failed to export typescript bindings");

    let invoke_handler = specta_builder.invoke_handler();

    // The headless path must run as its own instance (see the single-instance
    // note below), not forward to an already-running app.
    let headless_mode =
        cli_args.transcribe_file.is_some() || cli_args.list_devices || cli_args.list_models;

    #[allow(unused_mut)]
    let mut builder = tauri::Builder::default()
        .device_event_filter(tauri::DeviceEventFilter::Always)
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            LogBuilder::new()
                .level(log::LevelFilter::Trace) // Set to most verbose level globally
                .max_file_size(500_000)
                .rotation_strategy(RotationStrategy::KeepOne)
                .clear_targets()
                .targets([
                    // Console output respects RUST_LOG environment variable. In
                    // headless mode (--transcribe-file/--list-devices/--list-models)
                    // stdout carries only the result (JSON or plain), so send console
                    // logs to stderr instead to keep stdout clean for CI parsing.
                    Target::new(if headless_mode {
                        TargetKind::Stderr
                    } else {
                        TargetKind::Stdout
                    })
                    .filter({
                        let console_filter = console_filter.clone();
                        move |metadata| console_filter.enabled(metadata)
                    }),
                    // File logs respect the user's settings (stored in FILE_LOG_LEVEL atomic)
                    Target::new(if let Some(data_dir) = portable::data_dir() {
                        TargetKind::Folder {
                            path: data_dir.join("logs"),
                            file_name: Some("handy".into()),
                        }
                    } else {
                        TargetKind::LogDir {
                            file_name: Some("handy".into()),
                        }
                    })
                    .filter(|metadata| {
                        let file_level = FILE_LOG_LEVEL.load(Ordering::Relaxed);
                        metadata.level() <= level_filter_from_u8(file_level)
                    }),
                    // Stream logs to the webview (via the `log://log` event) so the
                    // debug panel's live log viewer can show them in real time. Only
                    // active while debug mode is on (its sole consumer), and shares the
                    // file log level so the "Log Level" setting controls verbosity.
                    Target::new(TargetKind::Webview).filter(|metadata| {
                        WEBVIEW_LOG_STREAMING.load(Ordering::Relaxed)
                            && metadata.level()
                                <= level_filter_from_u8(FILE_LOG_LEVEL.load(Ordering::Relaxed))
                    }),
                ])
                .build(),
        );

    #[cfg(target_os = "macos")]
    {
        builder = builder.plugin(tauri_nspanel::init());
    }

    // Single-instance forwards CLI args to an already-running Handy and exits.
    // That would make the headless path
    // (--transcribe-file/--list-devices/--list-models) a silent no-op whenever the
    // app is already open, so skip it in headless mode and run a standalone
    // instance instead.
    if !headless_mode {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if args.iter().any(|a| a == "--toggle-transcription") {
                signal_handle::send_transcription_input(app, "transcribe", "CLI");
            } else if args.iter().any(|a| a == "--toggle-post-process") {
                signal_handle::send_transcription_input(app, "transcribe_with_post_process", "CLI");
            } else if args.iter().any(|a| a == "--toggle-edit-selection") {
                signal_handle::send_transcription_input(app, "edit_selection", "CLI");
            } else if args.iter().any(|a| a == "--reedit-last") {
                crate::actions::reedit_last(app);
            } else if args.iter().any(|a| a == "--cancel") {
                crate::utils::cancel_current_operation(app);
            } else {
                // A second process was launched without remote-control flags
                // (e.g. the binary run from a shell). On macOS, relaunching the
                // bundle from Spotlight/Finder/Dock does not start a process —
                // it arrives as RunEvent::Reopen below — but treat this the
                // same way: raise the window and recreate a possibly vanished
                // tray icon (#1948).
                #[cfg(target_os = "macos")]
                if !crate::control_api::is_menubar_ready() {
                    tray::recreate_tray_icon(app);
                }
                request_desktop_window(app, "settings");
            }
        }));
    }

    #[allow(unused_mut)]
    let mut app = builder
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_os::init())
        .plugin(system_languages::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_macos_permissions::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_store::Builder::default().build())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec![]),
        ))
        .manage(cli_args.clone())
        .manage(notices::NoticeStore::default())
        .setup(move |app| {
            #[cfg(target_os = "windows")]
            log::info!(
                "Vulkan layer policy: VK_LOADER_LAYERS_DISABLE={:?}, HANDY_KEEP_VULKAN_IMPLICIT_LAYERS={}",
                std::env::var_os("VK_LOADER_LAYERS_DISABLE"),
                utils::env_flag_enabled("HANDY_KEEP_VULKAN_IMPLICIT_LAYERS"),
            );
            #[cfg(target_os = "linux")]
            log::info!(
                "GTK backend: GDK_BACKEND={:?}, HANDY_GDK_BACKEND={:?} (applied: {})",
                std::env::var_os("GDK_BACKEND"),
                std::env::var_os("HANDY_GDK_BACKEND"),
                std::env::var("HANDY_GDK_BACKEND").is_ok_and(|v| !v.trim().is_empty()),
            );
            #[cfg(target_os = "linux")]
            log::info!(
                "Gamescope WSI layer policy: DISABLE_GAMESCOPE_WSI={:?} (set by Handy: {})",
                std::env::var_os("DISABLE_GAMESCOPE_WSI"),
                utils::gamescope_wsi_disabled_by_handy(),
            );
            system_languages::log_system_languages();

            specta_builder.mount_events(app);

            // Headless one-shot path (`--transcribe-file` / `--list-devices` /
            // `--list-models`): initialize only what transcription needs — the
            // store/paths plugins, the model + transcription managers, and the
            // transcribe-cpp backend + accelerator settings — then run on a worker
            // thread and exit. Deliberately skips the window, tray, overlay, audio
            // recorder (so it never opens the mic, even with always_on_microphone),
            // signal handlers, and autostart that initialize_core_logic sets up.
            if headless_mode {
                let app_handle = app.handle().clone();
                let model_manager = Arc::new(
                    ModelManager::new(&app_handle).expect("Failed to initialize model manager"),
                );
                let transcription_manager = Arc::new(
                    TranscriptionManager::new(&app_handle, model_manager.clone())
                        .expect("Failed to initialize transcription manager"),
                );
                managers::transcription::report_compute_devices(&transcription_manager);
                app_handle.manage(model_manager);
                app_handle.manage(transcription_manager);

                let handle = app_handle.clone();
                let args = cli_args.clone();
                std::thread::spawn(move || {
                    let code = run_headless_guarded(|| run_headless_transcription(&handle, &args));
                    // Drop the loaded engine before exit so its transcription
                    // worker is told to shut down cleanly.
                    if let Some(tm) = handle.try_state::<Arc<TranscriptionManager>>() {
                        let _ = tm.unload_model();
                    }
                    // process::exit (not app.exit, which exits 0 regardless) so the
                    // exit code propagates to the shell for CI gating. Flush first
                    // since process::exit runs no destructors / buffer flushes.
                    use std::io::Write;
                    let _ = std::io::stdout().flush();
                    let _ = std::io::stderr().flush();
                    std::process::exit(code);
                });
                return Ok(());
            }

            app.manage(FrontendUiState::default());
            app.manage(hud_supervisor::HudSupervisor::new());
            let editor_runtime = std::sync::Arc::new(editor::EditorRuntime::new());
            app.manage(editor_runtime);

            let mut settings = get_settings(app.handle());

            // Create main window programmatically so we can set data_directory
            // for portable mode (redirects WebView2 cache to portable Data dir).
            // `lazy_main_window` defers that WebView until the first show.
            if !settings.lazy_main_window
                && should_create_startup_webviews(settings::desktop_ui_mode_from(
                    settings.hud_renderer,
                    cli_args.legacy_webview,
                ))
            {
                create_main_window(app.handle()).map_err(|e| {
                    Box::<dyn std::error::Error>::from(std::io::Error::other(e))
                })?;
            }

            // Apply the persisted appearance theme to the native title bar before
            // the window is shown, so it matches the in-app palette without a flash
            // of the wrong theme. See `apply_window_theme` for what this does per
            // platform. `create_main_window` also applies it for lazy creation.
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            if app.get_webview_window("main").is_some() {
                shortcut::apply_window_theme(app.handle(), settings.theme);
            }

            // CLI --debug flag overrides debug_mode and log level (runtime-only, not persisted)
            if cli_args.debug {
                settings.debug_mode = true;
                settings.log_level = settings::LogLevel::Trace;
            }

            let tauri_log_level: tauri_plugin_log::LogLevel = settings.log_level.into();
            let file_log_level: log::Level = tauri_log_level.into();
            // Store the file log level in the atomic for the filter to use
            FILE_LOG_LEVEL.store(file_log_level.to_level_filter() as u8, Ordering::Relaxed);
            // Only forward logs to the webview while debug mode is on (the live log
            // viewer is the sole consumer and only exists in debug mode). This also
            // honors the runtime `--debug` override applied to `settings` above.
            // Build the runtime first: its Trace logs would re-enter spawn() mid-init and deadlock.
            let _ = tauri::async_runtime::handle();
            WEBVIEW_LOG_STREAMING.store(settings.debug_mode, Ordering::Relaxed);
            let app_handle = app.handle().clone();
            let ui_events = std::sync::Arc::new(events::UiEventBus::new());
            app.manage(ui_events.clone());
            app.listen("model-state-changed", move |_| {
                ui_events.publish_model_state_changed();
            });
            app.manage(TranscriptionCoordinator::new(app_handle.clone()));

            initialize_core_logic(&app_handle);
            editor::runtime::spawn_reconcile(app_handle.clone());

            // Secure Input monitor (macOS): detects stuck secure input that
            // silently blocks keyed shortcuts, warns the user, and activates
            // the Carbon fallback. See secure_input.rs and issue #1578.
            secure_input::init(&app_handle);

            // Returning users with permissions already granted must not depend
            // on the settings WebView mounting: lazy windows and --start-hidden
            // would otherwise leave Enigo and global shortcuts dead.
            maybe_initialize_input_from_rust(&app_handle);

            // Populate the overlay-enabled cache from initial settings so the
            // audio path (overlay::emit_levels, called ~24 Hz during recording)
            // can do a single atomic load instead of reading the Tauri store.
            // Kept in sync by shortcut::change_overlay_style_setting.
            overlay::update_overlay_enabled_cache(
                settings.overlay_style != settings::OverlayStyle::None,
            );

            if settings.control_api_enabled {
                control_api::start(app_handle.clone(), settings.control_api_port);
            }

            control_api::start_ui_ipc(app_handle.clone());
            hud_supervisor::start_if_configured(&app_handle);

            // Pre-warm GPU/accelerator enumeration on a background thread. The first
            // device listing opens the GPU, which on macOS loads ggml's Metal library
            // and compiles it when the system shader cache does not have it yet, so it
            // stays off the startup path. get_available_accelerators then enumerates
            // ORT execution providers and transcribe-cpp compute devices; without this
            // the cost is paid synchronously when the user first opens Advanced
            // settings, freezing the UI. The device list is kept by the
            // transcription engine and refreshed by every worker it starts that may
            // use the GPU (CPU-only workers can't see it).
            let devices_app_handle = app_handle.clone();
            std::thread::spawn(move || {
                let tm = devices_app_handle.state::<Arc<TranscriptionManager>>();
                crate::managers::transcription::report_compute_devices(&tm);
                let _ = crate::managers::transcription::get_available_accelerators(&tm);
            });

            // Permission onboarding always opens the window. Native desktop
            // queues HandyUI instead of allocating a settings WKWebView.
            let should_force_show = should_force_show_permissions_window(&app_handle);
            let native_desktop = settings::desktop_ui_mode(&app_handle)
                == settings::DesktopUiMode::NativeDesktop;
            if native_desktop {
                let needs_onboarding = !settings.onboarding_completed || {
                    #[cfg(target_os = "macos")]
                    {
                        !accessibility_trusted() || macos_microphone_denied() == Some(true)
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        false
                    }
                };
                if needs_onboarding {
                    request_desktop_window(&app_handle, "onboarding");
                } else if should_force_show || !tray::starts_hidden(&settings, &cli_args) {
                    request_desktop_window(&app_handle, "settings");
                }
            } else if should_force_show || !tray::starts_hidden(&settings, &cli_args) {
                request_desktop_window(&app_handle, "settings");
            }

            // Handy wasn't running, so no single-instance callback handles this flag; do it here (#2554).
            // Must stay at the end of setup(): recording starts immediately and needs the managers, tray and overlay.
            if cli_args.toggle_transcription {
                signal_handle::send_transcription_input(&app_handle, "transcribe", "CLI");
            } else if cli_args.toggle_post_process {
                signal_handle::send_transcription_input(
                    &app_handle,
                    "transcribe_with_post_process",
                    "CLI",
                );
            } else if cli_args.toggle_edit_selection {
                signal_handle::send_transcription_input(&app_handle, "edit_selection", "CLI");
            } else if cli_args.reedit_last {
                crate::actions::reedit_last(&app_handle);
            }

            Ok(())
        })
        .on_window_event(|window, event| match event {
            tauri::WindowEvent::CloseRequested { api, .. } => {
                let tray_enabled = tray::tray_enabled_for(window.app_handle());

                // Windows/Linux without a tray: nowhere to live, so closing quits.
                #[cfg(not(target_os = "macos"))]
                if !tray_enabled && window.label() == "main" {
                    window.app_handle().exit(0);
                    return;
                }

                api.prevent_close();
                let _res = window.hide();

                // macOS: menu bar only (tray on) or stay in the Dock (tray off).
                #[cfg(target_os = "macos")]
                if tray_enabled {
                    let res = window
                        .app_handle()
                        .set_activation_policy(tauri::ActivationPolicy::Accessory);
                    if let Err(e) = res {
                        log::error!("Failed to set activation policy: {}", e);
                    }
                }
            }
            tauri::WindowEvent::ThemeChanged(theme) => {
                log::info!("Theme changed to: {:?}", theme);
                // Re-apply the current tray state with the new theme's icon set
                utils::refresh_tray_icon(window.app_handle());
            }
            _ => {}
        })
        .invoke_handler(invoke_handler)
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    // Must sit between build() and run(): see the doc comment.
    #[cfg(target_os = "macos")]
    apply_startup_activation_policy(&mut app, headless_mode);

    app.run(|app, event| match &event {
        tauri::RunEvent::ExitRequested { .. } => {
            hud_supervisor::shutdown(app);
            control_api::stop_ui_ipc();
            if let Some(runtime) = app.try_state::<Arc<editor::EditorRuntime>>() {
                tauri::async_runtime::block_on(runtime.shutdown());
            }
            if let Some(convo) = app.try_state::<Arc<voice::VoiceConversationManager>>() {
                let _ = convo.stop();
            }
            if let Some(session) = app.try_state::<Arc<voice::VoiceSessionManager>>() {
                let _ = session.stop();
            }
            if let Some(tts) = app.try_state::<Arc<voice::TtsManager>>() {
                tts.shutdown();
            }
            if let Some(audio) = app.try_state::<Arc<AudioRecordingManager>>() {
                audio.finish_recording_output_on_exit();
            }
        }
        tauri::RunEvent::Exit => {
            if let Some(writer) = app.try_state::<dictation_history::Writer>() {
                writer.flush();
            }
        }
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Reopen { .. } => {
            // Fired when the already-running bundle is launched again from
            // Spotlight/Finder or the Dock icon is clicked. If the settings
            // window is hidden, the user is likely looking for a tray icon
            // that vanished (#1948): recreate it. When the window is
            // already visible this is just a focus request and the tray is
            // left alone.
            let window_visible = app
                .get_webview_window("main")
                .and_then(|w| w.is_visible().ok())
                .unwrap_or(false);
            if !window_visible && !crate::control_api::is_menubar_ready() {
                tray::recreate_tray_icon(app);
            }
            request_desktop_window(app, "settings");
        }
        // No transcription teardown on exit: transcribe.cpp runs only in the
        // worker process, which exits by itself as soon as this process's end
        // of its stdin closes, even if it is hung. Waiting on an unload here
        // could block quitting behind a hung model load.
        _ => {}
    });
}
