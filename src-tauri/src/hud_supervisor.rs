//! Supervises the macOS native HUD helper (`HandyUI`).
//!
//! Handy owns the helper process: it resolves the binary, waits for a
//! readiness handshake, restarts a crashed helper within a bounded budget,
//! and falls back to the Tauri WebView overlay when the helper cannot stay
//! up. `is_native_hud_ready` stays false until the handshake succeeds, so
//! overlay suppression never races ahead of a live helper.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
use std::process::{Child, Command, Stdio};
#[cfg(target_os = "macos")]
use std::thread;
use tauri::{AppHandle, Manager};

/// How long Handy waits for `HandyUI` to create the `--ready-file`.
pub const READY_TIMEOUT: Duration = Duration::from_secs(5);
/// Crash-restart budget: at most this many restarts inside [`RETRY_WINDOW`].
pub const MAX_RESTARTS: u32 = 3;
/// Sliding window for the crash-restart budget.
pub const RETRY_WINDOW: Duration = Duration::from_secs(60);
/// Poll interval while waiting for the ready file.
const READY_POLL: Duration = Duration::from_millis(50);

static NATIVE_HUD_READY: AtomicBool = AtomicBool::new(false);
static NATIVE_HUD_FALLBACK: AtomicBool = AtomicBool::new(false);

/// True only after `HandyUI` completed the readiness handshake and is still
/// considered the live HUD renderer.
pub fn is_native_hud_ready(_app: &tauri::AppHandle) -> bool {
    NATIVE_HUD_READY.load(Ordering::SeqCst)
}

fn set_native_hud_ready(ready: bool) {
    NATIVE_HUD_READY.store(ready, Ordering::SeqCst);
}

/// True after the native helper exhausted restarts or could not start, so
/// window opens should recreate the legacy WebView.
pub fn is_native_hud_fallback() -> bool {
    NATIVE_HUD_FALLBACK.load(Ordering::SeqCst)
}

fn set_native_hud_fallback(fallback: bool) {
    NATIVE_HUD_FALLBACK.store(fallback, Ordering::SeqCst);
}

/// Whether setup should spawn `HandyUI`. The helper talks to Handy over the
/// private UI IPC listener, so the public Control API flag is irrelevant.
pub fn should_spawn_native_hud(hud_renderer: crate::settings::HudRenderer) -> bool {
    cfg!(target_os = "macos") && hud_renderer == crate::settings::HudRenderer::NativeHud
}

/// Native desktop owns windows and the overlay only when the helper should
/// spawn and `--legacy-webview` was not passed.
pub fn should_run_native_desktop(app: &AppHandle) -> bool {
    crate::settings::desktop_ui_mode(app) == crate::settings::DesktopUiMode::NativeDesktop
}

/// `--no-menubar` is passed unless HandyUI owns the native MenuBar popover
/// and the tray is enabled (`show_tray_icon` and no `--no-tray`).
pub fn should_pass_no_menubar(mode: crate::settings::DesktopUiMode, tray_enabled: bool) -> bool {
    mode != crate::settings::DesktopUiMode::NativeDesktop || !tray_enabled
}

/// Bounded crash-restart accounting. A restart is allowed when fewer than
/// [`MAX_RESTARTS`] crashes have landed inside [`RETRY_WINDOW`].
#[derive(Debug, Default)]
pub struct RetryBudget {
    crashes: Vec<Instant>,
}

impl RetryBudget {
    pub fn new() -> Self {
        Self {
            crashes: Vec::new(),
        }
    }

    /// Record a crash at `now`. Returns `true` when another restart is allowed.
    pub fn record_crash(&mut self, now: Instant) -> bool {
        self.crashes
            .retain(|at| now.saturating_duration_since(*at) <= RETRY_WINDOW);
        if self.crashes.len() as u32 >= MAX_RESTARTS {
            return false;
        }
        self.crashes.push(now);
        true
    }

    pub fn crash_count(&self) -> usize {
        self.crashes.len()
    }
}

/// Backoff before restart `attempt` (1-based): 250ms, 500ms, 1000ms, capped.
pub fn restart_backoff(attempt: u32) -> Duration {
    let shift = attempt.saturating_sub(1).min(3);
    Duration::from_millis(250u64.saturating_mul(1u64 << shift))
}

