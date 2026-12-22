use crate::managers::audio::AudioRecordingManager;
use crate::managers::transcription::TranscriptionManager;
use crate::shortcut;
use crate::TranscriptionCoordinator;
use log::info;
use std::sync::Arc;
use tauri::{AppHandle, Manager};

// Re-export all utility modules for easy access
// pub use crate::audio_feedback::*;
pub use crate::clipboard::*;
pub use crate::overlay::*;
pub use crate::tray::*;

/// Preserve diagnostic text in development builds, but redact it in releases.
/// Do not use for secrets such as API keys, which must always be redacted.
pub fn redact_text(text: &str) -> &str {
    if cfg!(debug_assertions) {
        text
    } else {
        "[REDACTED]"
    }
}

/// Main window's opening and minimum page size, in logical pixels.
pub const MAIN_WINDOW_SIZE: (f64, f64) = (720.0, 600.0);

/// Title bar height in logical pixels (macOS draws it inside the inner size).
/// Call on the main thread.
#[cfg(target_os = "macos")]
pub fn measure_title_bar(window: &tauri::WebviewWindow) -> f64 {
    let Ok(ptr) = window.ns_window() else {
        return 0.0;
    };
    // SAFETY: `ns_window` is the live NSWindow behind `window`, and this runs
    // on the main thread.
    let ns_window = unsafe { &*(ptr as *const objc2_app_kit::NSWindow) };
    (ns_window.frame().size.height - ns_window.contentLayoutRect().size.height).max(0.0)
}

#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
const IMAGE_FILE_MACHINE_ARM64: u16 = 0xaa64;

#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
fn native_machine_is_arm64(native_machine: Option<u16>) -> bool {
    native_machine == Some(IMAGE_FILE_MACHINE_ARM64)
}

/// Whether this is the x64 Windows build running under emulation on Windows ARM64.
///
/// Only that exact process/host pairing disables the transcribe.cpp GPU path.
/// Detection is deliberately fail-open: a native x64 host, an older Windows
/// version without `IsWow64Process2`, or any API error leaves existing behavior
/// unchanged.
pub fn is_windows_x64_emulated_on_arm64() -> bool {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        use std::sync::OnceLock;

        static DETECTED: OnceLock<bool> = OnceLock::new();
        *DETECTED.get_or_init(|| native_machine_is_arm64(native_windows_machine()))
    }

    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    {
        false
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
fn native_windows_machine() -> Option<u16> {
    use windows::core::{s, w, BOOL};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::Win32::System::Threading::GetCurrentProcess;

    type IsWow64Process2 = unsafe extern "system" fn(HANDLE, *mut u16, *mut u16) -> BOOL;

    // Resolve IsWow64Process2 dynamically so merely starting Handy never raises
    // the minimum Windows version. Windows-on-ARM versions provide this API,
    // while a missing symbol or failed query safely preserves the x64 behavior.
    unsafe {
        let kernel32 = GetModuleHandleW(w!("kernel32.dll")).ok()?;
        let address = GetProcAddress(kernel32, s!("IsWow64Process2"))?;
        // SAFETY: GetProcAddress returned the documented IsWow64Process2 symbol;
        // function pointers have the same representation on supported Windows.
        let is_wow64_process2: IsWow64Process2 = std::mem::transmute(address);
        let mut process_machine = 0u16;
        let mut native_machine = 0u16;
        is_wow64_process2(
            GetCurrentProcess(),
            &mut process_machine,
            &mut native_machine,
        )
        .as_bool()
        .then_some(native_machine)
    }
}

/// What Windows said about the integrity level of the focused window's process.
#[cfg(any(test, target_os = "windows"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ForegroundIntegrity {
    Level(u32),
    /// Windows refused the query. It does that for a process that is elevated
    /// under another account, which Handy can't send input to either.
    Denied,
    /// No focused window, or the query failed for another reason.
    Unknown,
}

/// Fail-open: when either level is unknown, Handy pastes as usual.
#[cfg(any(test, target_os = "windows"))]
fn integrity_blocks_input(foreground: ForegroundIntegrity, ours: Option<u32>) -> bool {
    match foreground {
        ForegroundIntegrity::Level(theirs) => ours.is_some_and(|ours| theirs > ours),
        ForegroundIntegrity::Denied => true,
        ForegroundIntegrity::Unknown => false,
    }
}