/// Resolve the `HandyUI` helper: bundled `Contents/Helpers/HandyUI`, then
/// the SwiftPM release/debug products next to this crate.
pub fn resolve_handy_ui_binary() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let bundled = dir.join("../Helpers/HandyUI");
            if bundled.is_file() {
                return Some(bundled.canonicalize().unwrap_or(bundled));
            }
        }
    }

    let build_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("macos-ui")
        .join(".build");
    for profile in ["release", "debug"] {
        let candidate = build_root.join(profile).join("HandyUI");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Wait until `path` exists or `timeout` elapses.
pub fn wait_for_ready_file(path: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if path.is_file() {
            return true;
        }
        if Instant::now() >= deadline {
            return path.is_file();
        }
        std::thread::sleep(READY_POLL);
    }
}

/// Process-wide supervisor stored in Tauri state.
pub struct HudSupervisor {
    inner: Mutex<HudSupervisorInner>,
}

struct HudSupervisorInner {
    shutdown: Arc<AtomicBool>,
    #[cfg(target_os = "macos")]
    child: Option<Child>,
    #[cfg(target_os = "macos")]
    worker: Option<thread::JoinHandle<()>>,
}

impl HudSupervisor {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(HudSupervisorInner {
                shutdown: Arc::new(AtomicBool::new(false)),
                #[cfg(target_os = "macos")]
                child: None,
                #[cfg(target_os = "macos")]
                worker: None,
            }),
        }
    }

    /// Stop the helper and the monitor thread. Safe to call more than once.
    pub fn shutdown(&self) {
        set_native_hud_ready(false);
        #[cfg(target_os = "macos")]
        let worker = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.shutdown.store(true, Ordering::SeqCst);
            if let Some(mut child) = inner.child.take() {
                terminate_child(&mut child);
            }
            inner.worker.take()
        };
        #[cfg(target_os = "macos")]
        if let Some(worker) = worker {
            let _ = worker.join();
        }
        #[cfg(not(target_os = "macos"))]
        {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.shutdown.store(true, Ordering::SeqCst);
        }
    }
}

impl Default for HudSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for HudSupervisor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Start the helper when settings ask for the native HUD and the Control API
/// is enabled. No-ops otherwise and leaves [`is_native_hud_ready`] false.
pub fn start_if_configured(app: &AppHandle) {
    let settings = crate::settings::get_settings(app);
    if !should_run_native_desktop(app) {
        set_native_hud_ready(false);
        set_native_hud_fallback(false);
        crate::control_api::release_native_menubar(app);
        log::debug!(
            "Native HUD supervisor idle (renderer={:?})",
            settings.hud_renderer
        );
        return;
    }

    #[cfg(target_os = "macos")]
    start_macos(app);

    #[cfg(not(target_os = "macos"))]
    {
        set_native_hud_ready(false);
    }
}

/// Apply the current `hud_renderer` setting at runtime.
///
/// Starts the helper when native HUD is selected; otherwise stops `HandyUI`,
/// clears [`is_native_hud_ready`], and restores the WebView overlay so a live
/// settings patch cannot leave the HUD stranded.
pub fn reconcile(app: &AppHandle) {
    if should_run_native_desktop(app) {
        start_if_configured(app);
        return;
    }

    shutdown(app);
    crate::control_api::release_native_menubar(app);
    restore_webview_overlay(app);
}

/// Restart `HandyUI` so spawn args pick up the current tray visibility.
///
/// `--no-menubar` is a launch flag, so toggling `show_tray_icon` (or starting
/// with `--no-tray`) requires a helper restart while native desktop owns the UI.
pub fn reconcile_menubar(app: &AppHandle) {
    if !should_run_native_desktop(app) {
        return;
    }
    shutdown(app);
    start_if_configured(app);
}

/// Stop the helper if the supervisor is in Tauri state.
pub fn shutdown(app: &AppHandle) {
    if let Some(supervisor) = app.try_state::<HudSupervisor>() {
        supervisor.shutdown();
    } else {
        set_native_hud_ready(false);
    }
    crate::control_api::release_native_menubar(app);
}