/// Whether the focused window drops the keystrokes Handy sends it.
///
/// Windows blocks input sent to a process at a higher integrity level, such as
/// an app started with "Run as administrator", and `SendInput` isn't documented
/// to report it. Always `false` on other platforms. See issue #434.
pub fn foreground_window_is_elevated() -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::System::Threading::GetCurrentProcess;

        // SAFETY: the pseudo-handle from GetCurrentProcess is always valid and
        // needs no closing.
        let ours = unsafe { process_integrity_level(GetCurrentProcess()) }.ok();
        let foreground = foreground_integrity();
        log::debug!("Integrity levels: foreground {foreground:?}, Handy {ours:?}");
        integrity_blocks_input(foreground, ours)
    }

    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

#[cfg(target_os = "windows")]
fn foreground_integrity() -> ForegroundIntegrity {
    use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED};
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

    // SAFETY: every handle is checked before use, and the process handle is
    // closed before returning.
    let level = unsafe {
        let window = GetForegroundWindow();
        if window.is_invalid() {
            return ForegroundIntegrity::Unknown;
        }
        let mut process_id = 0u32;
        if GetWindowThreadProcessId(window, Some(&mut process_id)) == 0 {
            return ForegroundIntegrity::Unknown;
        }
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id).and_then(|process| {
            let level = process_integrity_level(process);
            let _ = CloseHandle(process);
            level
        })
    };

    match level {
        Ok(level) => ForegroundIntegrity::Level(level),
        Err(e) if e.code() == E_ACCESSDENIED => ForegroundIntegrity::Denied,
        Err(e) => {
            log::debug!("Couldn't read the focused window's integrity level: {e}");
            ForegroundIntegrity::Unknown
        }
    }
}

/// The integrity level of `process`, e.g. `0x2000` for a normal app and
/// `0x3000` for one run as administrator.
///
/// # Safety
/// `process` must be a valid handle with `PROCESS_QUERY_LIMITED_INFORMATION`.
#[cfg(target_os = "windows")]
unsafe fn process_integrity_level(
    process: windows::Win32::Foundation::HANDLE,
) -> windows::core::Result<u32> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel,
        TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::OpenProcessToken;

    let mut token = HANDLE::default();
    OpenProcessToken(process, TOKEN_QUERY, &mut token)?;

    // A TOKEN_MANDATORY_LABEL followed by the SID it points to; a SID is at
    // most 68 bytes. u64 elements keep the buffer aligned for the struct.
    let mut buffer = [0u64; 16];
    let mut written = 0u32;
    let queried = GetTokenInformation(
        token,
        TokenIntegrityLevel,
        Some(buffer.as_mut_ptr().cast()),
        std::mem::size_of_val(&buffer) as u32,
        &mut written,
    );
    let _ = CloseHandle(token);
    queried?;

    // The level is the SID's last sub-authority.
    let sid = (*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
    let count = u32::from(*GetSidSubAuthorityCount(sid));
    Ok(*GetSidSubAuthority(sid, count.saturating_sub(1)))
}

/// Centralized cancellation function that can be called from anywhere in the app.
/// Handles cancelling both recording and transcription operations and updates UI state.
pub fn cancel_current_operation(app: &AppHandle) {
    info!("Initiating operation cancellation...");

    // Unregister the cancel shortcut asynchronously
    shortcut::unregister_cancel_shortcut(app);

    // Cancel any ongoing recording
    let audio_manager = app.state::<Arc<AudioRecordingManager>>();
    let recording_was_active = audio_manager.is_recording();
    audio_manager.cancel_recording();

    // Abandon any live streaming transcription, and stop a transcription
    // already in progress
    let tm = app.state::<Arc<TranscriptionManager>>();
    tm.cancel_stream();
    tm.cancel_transcription();

    // Update tray icon and hide overlay
    set_tray_state(app, crate::tray::TrayIconState::Idle);
    hide_recording_overlay(app);

    // Unload model if immediate unload is enabled. Done before notifying the
    // coordinator, so a recording started next always loads afresh; it
    // doesn't wait for the cancelled work, so it never blocks this thread.
    tm.maybe_unload_immediately("cancellation");

    // Notify coordinator so it can keep lifecycle state coherent.
    if let Some(coordinator) = app.try_state::<TranscriptionCoordinator>() {
        coordinator.notify_cancel(recording_was_active);
    }

    info!("Operation cancellation completed - returned to idle state");
}