#[cfg(target_os = "macos")]
fn start_macos(app: &AppHandle) {
    let Some(supervisor) = app.try_state::<HudSupervisor>() else {
        log::error!("Native HUD supervisor state is missing");
        return;
    };

    {
        let mut inner = supervisor.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner
            .worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
        {
            log::debug!("Native HUD supervisor already running");
            return;
        }
        if let Some(worker) = inner.worker.take() {
            drop(inner);
            let _ = worker.join();
        }
    }

    set_native_hud_fallback(false);

    let Some(binary) = resolve_handy_ui_binary() else {
        log::error!("HandyUI helper binary not found; keeping the WebView overlay");
        set_native_hud_ready(false);
        set_native_hud_fallback(true);
        crate::control_api::release_native_menubar(app);
        restore_webview_overlay(app);
        return;
    };

    let shutdown = {
        let inner = supervisor.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.shutdown.store(false, Ordering::SeqCst);
        inner.shutdown.clone()
    };

    let app_handle = app.clone();
    let worker = thread::Builder::new()
        .name("handy-hud-supervisor".into())
        .spawn(move || supervisor_loop(app_handle, binary, shutdown))
        .ok();

    if let Some(worker) = worker {
        let mut inner = supervisor.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.worker = Some(worker);
    } else {
        log::error!("Failed to spawn native HUD supervisor thread");
        set_native_hud_ready(false);
        set_native_hud_fallback(true);
        crate::control_api::release_native_menubar(app);
        restore_webview_overlay(app);
    }
}

#[cfg(target_os = "macos")]
fn supervisor_loop(app: AppHandle, binary: PathBuf, shutdown: Arc<AtomicBool>) {
    let mut budget = RetryBudget::new();
    let mut attempt = 0u32;

    while !shutdown.load(Ordering::SeqCst) {
        match spawn_and_handshake(&app, &binary, &shutdown) {
            Ok(child) => {
                store_child(&app, child);
                set_native_hud_ready(true);
                set_native_hud_fallback(false);
                hide_webview_overlay(&app);
                log::info!("Native HUD helper is ready");
                attempt = 0;

                wait_for_child_exit(&app, &shutdown);
                set_native_hud_ready(false);
                crate::control_api::release_native_menubar(&app);

                if shutdown.load(Ordering::SeqCst) {
                    break;
                }

                log::warn!("Native HUD helper exited");
                if !budget.record_crash(Instant::now()) {
                    log::error!(
                        "Native HUD restart budget exhausted ({} crashes in {:?}); falling back to the WebView overlay",
                        budget.crash_count(),
                        RETRY_WINDOW
                    );
                    set_native_hud_fallback(true);
                    crate::control_api::release_native_menubar(&app);
                    restore_webview_overlay(&app);
                    break;
                }
                attempt = attempt.saturating_add(1);
                thread::sleep(restart_backoff(attempt));
            }
            Err(error) => {
                set_native_hud_ready(false);
                crate::control_api::release_native_menubar(&app);
                log::warn!("Native HUD helper failed to become ready: {error}");
                if shutdown.load(Ordering::SeqCst) {
                    break;
                }
                if !budget.record_crash(Instant::now()) {
                    log::error!(
                        "Native HUD restart budget exhausted; falling back to the WebView overlay"
                    );
                    set_native_hud_fallback(true);
                    crate::control_api::release_native_menubar(&app);
                    restore_webview_overlay(&app);
                    break;
                }
                attempt = attempt.saturating_add(1);
                thread::sleep(restart_backoff(attempt));
            }
        }
    }

    set_native_hud_ready(false);
    crate::control_api::release_native_menubar(&app);
}

#[cfg(target_os = "macos")]
fn wait_for_ui_discovery(app: &AppHandle, shutdown: &AtomicBool) -> Result<PathBuf, String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if shutdown.load(Ordering::SeqCst) {
            return Err("shutdown requested while waiting for UI IPC discovery".into());
        }
        if let Ok(path) = crate::control_api::ui_ipc_discovery_path(app) {
            if path.is_file() && ui_discovery_matches_pid(&path, std::process::id()) {
                return Ok(path);
            }
        }
        if Instant::now() >= deadline {
            return Err("UI IPC discovery file did not appear".into());
        }
        thread::sleep(READY_POLL);
    }
}