/// Check if using the Wayland display server protocol
#[cfg(target_os = "linux")]
pub fn is_wayland() -> bool {
    std::env::var("WAYLAND_DISPLAY").is_ok()
        || std::env::var("XDG_SESSION_TYPE")
            .map(|v| v.to_lowercase() == "wayland")
            .unwrap_or(false)
}

/// Check if running on KDE Plasma desktop environment
#[cfg(target_os = "linux")]
pub fn is_kde_plasma() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP")
        .map(|v| v.to_uppercase().contains("KDE"))
        .unwrap_or(false)
        || std::env::var("KDE_SESSION_VERSION").is_ok()
}

/// Check if running on KDE Plasma with Wayland
#[cfg(target_os = "linux")]
pub fn is_kde_wayland() -> bool {
    is_wayland() && is_kde_plasma()
}

/// Check if running on GNOME desktop environment
#[cfg(target_os = "linux")]
pub fn is_gnome() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP")
        .map(|v| v.to_uppercase().contains("GNOME"))
        .unwrap_or(false)
}

/// Check if running on GNOME with Wayland
#[cfg(target_os = "linux")]
pub fn is_gnome_wayland() -> bool {
    is_wayland() && is_gnome()
}

/// Returns true when the environment variable is set to a truthy value
/// (e.g. "1", "true", "yes", "on").
/// "0", "false", "no", "off" and empty string are treated as falsy (case-insensitive).
/// Returns false when the variable is not set.
pub fn env_flag_enabled(name: &str) -> bool {
    match std::env::var(name) {
        Ok(v) => !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "false" | "no" | "off"
        ),
        Err(_) => false,
    }
}

#[cfg(target_os = "linux")]
static GAMESCOPE_WSI_DISABLED_BY_HANDY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Only set `DISABLE_GAMESCOPE_WSI` when the user hasn't set it (even to empty).
#[cfg(target_os = "linux")]
fn should_disable_gamescope_wsi(existing: Option<&std::ffi::OsStr>) -> bool {
    existing.is_none()
}