#[cfg(target_os = "macos")]
fn spawn_and_handshake(
    app: &AppHandle,
    binary: &Path,
    shutdown: &AtomicBool,
) -> Result<Child, String> {
    let ready_file = std::env::temp_dir().join(format!(
        "handy-hud-ready-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_file(&ready_file);
    let discovery = wait_for_ui_discovery(app, shutdown)?;

    let mut command = Command::new(binary);
    command
        .arg("--ready-file")
        .arg(&ready_file)
        .arg("--ui-discovery")
        .arg(&discovery)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if should_pass_no_menubar(
        crate::settings::desktop_ui_mode(app),
        crate::tray::tray_enabled_for(app),
    ) {
        command.arg("--no-menubar");
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("spawn {}: {e}", binary.display()))?;

    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        if shutdown.load(Ordering::SeqCst) {
            terminate_child(&mut child);
            let _ = std::fs::remove_file(&ready_file);
            return Err("shutdown requested during native HUD handshake".into());
        }

        match child.try_wait() {
            Ok(Some(status)) => {
                let _ = std::fs::remove_file(&ready_file);
                return Err(format!("HandyUI exited before becoming ready ({status})"));
            }
            Ok(None) => {}
            Err(error) => {
                terminate_child(&mut child);
                let _ = std::fs::remove_file(&ready_file);
                return Err(format!("failed to poll HandyUI: {error}"));
            }
        }

        if ready_file.is_file() {
            match child.try_wait() {
                Ok(None) => {
                    let _ = std::fs::remove_file(&ready_file);
                    return Ok(child);
                }
                Ok(Some(status)) => {
                    let _ = std::fs::remove_file(&ready_file);
                    return Err(format!(
                        "HandyUI wrote the ready file but already exited ({status})"
                    ));
                }
                Err(error) => {
                    terminate_child(&mut child);
                    let _ = std::fs::remove_file(&ready_file);
                    return Err(format!("failed to confirm HandyUI liveness: {error}"));
                }
            }
        }

        if Instant::now() >= deadline {
            terminate_child(&mut child);
            let _ = std::fs::remove_file(&ready_file);
            return Err(format!(
                "ready file {} did not appear within {:?}",
                ready_file.display(),
                READY_TIMEOUT
            ));
        }

        thread::sleep(READY_POLL);
    }
}

#[cfg(target_os = "macos")]
fn store_child(app: &AppHandle, child: Child) {
    if let Some(supervisor) = app.try_state::<HudSupervisor>() {
        let mut inner = supervisor.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut previous) = inner.child.take() {
            terminate_child(&mut previous);
        }
        inner.child = Some(child);
    }
}

#[cfg(target_os = "macos")]
fn wait_for_child_exit(app: &AppHandle, shutdown: &AtomicBool) {
    loop {
        if shutdown.load(Ordering::SeqCst) {
            if let Some(supervisor) = app.try_state::<HudSupervisor>() {
                let mut inner = supervisor.inner.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(mut child) = inner.child.take() {
                    terminate_child(&mut child);
                }
            }
            return;
        }

        let exited = if let Some(supervisor) = app.try_state::<HudSupervisor>() {
            let mut inner = supervisor.inner.lock().unwrap_or_else(|e| e.into_inner());
            match inner.child.as_mut() {
                Some(child) => match child.try_wait() {
                    Ok(Some(_)) => {
                        inner.child = None;
                        true
                    }
                    Ok(None) => false,
                    Err(_) => {
                        inner.child = None;
                        true
                    }
                },
                None => true,
            }
        } else {
            true
        };

        if exited {
            return;
        }
        thread::sleep(Duration::from_millis(200));
    }
}

#[cfg(target_os = "macos")]
fn terminate_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(target_os = "macos")]
fn hide_webview_overlay(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(window) = handle.get_webview_window("recording_overlay") {
            let _ = window.hide();
        }
    });
}

/// True when `ui_ipc.json` belongs to this Handy process.
pub fn ui_discovery_matches_pid(path: &Path, pid: u32) -> bool {
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    value.get("pid").and_then(serde_json::Value::as_u64) == Some(u64::from(pid))
}