/// Disable the Gamescope WSI layer, which aborts during Vulkan device creation
/// on SteamOS (#2264). Handy only uses Vulkan for compute, so it isn't needed.
#[cfg(target_os = "linux")]
pub fn disable_gamescope_wsi_layer() {
    let existing = std::env::var_os("DISABLE_GAMESCOPE_WSI");
    if should_disable_gamescope_wsi(existing.as_deref()) {
        std::env::set_var("DISABLE_GAMESCOPE_WSI", "1");
        GAMESCOPE_WSI_DISABLED_BY_HANDY.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// True when [`disable_gamescope_wsi_layer`] set the variable itself.
#[cfg(target_os = "linux")]
pub fn gamescope_wsi_disabled_by_handy() -> bool {
    GAMESCOPE_WSI_DISABLED_BY_HANDY.load(std::sync::atomic::Ordering::Relaxed)
}

/// The `GDK_BACKEND` value requested through `HANDY_GDK_BACKEND`, if any.
/// Empty or whitespace-only values count as unset.
#[cfg(target_os = "linux")]
fn requested_gdk_backend(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|v| !v.is_empty())
}

/// Copy `HANDY_GDK_BACKEND` into `GDK_BACKEND` when it is set.
///
/// The AppImage's `apprun-hooks/linuxdeploy-plugin-gtk.sh` unconditionally
/// runs `export GDK_BACKEND=x11` (a workaround for tauri-apps/tauri#8541) after
/// the user's environment, so `GDK_BACKEND=wayland ./Handy.AppImage` never
/// reaches Handy. The hook cannot overwrite a variable it does not know about,
/// so `HANDY_GDK_BACKEND=wayland ./Handy.AppImage` is the opt-in to native
/// Wayland (cjpais/Handy#1729, #2034). Must run before GTK initializes.
#[cfg(target_os = "linux")]
pub fn apply_handy_gdk_backend() {
    let requested = std::env::var("HANDY_GDK_BACKEND").ok();
    if let Some(backend) = requested_gdk_backend(requested.as_deref()) {
        std::env::set_var("GDK_BACKEND", backend);
    }
}

/// One-shot CLI action flags that must not be replayed when Handy relaunches
/// itself (e.g. after an in-app update), so a session cold-started with
/// `--toggle-transcription` does not immediately begin recording on restart.
#[cfg(target_os = "linux")]
const ONE_SHOT_CLI_FLAGS: &[&str] = &[
    "--toggle-transcription",
    "--toggle-post-process",
    "--cancel",
];

/// Filter startup arguments for relaunch: drop `argv[0]` and one-shot action
/// flags while keeping persistent runtime flags (`--start-hidden`, `--no-tray`,
/// `--debug`, etc.).
#[cfg(target_os = "linux")]
fn relaunch_args(args_os: &[std::ffi::OsString]) -> Vec<std::ffi::OsString> {
    args_os
        .get(1..)
        .unwrap_or(&[])
        .iter()
        .filter(|arg| {
            !arg.to_str()
                .is_some_and(|s| ONE_SHOT_CLI_FLAGS.contains(&s))
        })
        .cloned()
        .collect()
}

/// Environment variables injected by the AppImage runtime itself that must not
/// leak into a freshly relaunched AppImage.
#[cfg(target_os = "linux")]
const APPIMAGE_RUNTIME_VARS: &[&str] = &["APPIMAGE", "APPDIR", "ARGV0", "OWD"];

/// Strip the running AppImage's mount-specific environment variables so a
/// relaunched AppImage starts cleanly without referencing the old FUSE mount.
#[cfg(target_os = "linux")]
fn clean_appimage_env(
    vars: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    appdir: Option<&std::path::Path>,
) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    let appdir = appdir.filter(|dir| !dir.as_os_str().is_empty());
    let strip_gamescope_wsi = gamescope_wsi_disabled_by_handy();
    let mut cleaned = Vec::with_capacity(vars.len());

    for (key, value) in vars {
        if key.to_str().is_some_and(|k| {
            APPIMAGE_RUNTIME_VARS.contains(&k)
                || (strip_gamescope_wsi && k == "DISABLE_GAMESCOPE_WSI")
        }) {
            continue;
        }

        if let Some(dir) = appdir {
            let parts: Vec<std::path::PathBuf> = std::env::split_paths(&value).collect();
            if parts.iter().any(|p| p.starts_with(dir)) {
                // Also drop empty segments (e.g. trailing `:` from
                // `LD_LIBRARY_PATH="$APPDIR/usr/lib:$LD_LIBRARY_PATH"` when
                // originally unset, which would otherwise resolve as `.`).
                let kept: Vec<_> = parts
                    .into_iter()
                    .filter(|p| !p.starts_with(dir) && !p.as_os_str().is_empty())
                    .collect();
                if kept.is_empty() {
                    continue;
                }
                if let Ok(joined) = std::env::join_paths(kept) {
                    cleaned.push((key, joined));
                    continue;
                }
            }
        }

        cleaned.push((key, value));
    }

    cleaned
}

/// Pick a working directory outside the old AppImage FUSE mount so the
/// relaunched process does not keep the old mount busy.
#[cfg(target_os = "linux")]
fn resolve_appimage_cwd(
    owd: Option<&std::ffi::OsStr>,
    appdir: Option<&std::path::Path>,
    current_dir: Option<&std::path::Path>,
    home: Option<&std::ffi::OsStr>,
) -> Option<std::path::PathBuf> {
    let appdir = appdir.filter(|d| !d.as_os_str().is_empty());

    if let Some(owd) = owd.filter(|v| !v.is_empty()) {
        let path = std::path::Path::new(owd);
        if path.is_dir() && !appdir.is_some_and(|dir| path.starts_with(dir)) {
            return Some(path.to_path_buf());
        }
    }

    if let Some(dir) = appdir {
        if current_dir.is_some_and(|cwd| cwd.starts_with(dir)) {
            if let Some(home) = home.filter(|v| !v.is_empty()) {
                let path = std::path::Path::new(home);
                if path.is_dir() {
                    return Some(path.to_path_buf());
                }
            }
            return Some(std::path::PathBuf::from("/"));
        }
    }

    None
}