/// Recreate the WebView overlay after native HUD is unavailable, then replay
/// any in-flight dictation or Voice Mode so the user is not left without a HUD.
fn restore_webview_overlay(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if handle.get_webview_window("recording_overlay").is_none() {
            crate::overlay::create_recording_overlay(&handle);
        }
        crate::overlay::replay_active_overlay(&handle);
        if let Some(request) = handle
            .try_state::<std::sync::Arc<crate::events::UiEventBus>>()
            .and_then(|bus| bus.snapshot().pending_window_request)
        {
            crate::show_main_window(&handle);
            if request.target == "voice-canvas" {
                crate::request_voice_canvas_navigation(&handle);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_budget_allows_three_restarts_then_exhausts() {
        let mut budget = RetryBudget::new();
        let start = Instant::now();
        assert!(budget.record_crash(start));
        assert!(budget.record_crash(start + Duration::from_secs(1)));
        assert!(budget.record_crash(start + Duration::from_secs(2)));
        assert_eq!(budget.crash_count(), 3);
        assert!(
            !budget.record_crash(start + Duration::from_secs(3)),
            "fourth crash inside 60s must exhaust the budget"
        );
    }

    #[test]
    fn retry_budget_resets_after_window() {
        let mut budget = RetryBudget::new();
        let start = Instant::now();
        assert!(budget.record_crash(start));
        assert!(budget.record_crash(start + Duration::from_secs(1)));
        assert!(budget.record_crash(start + Duration::from_secs(2)));
        assert!(
            budget.record_crash(start + RETRY_WINDOW + Duration::from_secs(1)),
            "crashes older than the window must drop out of the budget"
        );
    }

    #[test]
    fn readiness_flag_starts_false_and_flips() {
        set_native_hud_ready(false);
        assert!(!NATIVE_HUD_READY.load(Ordering::SeqCst));
        set_native_hud_ready(true);
        assert!(NATIVE_HUD_READY.load(Ordering::SeqCst));
        set_native_hud_ready(false);
        assert!(!NATIVE_HUD_READY.load(Ordering::SeqCst));
    }

    #[test]
    fn spawn_requires_native_renderer_only() {
        assert!(!should_spawn_native_hud(
            crate::settings::HudRenderer::Webview
        ));
        #[cfg(target_os = "macos")]
        assert!(should_spawn_native_hud(
            crate::settings::HudRenderer::NativeHud
        ));
        #[cfg(not(target_os = "macos"))]
        assert!(!should_spawn_native_hud(
            crate::settings::HudRenderer::NativeHud
        ));
    }

    #[test]
    fn no_menubar_only_outside_native_desktop() {
        assert!(!should_pass_no_menubar(
            crate::settings::DesktopUiMode::NativeDesktop,
            true
        ));
        assert!(should_pass_no_menubar(
            crate::settings::DesktopUiMode::NativeDesktop,
            false
        ));
        assert!(should_pass_no_menubar(
            crate::settings::DesktopUiMode::LegacyWebview,
            true
        ));
        assert!(should_pass_no_menubar(
            crate::settings::DesktopUiMode::LegacyWebview,
            false
        ));
    }

    #[test]
    fn wait_for_ready_file_times_out_when_missing() {
        let path =
            std::env::temp_dir().join(format!("handy-hud-ready-missing-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        assert!(!wait_for_ready_file(&path, Duration::from_millis(80)));
    }

    #[test]
    fn wait_for_ready_file_succeeds_when_present() {
        let path =
            std::env::temp_dir().join(format!("handy-hud-ready-present-{}", std::process::id()));
        std::fs::write(&path, b"ready\n").unwrap();
        assert!(wait_for_ready_file(&path, Duration::from_millis(80)));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn restart_backoff_grows_then_caps() {
        assert_eq!(restart_backoff(1), Duration::from_millis(250));
        assert_eq!(restart_backoff(2), Duration::from_millis(500));
        assert_eq!(restart_backoff(3), Duration::from_millis(1000));
        assert_eq!(restart_backoff(8), Duration::from_millis(2000));
    }

    #[test]
    fn discovery_pid_must_match_current_process() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui_ipc.json");
        std::fs::write(&path, br#"{"pid":1,"url":"http://127.0.0.1:1"}"#).unwrap();
        assert!(!ui_discovery_matches_pid(&path, std::process::id()));
        std::fs::write(
            &path,
            format!(
                r#"{{"pid":{},"url":"http://127.0.0.1:1"}}"#,
                std::process::id()
            ),
        )
        .unwrap();
        assert!(ui_discovery_matches_pid(&path, std::process::id()));
    }
}