#[cfg(target_os = "linux")]
fn rlimit_nofile_ceiling() -> libc::c_int {
    let mut rlim = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    let soft = unsafe {
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut rlim) == 0 {
            rlim.rlim_cur
        } else {
            4096
        }
    };
    // AppImage type2-runtime dups the mount directory fd to 1023, so always
    // cover at least [3, 1024) while capping huge soft limits (e.g. systemd's
    // 1073741816) for the fallback loop.
    soft.clamp(1024, 65_536) as libc::c_int
}

/// Mark all file descriptors `>= min_fd` as `FD_CLOEXEC` so they are closed
/// atomically on `execve`.
///
/// AppImage's `type2-runtime` leaves its FUSE `keepalive_pipe[0]` and mount
/// directory fd (`1023`) open without `FD_CLOEXEC`. Setting `FD_CLOEXEC`
/// rather than closing eagerly preserves Rust's internal `CLOEXEC` exec-error
/// pipe while ensuring the spawned AppImage does not keep the old FUSE wrapper
/// process alive (#2560).
///
/// # Safety
/// Must be async-signal-safe (called in `CommandExt::pre_exec` after `fork`).
#[cfg(target_os = "linux")]
unsafe fn set_cloexec_from(min_fd: u32, max_fd: libc::c_int) {
    // From Linux UAPI <linux/close_range.h>; available since Linux 5.11.
    const CLOSE_RANGE_CLOEXEC: u32 = 1 << 2;

    if libc::syscall(
        libc::SYS_close_range,
        min_fd as libc::c_uint,
        libc::c_uint::MAX,
        CLOSE_RANGE_CLOEXEC as libc::c_uint,
    ) == 0
    {
        return;
    }

    for fd in (min_fd as libc::c_int)..max_fd {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        if flags >= 0 && (flags & libc::FD_CLOEXEC) == 0 {
            libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
        }
    }
}

#[cfg(target_os = "linux")]
fn is_executable_file(path: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStrExt;

    if !path.is_file() {
        return false;
    }
    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe { libc::access(c_path.as_ptr(), libc::X_OK) == 0 }
}

#[cfg(target_os = "linux")]
fn build_appimage_relaunch_command(
    appimage_path: &std::path::Path,
    appdir: Option<&std::path::Path>,
    args: &[std::ffi::OsString],
) -> std::process::Command {
    use std::os::unix::process::CommandExt;

    let owd = std::env::var_os("OWD");
    let home = std::env::var_os("HOME");
    let current_dir = std::env::current_dir().ok();
    let cleaned_env = clean_appimage_env(std::env::vars_os().collect(), appdir);
    let target_cwd = resolve_appimage_cwd(
        owd.as_deref(),
        appdir,
        current_dir.as_deref(),
        home.as_deref(),
    );
    let max_fd = rlimit_nofile_ceiling();

    let mut cmd = std::process::Command::new(appimage_path);
    cmd.args(args).env_clear().envs(cleaned_env);
    if let Some(cwd) = target_cwd {
        cmd.current_dir(cwd);
    }

    // SAFETY: `setsid`, `syscall(SYS_close_range, ...)`, and `fcntl` are all
    // async-signal-safe and perform no allocations.
    unsafe {
        cmd.pre_exec(move || {
            let _ = libc::setsid();
            set_cloexec_from(3, max_fd);
            Ok(())
        });
    }

    cmd
}

/// Relaunch Handy cleanly.
///
/// On Linux AppImages, Tauri's default `restart()` spawns the new AppImage with
/// inherited file descriptors and environment, which leaks `type2-runtime`'s
/// non-`CLOEXEC` `keepalive_pipe` and mount fd (`1023`) into the new instance
/// and keeps the old FUSE wrapper process alive indefinitely (#2560). Strip
/// the old AppImage environment and mark inherited fds `FD_CLOEXEC` before
/// spawning the new AppImage, then exit.
pub fn relaunch_app(app: &AppHandle) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        let env = app.env();
        if let Some(appimage_path) = &env.appimage {
            let path = std::path::Path::new(appimage_path);
            if !is_executable_file(path) {
                return Err(format!(
                    "AppImage is missing or not executable at {}",
                    path.display()
                ));
            }
            let appdir = env.appdir.as_deref().map(std::path::Path::new);
            let args = relaunch_args(&env.args_os);
            let mut cmd = build_appimage_relaunch_command(path, appdir, &args);
            // Release the single-instance D-Bus name before spawning so the new
            // AppImage never races against this exiting instance.
            tauri_plugin_single_instance::destroy(app);
            cmd.spawn()
                .map_err(|e| format!("Failed to relaunch AppImage: {e}"))?;
            app.cleanup_before_exit();
            std::process::exit(0);
        }
    }

    app.request_restart();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_higher_integrity_level_blocks_input() {
        const MEDIUM: u32 = 0x2000;
        const HIGH: u32 = 0x3000;
        use ForegroundIntegrity::*;

        assert!(integrity_blocks_input(Level(HIGH), Some(MEDIUM)));
        assert!(!integrity_blocks_input(Level(MEDIUM), Some(MEDIUM)));
        // Handy itself running as administrator can paste anywhere.
        assert!(!integrity_blocks_input(Level(HIGH), Some(HIGH)));
        assert!(!integrity_blocks_input(Level(MEDIUM), Some(HIGH)));
        assert!(integrity_blocks_input(Denied, Some(MEDIUM)));
        assert!(!integrity_blocks_input(Unknown, Some(MEDIUM)));
        assert!(!integrity_blocks_input(Level(HIGH), None));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn gamescope_wsi_is_disabled_only_when_the_user_set_nothing() {
        use std::ffi::OsStr;
        assert!(should_disable_gamescope_wsi(None));
        assert!(!should_disable_gamescope_wsi(Some(OsStr::new("1"))));
        assert!(!should_disable_gamescope_wsi(Some(OsStr::new("0"))));
        assert!(!should_disable_gamescope_wsi(Some(OsStr::new(""))));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn requested_gdk_backend_ignores_unset_and_blank() {
        assert_eq!(requested_gdk_backend(None), None);
        assert_eq!(requested_gdk_backend(Some("")), None);
        assert_eq!(requested_gdk_backend(Some("  ")), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn requested_gdk_backend_keeps_the_value() {
        assert_eq!(requested_gdk_backend(Some("wayland")), Some("wayland"));
        assert_eq!(requested_gdk_backend(Some(" x11 ")), Some("x11"));
        assert_eq!(
            requested_gdk_backend(Some("wayland,x11")),
            Some("wayland,x11")
        );
    }

    #[test]
    fn arm64_native_machine_is_the_only_match() {
        assert!(native_machine_is_arm64(Some(IMAGE_FILE_MACHINE_ARM64)));
        assert!(!native_machine_is_arm64(Some(0x8664))); // AMD64
        assert!(!native_machine_is_arm64(Some(0x014c))); // I386
        assert!(!native_machine_is_arm64(None)); // API unavailable or failed
    }

    #[test]
    fn env_flag_enabled_true_for_truthy_values() {
        for value in ["1", "true", "TRUE", "yes", "on", " 1 "] {
            std::env::set_var("HANDY_TEST_FLAG_TRUTHY", value);
            assert!(env_flag_enabled("HANDY_TEST_FLAG_TRUTHY"), "{value:?}");
        }
        std::env::remove_var("HANDY_TEST_FLAG_TRUTHY");
    }

    #[test]
    fn env_flag_enabled_false_for_falsy_or_unset() {
        assert!(!env_flag_enabled("HANDY_TEST_FLAG_UNSET"));

        for value in ["0", "false", "FALSE", "no", "off", ""] {
            std::env::set_var("HANDY_TEST_FLAG_FALSY", value);
            assert!(!env_flag_enabled("HANDY_TEST_FLAG_FALSY"), "{value:?}");
        }
        std::env::remove_var("HANDY_TEST_FLAG_FALSY");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clean_appimage_env_strips_runtime_vars_and_old_mount_paths() {
        use std::collections::HashMap;
        use std::ffi::OsString;
        use std::path::Path;

        let vars: Vec<(OsString, OsString)> = vec![
            ("APPIMAGE", "/home/user/Handy.AppImage"),
            ("APPDIR", "/tmp/.mount_Handy1"),
            ("ARGV0", "/home/user/Handy.AppImage"),
            ("OWD", "/home/user"),
            (
                "LD_LIBRARY_PATH",
                "/tmp/.mount_Handy1/usr/lib:/tmp/.mount_Handy1/usr/lib/x86_64:/usr/local/lib:",
            ),
            ("XDG_DATA_DIRS", "/tmp/.mount_Handy1/usr/share:"),
            ("PATH", "/tmp/.mount_Handy1/usr/bin:/usr/bin:/bin"),
            (
                "GDK_PIXBUF_MODULE_FILE",
                "/tmp/.mount_Handy1/usr/lib/gdk-pixbuf/loaders.cache",
            ),
            ("GTK_EXE_PREFIX", "/tmp/.mount_Handy1/usr"),
            // Sibling mount prefix must not be falsely matched.
            ("OTHER_PATH", "/tmp/.mount_Handy10/usr/lib:/usr/lib"),
            // Non-path colon values must remain untouched.
            ("DISPLAY", ":0"),
            ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus"),
            ("HANDY_GDK_BACKEND", "wayland"),
        ]
        .into_iter()
        .map(|(k, v)| (OsString::from(k), OsString::from(v)))
        .collect();

        let cleaned: HashMap<OsString, OsString> =
            clean_appimage_env(vars, Some(Path::new("/tmp/.mount_Handy1")))
                .into_iter()
                .collect();

        for removed in [
            "APPIMAGE",
            "APPDIR",
            "ARGV0",
            "OWD",
            "XDG_DATA_DIRS",
            "GDK_PIXBUF_MODULE_FILE",
            "GTK_EXE_PREFIX",
        ] {
            assert!(
                !cleaned.contains_key(&OsString::from(removed)),
                "{removed} should be removed"
            );
        }

        assert_eq!(
            cleaned.get(&OsString::from("LD_LIBRARY_PATH")),
            Some(&OsString::from("/usr/local/lib"))
        );
        assert_eq!(
            cleaned.get(&OsString::from("PATH")),
            Some(&OsString::from("/usr/bin:/bin"))
        );
        assert_eq!(
            cleaned.get(&OsString::from("OTHER_PATH")),
            Some(&OsString::from("/tmp/.mount_Handy10/usr/lib:/usr/lib"))
        );
        assert_eq!(
            cleaned.get(&OsString::from("DISPLAY")),
            Some(&OsString::from(":0"))
        );
        assert_eq!(
            cleaned.get(&OsString::from("DBUS_SESSION_BUS_ADDRESS")),
            Some(&OsString::from("unix:path=/run/user/1000/bus"))
        );
        assert_eq!(
            cleaned.get(&OsString::from("HANDY_GDK_BACKEND")),
            Some(&OsString::from("wayland"))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clean_appimage_env_without_appdir_still_removes_runtime_vars() {
        use std::ffi::OsString;

        let vars = vec![
            (
                OsString::from("APPIMAGE"),
                OsString::from("/opt/Handy.AppImage"),
            ),
            (OsString::from("ARGV0"), OsString::from("Handy.AppImage")),
            (OsString::from("OWD"), OsString::from("/tmp")),
            (OsString::from("HOME"), OsString::from("/home/user")),
        ];

        let cleaned = clean_appimage_env(vars, None);
        assert_eq!(
            cleaned,
            vec![(OsString::from("HOME"), OsString::from("/home/user"))]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn resolve_appimage_cwd_prefers_owd_and_escapes_appdir() {
        use std::ffi::OsStr;
        use std::path::{Path, PathBuf};

        let tmp = std::env::temp_dir();
        assert_eq!(
            resolve_appimage_cwd(Some(tmp.as_os_str()), None, None, None),
            Some(tmp.clone())
        );

        let appdir = Path::new("/tmp/.mount_HandyTest");
        let inside = Path::new("/tmp/.mount_HandyTest/usr/bin");
        assert_eq!(
            resolve_appimage_cwd(
                Some(OsStr::new("/nonexistent-owd-path-12345")),
                Some(appdir),
                Some(inside),
                Some(tmp.as_os_str()),
            ),
            Some(tmp.clone())
        );
        assert_eq!(
            resolve_appimage_cwd(
                None,
                Some(appdir),
                Some(inside),
                Some(OsStr::new("/nonexistent-home-path-12345")),
            ),
            Some(PathBuf::from("/"))
        );
        assert_eq!(
            resolve_appimage_cwd(None, Some(appdir), Some(Path::new("/usr")), None),
            None
        );
        // OWD pointing inside APPDIR must not be chosen.
        assert_eq!(
            resolve_appimage_cwd(
                Some(tmp.as_os_str()),
                Some(tmp.as_path()),
                Some(tmp.as_path()),
                Some(OsStr::new("/nonexistent-home-path-12345")),
            ),
            Some(PathBuf::from("/"))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn appimage_relaunch_closes_inherited_non_cloexec_fds() {
        use std::path::Path;

        // Simulate AppImage type2-runtime's keepalive_pipe: created with plain
        // pipe() (no O_CLOEXEC), so a naive Command::spawn() leaks it into the
        // child and keeps the old FUSE wrapper alive.
        let mut fds = [0 as libc::c_int; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let (read_fd, write_fd) = (fds[0], fds[1]);

        let mut cmd = build_appimage_relaunch_command(
            Path::new("/bin/sh"),
            None,
            &[
                std::ffi::OsString::from("-c"),
                std::ffi::OsString::from("sleep 0.3"),
            ],
        );
        let mut child = cmd.spawn().expect("spawn sleep child");

        // Close our copy of the write end. If the child inherited write_fd,
        // read() will block for 0.3s; with FD_CLOEXEC set before exec, read()
        // returns 0 (EOF) immediately while the child is still alive.
        unsafe { libc::close(write_fd) };

        let started = std::time::Instant::now();
        let mut buf = [0u8; 1];
        let n = unsafe { libc::read(read_fd, buf.as_mut_ptr().cast(), 1) };
        let elapsed = started.elapsed();
        unsafe { libc::close(read_fd) };

        assert_eq!(n, 0, "expected immediate EOF on keepalive pipe");
        assert!(
            elapsed < std::time::Duration::from_millis(200),
            "pipe stayed open for {elapsed:?}; child leaked non-CLOEXEC fd"
        );

        let _ = child.wait();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn appimage_relaunch_missing_binary_reports_not_found() {
        // Proves CLOSE_RANGE_CLOEXEC preserves Rust's internal exec-error pipe.
        let mut cmd = build_appimage_relaunch_command(
            std::path::Path::new("/nonexistent/handy/appimage-12345"),
            None,
            &[],
        );
        let err = cmd.spawn().expect_err("spawn of missing binary must fail");
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn relaunch_args_drops_one_shot_action_flags_and_keeps_runtime_flags() {
        use std::ffi::OsString;

        let argv: Vec<OsString> = [
            "Handy.AppImage",
            "--start-hidden",
            "--toggle-transcription",
            "--no-tray",
            "--toggle-post-process",
            "--cancel",
            "--debug",
        ]
        .into_iter()
        .map(OsString::from)
        .collect();

        assert_eq!(
            relaunch_args(&argv),
            vec![
                OsString::from("--start-hidden"),
                OsString::from("--no-tray"),
                OsString::from("--debug"),
            ]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn is_executable_file_checks_file_type_and_execute_bit() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("handy-exec-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("Handy.AppImage");
        std::fs::write(&file, b"#!/bin/sh\n").unwrap();

        assert!(!is_executable_file(&dir));
        assert!(!is_executable_file(&dir.join("missing")));

        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!is_executable_file(&file));

        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(is_executable_file(&file));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
