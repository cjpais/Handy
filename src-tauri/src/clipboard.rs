use crate::app_context::{active_edit_context, ActiveAppContext};
use crate::input::{self, EnigoState};
#[cfg(target_os = "linux")]
use crate::settings::TypingTool;
use crate::settings::{AppSettings, AutoSubmitKey, ClipboardHandling, PasteMethod};
use enigo::{Direction, Enigo, Key, Keyboard};
use log::info;
use std::process::Command;
#[cfg(target_os = "linux")]
use std::sync::OnceLock;
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use tauri_plugin_clipboard_manager::ClipboardExt;

#[cfg(target_os = "linux")]
use crate::utils::{is_gnome_wayland, is_kde_wayland, is_wayland};

/// Serializes pastes: overlapping ones would restore each other's transcript as
/// the user's clipboard. Selection capture shares this lock. Both run on worker threads.
static PASTE_LOCK: Mutex<()> = Mutex::new(());

pub(crate) fn with_paste_lock<T>(operation: impl FnOnce() -> T) -> T {
    let _paste = PASTE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    operation()
}

const INACTIVE_PASTE: &str = "Dictation is no longer active";
const UNVERIFIED_TARGET: &str = "Could not verify the original paste target";

#[derive(Clone)]
pub(crate) struct PasteGuard {
    pub target: Option<ActiveAppContext>,
    pub is_active: Arc<dyn Fn() -> bool + Send + Sync>,
    pub released: Option<Instant>,
}

impl PasteGuard {
    fn check(&self) -> Result<(), String> {
        let target_matches = self
            .target
            .as_ref()
            .is_none_or(|target| target.verifies_edit_target(&active_edit_context()));
        check_dispatch((self.is_active)(), target_matches)
    }

    fn record_dispatch(&self, dispatched: Instant) {
        if let Some(released) = self.released {
            crate::dictation_perf::record(
                "release_to_dispatch",
                dispatched.saturating_duration_since(released),
            );
        }
    }
}

fn check_dispatch(active: bool, target_matches: bool) -> Result<(), String> {
    if !active {
        Err(INACTIVE_PASTE.into())
    } else if !target_matches {
        Err(UNVERIFIED_TARGET.into())
    } else {
        Ok(())
    }
}

/// Runs `f` with the shared Enigo on the main thread (macOS TIS APIs require it)
/// and waits for the result. Runs inline if already on the main thread, so no deadlock.
fn with_enigo<T: Send + 'static>(
    app_handle: &AppHandle,
    f: impl FnOnce(&mut Enigo) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = mpsc::sync_channel(1);
    let app = app_handle.clone();
    app_handle
        .run_on_main_thread(move || {
            let result = (|| {
                let enigo_state = app
                    .try_state::<EnigoState>()
                    .ok_or("Enigo state not initialized")?;
                let mut enigo = enigo_state
                    .0
                    .lock()
                    .map_err(|e| format!("Failed to lock Enigo: {}", e))?;
                f(&mut enigo)
            })();
            let _ = tx.send(result);
        })
        .map_err(|e| format!("Failed to run input on the main thread: {}", e))?;
    // A dropped closure (event loop shutting down) closes the channel.
    rx.recv()
        .map_err(|_| "Main thread dropped the input request".to_string())?
}

/// Copies the focused selection and restores the previous clipboard. Call on a worker thread.
pub fn capture_selected_text(app_handle: &AppHandle) -> Result<Option<String>, String> {
    let _clipboard = PASTE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let selection = copy_and_restore_selection(app_handle)?;
    Ok(selection.filter(|text| !text.trim().is_empty()))
}

#[cfg(target_os = "macos")]
fn copy_and_restore_selection(app: &AppHandle) -> Result<Option<String>, String> {
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{
        NSPasteboard, NSPasteboardItem, NSPasteboardTypeString, NSPasteboardWriting,
    };
    use objc2_foundation::NSArray;

    let clipboard = NSPasteboard::generalPasteboard();
    let initial_count = clipboard.changeCount();
    // Snapshot the contents before sending Copy. Original pasteboard items can
    // become invalid when their owner changes.
    let mut snapshot = Vec::new();
    if let Some(items) = clipboard.pasteboardItems() {
        for item in items.iter() {
            let saved = NSPasteboardItem::new();
            for kind in item.types().iter() {
                let data = item
                    .dataForType(&kind)
                    .ok_or("Could not read clipboard item")?;
                if !saved.setData_forType(&data, &kind) {
                    return Err("Could not snapshot clipboard item".into());
                }
            }
            snapshot.push(ProtocolObject::<dyn NSPasteboardWriting>::from_retained(
                saved,
            ));
        }
    }
    if clipboard.changeCount() != initial_count {
        return Err("Clipboard changed during selection capture".into());
    }

    let copy = with_enigo(app, input::send_copy);
    std::thread::sleep(Duration::from_millis(80));
    let copied_count = clipboard.changeCount();
    if copied_count == initial_count {
        return copy.map(|()| None);
    }
    // SAFETY: AppKit exports this process-lifetime pasteboard type constant.
    let selection = clipboard.stringForType(unsafe { NSPasteboardTypeString });
    if clipboard.changeCount() != copied_count {
        return Err("Clipboard changed while reading the copied selection".into());
    }
    clipboard.clearContents();
    if !snapshot.is_empty() && !clipboard.writeObjects(&NSArray::from_retained_slice(&snapshot)) {
        return Err("Could not restore the previous clipboard".into());
    }
    copy.map(|()| selection.map(|text| text.to_string()))
}

#[cfg(not(target_os = "macos"))]
fn copy_and_restore_selection(app: &AppHandle) -> Result<Option<String>, String> {
    let clipboard = app.clipboard();
    let saved_text = clipboard.read_text().ok();
    let saved_image = clipboard.read_image().ok();
    let mut marker = [0_u8; 16];
    getrandom::fill(&mut marker).map_err(|error| error.to_string())?;
    let sentinel = format!("Handy selection marker {marker:?}");
    write_text_to_clipboard(app, &sentinel)?;
    let copy = with_enigo(app, input::send_copy);
    std::thread::sleep(Duration::from_millis(80));
    let selection = clipboard.read_text().ok().filter(|text| text != &sentinel);

    if let Some(text) = saved_text {
        write_text_to_clipboard(app, &text)?;
    } else if let Some(image) = saved_image {
        clipboard
            .write_image(&image)
            .map_err(|error| error.to_string())?;
    } else {
        clipboard.clear().map_err(|error| error.to_string())?;
    }
    copy.map(|()| selection)
}

fn write_text_to_clipboard(app_handle: &AppHandle, text: &str) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if is_wayland() && is_wl_copy_available() {
        info!("Using wl-copy for clipboard write on Wayland");
        return write_clipboard_via_wl_copy(text);
    }

    app_handle
        .clipboard()
        .write_text(text)
        .map_err(|e| format!("Failed to write to clipboard: {}", e))
}

fn finish_clipboard_paste(
    paste_result: Result<(), String>,
    paste_delay_after_ms: u64,
    handling: ClipboardHandling,
    restore_clipboard: impl FnOnce(),
) -> Result<(), String> {
    // Keep the paste lock until a slow reader has had time to fetch the text.
    std::thread::sleep(Duration::from_millis(paste_delay_after_ms));
    let keep_text = match handling {
        ClipboardHandling::DontModify => false,
        ClipboardHandling::CopyToClipboard => paste_result.is_ok(),
        ClipboardHandling::CopyOnFailure => paste_result.is_err(),
    };
    if !keep_text {
        restore_clipboard();
    }
    paste_result
}

fn remaining_paste_delay(delay_ms: u64, elapsed: Duration) -> Duration {
    Duration::from_millis(delay_ms).saturating_sub(elapsed)
}

/// Pastes text using the clipboard: saves current content, writes text, sends paste keystroke, restores clipboard.
fn paste_via_clipboard(
    text: &str,
    app_handle: &AppHandle,
    paste_method: &PasteMethod,
    paste_delay_ms: u64,
    paste_delay_after_ms: u64,
    handling: ClipboardHandling,
    guard: &PasteGuard,
) -> Result<(), String> {
    let started = Instant::now();
    let clipboard = app_handle.clipboard();
    let saved_text = clipboard.read_text().ok().filter(|t| !t.is_empty());
    // Only probe for an image when there is no text to restore. Text is by far the
    // common case, and reading an image decodes the full bitmap, so this keeps the
    // text path exactly as cheap as it was before.
    let saved_image = if saved_text.is_none() {
        clipboard.read_image().ok().map(|image| image.to_owned())
    } else {
        None
    };

    // Shift+Insert reads PRIMARY in many terminals and the clipboard in GUI
    // apps, so put the transcript on both. Only for Shift+Insert: Ctrl+V never
    // reads PRIMARY, and writing it replaces the user's highlighted text.
    #[cfg(target_os = "linux")]
    let saved_primary = if *paste_method == PasteMethod::ShiftInsert {
        let saved = crate::primary_selection::read();
        guard.check()?;
        match crate::primary_selection::write(text) {
            Ok(()) => Some(saved),
            Err(e) => {
                log::warn!("Could not put the transcript on the primary selection: {e}");
                None
            }
        }
    } else {
        None
    };

    if let Err(e) = guard
        .check()
        .and_then(|()| write_text_to_clipboard(app_handle, text))
    {
        #[cfg(target_os = "linux")]
        if let Some(saved) = saved_primary {
            crate::primary_selection::restore(saved);
        }
        return Err(e);
    }

    let published = Instant::now();
    // Discover the available backends while the clipboard settles.
    #[cfg(target_os = "linux")]
    let tools = linux_paste_tools();
    let remaining = remaining_paste_delay(paste_delay_ms, published.elapsed());
    if !remaining.is_zero() {
        std::thread::sleep(remaining);
    }

    // Capture key injection errors so clipboard policy is applied before
    // propagating them to the caller.
    let paste_result = (|| -> Result<Instant, String> {
        #[cfg(target_os = "linux")]
        if !tools.is_empty() {
            log::debug!(
                "[clipboard-paste] starting native dispatch after {:?}",
                started.elapsed()
            );
            if try_send_key_combo_linux(paste_method, tools, guard)? {
                return Ok(Instant::now());
            }
        }

        let paste_method = *paste_method;
        let guard = guard.clone();
        with_enigo(app_handle, move |enigo| {
            guard.check()?;
            log::debug!(
                "[clipboard-paste] starting Enigo dispatch after {:?}",
                started.elapsed()
            );
            match paste_method {
                PasteMethod::CtrlV => input::send_paste_ctrl_v(enigo, 100),
                PasteMethod::CtrlShiftV => input::send_paste_ctrl_shift_v(enigo, 100),
                PasteMethod::ShiftInsert => input::send_paste_shift_insert(enigo, 100),
                _ => Err("Invalid paste method for clipboard paste".into()),
            }
        })
    })();

    let dispatch_finished = Instant::now();
    let paste_result = paste_result.map(|at| guard.record_dispatch(at));
    log::debug!(
        "[clipboard-paste] dispatch finished after {:?} (success: {})",
        dispatch_finished.duration_since(started),
        paste_result.is_ok()
    );
    let handling = if paste_result
        .as_ref()
        .err()
        .is_some_and(|error| error == INACTIVE_PASTE || error == UNVERIFIED_TARGET)
    {
        ClipboardHandling::DontModify
    } else {
        handling
    };
    let mut restored_clipboard = false;
    let result = finish_clipboard_paste(paste_result, paste_delay_after_ms, handling, || {
        restored_clipboard = true;
        // Text takes priority so this path stays identical to the previous behavior;
        // an image is only restored when the clipboard held no text at all, which is
        // the case that used to silently wipe screenshots.
        if let Some(clipboard_content) = saved_text {
            let _ = write_text_to_clipboard(app_handle, &clipboard_content);
        } else if let Some(image) = saved_image {
            info!("Restoring image to clipboard");
            let _ = clipboard.write_image(&image);
        } else {
            // Nothing was there to begin with — don't leave the transcription behind.
            let _ = clipboard.clear();
        }
    });
    #[cfg(target_os = "linux")]
    if let Some(saved) = saved_primary {
        crate::primary_selection::restore(saved);
    }
    if restored_clipboard {
        crate::dictation_perf::record("clipboard_restore", dispatch_finished.elapsed());
        log::debug!(
            "[clipboard-paste] restoration finished {:?} after dispatch",
            dispatch_finished.elapsed()
        );
    }

    result
}

#[cfg(target_os = "linux")]
type SendKeyCombo = fn(&PasteMethod) -> Result<(), String>;

#[cfg(target_os = "linux")]
fn linux_paste_tools() -> Vec<(&'static str, SendKeyCombo)> {
    let mut tools: Vec<(&str, SendKeyCombo)> = Vec::new();
    if is_wayland() {
        // Wayland: prefer wtype (but not on KDE or GNOME), then dotool, then ydotool
        // Note: wtype doesn't work on KDE (no zwp_virtual_keyboard_manager_v1 support)
        // or on GNOME/Mutter (same reason — Mutter deliberately does not implement
        // the virtual-keyboard-v1 protocol).
        if !is_kde_wayland() && !is_gnome_wayland() && is_wtype_available() {
            tools.push(("wtype", send_key_combo_via_wtype));
        }
        if is_dotool_available() {
            tools.push(("dotool", send_key_combo_via_dotool));
        }
    } else if is_xdotool_available() {
        // X11: prefer xdotool, then ydotool
        tools.push(("xdotool", send_key_combo_via_xdotool));
    }
    if is_ydotool_available() {
        tools.push(("ydotool", send_key_combo_via_ydotool));
    }
    tools
}

/// Sends the paste key combination with the first Linux-native tool that works.
/// If every tool fails, the caller falls back to Enigo.
#[cfg(target_os = "linux")]
fn try_send_key_combo_linux(
    paste_method: &PasteMethod,
    tools: Vec<(&str, SendKeyCombo)>,
    guard: &PasteGuard,
) -> Result<bool, String> {
    for (name, send) in tools {
        guard.check()?;
        info!("Using {} for key combo", name);
        match send(paste_method) {
            Ok(()) => return Ok(true),
            Err(e) => log::warn!("{} could not send the paste keys: {}", name, e),
        }
    }

    Ok(false)
}

/// Attempts to type text directly using Linux-native tools.
/// Returns `Ok(true)` if a native tool handled it, `Ok(false)` to fall back to enigo.
#[cfg(target_os = "linux")]
fn try_direct_typing_linux(text: &str, preferred_tool: TypingTool) -> Result<bool, String> {
    // If user specified a tool, try only that one
    if preferred_tool != TypingTool::Auto {
        return match preferred_tool {
            TypingTool::Wtype if is_wtype_available() => {
                info!("Using user-specified wtype");
                type_text_via_wtype(text)?;
                Ok(true)
            }
            TypingTool::Kwtype if is_kwtype_available() => {
                info!("Using user-specified kwtype");
                type_text_via_kwtype(text)?;
                Ok(true)
            }
            TypingTool::Dotool if is_dotool_available() => {
                info!("Using user-specified dotool");
                type_text_via_dotool(text)?;
                Ok(true)
            }
            TypingTool::Ydotool if is_ydotool_available() => {
                info!("Using user-specified ydotool");
                type_text_via_ydotool(text)?;
                Ok(true)
            }
            TypingTool::Xdotool if is_xdotool_available() => {
                info!("Using user-specified xdotool");
                type_text_via_xdotool(text)?;
                Ok(true)
            }
            _ => Err(format!(
                "Typing tool {:?} is not available on this system",
                preferred_tool
            )),
        };
    }

    // Auto mode - existing fallback chain
    if is_wayland() {
        // KDE Wayland: prefer kwtype (uses KDE Fake Input protocol, supports umlauts)
        if is_kde_wayland() && is_kwtype_available() {
            info!("Using kwtype for direct text input on KDE Wayland");
            type_text_via_kwtype(text)?;
            return Ok(true);
        }
        // Wayland: prefer wtype, then dotool, then ydotool
        // Note: wtype doesn't work on KDE (no zwp_virtual_keyboard_manager_v1 support)
        // or on GNOME/Mutter (same reason — Mutter deliberately does not implement
        // the virtual-keyboard-v1 protocol).
        if !is_kde_wayland() && !is_gnome_wayland() && is_wtype_available() {
            info!("Using wtype for direct text input");
            type_text_via_wtype(text)?;
            return Ok(true);
        }
        if is_dotool_available() {
            info!("Using dotool for direct text input");
            type_text_via_dotool(text)?;
            return Ok(true);
        }
        if is_ydotool_available() {
            info!("Using ydotool for direct text input");
            type_text_via_ydotool(text)?;
            return Ok(true);
        }
    } else {
        // X11: prefer xdotool, then ydotool
        if is_xdotool_available() {
            info!("Using xdotool for direct text input");
            type_text_via_xdotool(text)?;
            return Ok(true);
        }
        if is_ydotool_available() {
            info!("Using ydotool for direct text input");
            type_text_via_ydotool(text)?;
            return Ok(true);
        }
    }

    Ok(false)
}

/// Returns the list of available typing tools on this system.
/// Always includes "auto" as the first entry.
#[cfg(target_os = "linux")]
pub fn get_available_typing_tools() -> Vec<String> {
    let mut tools = vec!["auto".to_string()];
    if is_wtype_available() {
        tools.push("wtype".to_string());
    }
    if is_kwtype_available() {
        tools.push("kwtype".to_string());
    }
    if is_dotool_available() {
        tools.push("dotool".to_string());
    }
    if is_ydotool_available() {
        tools.push("ydotool".to_string());
    }
    if is_xdotool_available() {
        tools.push("xdotool".to_string());
    }
    tools
}

/// Check if wtype is available (Wayland text input tool)
#[cfg(target_os = "linux")]
fn is_wtype_available() -> bool {
    Command::new("which")
        .arg("wtype")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// Check if dotool is available (another Wayland text input tool)
#[cfg(target_os = "linux")]
fn is_dotool_available() -> bool {
    Command::new("which")
        .arg("dotool")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum YdotoolKeySyntax {
    Symbolic,
    RawKeycodes,
}

#[cfg(target_os = "linux")]
const YDOTOOL_UNKNOWN_HELP_FALLBACK: YdotoolKeySyntax = YdotoolKeySyntax::RawKeycodes;

#[cfg(target_os = "linux")]
static YDOTOOL_KEY_SYNTAX: OnceLock<YdotoolKeySyntax> = OnceLock::new();

/// Classifies `ydotool key --help` output without relying on version or distro metadata.
#[cfg(target_os = "linux")]
fn classify_ydotool_key_syntax(help: &str) -> Option<YdotoolKeySyntax> {
    let help = help.to_ascii_lowercase();

    // Check modern markers first in case a future help message mentions the legacy syntax.
    if help.contains("syntax: <keycode>:<pressed>")
        || help.contains("[keycodes]")
        || help.contains("using raw keycodes")
    {
        Some(YdotoolKeySyntax::RawKeycodes)
    } else if help.contains("separated by plus (+)")
        || (help.contains("<key sequence>") && help.contains("alt+r"))
    {
        Some(YdotoolKeySyntax::Symbolic)
    } else {
        None
    }
}

/// A `ydotool` command that can reach ydotoold when `YDOTOOL_SOCKET` is not set
/// (autostart, desktop launcher): distro packages put the socket in different
/// places, such as /tmp on Fedora and /run/ydotoold on NixOS.
#[cfg(target_os = "linux")]
fn ydotool_command() -> Command {
    let mut command = Command::new("ydotool");
    if std::env::var_os("YDOTOOL_SOCKET").is_none_or(|v| v.is_empty()) {
        let runtime_dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
        let candidates = [
            format!("{runtime_dir}/.ydotool_socket"),
            "/tmp/.ydotool_socket".to_string(),
            "/run/ydotoold/socket".to_string(),
        ];
        // Only trust sockets owned by root or by us: /tmp is world-writable.
        use std::os::unix::fs::MetadataExt;
        let uid = unsafe { libc::getuid() };
        if let Some(socket) = candidates
            .iter()
            .find(|p| std::fs::metadata(p).is_ok_and(|m| m.uid() == 0 || m.uid() == uid))
        {
            command.env("YDOTOOL_SOCKET", socket);
        }
    }
    command
}

/// Detects and caches a recognized ydotool key syntax. Unknown or failed probes are not cached,
/// allowing a transient daemon or PATH problem to recover on a later paste attempt.
#[cfg(target_os = "linux")]
fn detect_ydotool_key_syntax() -> YdotoolKeySyntax {
    if let Some(syntax) = YDOTOOL_KEY_SYNTAX.get() {
        return *syntax;
    }

    match ydotool_command().args(["key", "--help"]).output() {
        Ok(output) => {
            // ydotool 0.x writes help to stderr and its exit status varies by build.
            let mut help = String::from_utf8_lossy(&output.stdout).into_owned();
            if !help.is_empty() && !output.stderr.is_empty() {
                help.push('\n');
            }
            help.push_str(&String::from_utf8_lossy(&output.stderr));

            if let Some(syntax) = classify_ydotool_key_syntax(&help) {
                *YDOTOOL_KEY_SYNTAX.get_or_init(|| {
                    info!("Detected ydotool key syntax: {:?}", syntax);
                    syntax
                })
            } else {
                // Preserve Handy's existing behavior and compatibility with current ydotool.
                log::warn!(
                    "Could not recognize ydotool key --help output (exit status {:?}); using raw-keycode syntax",
                    output.status.code()
                );
                YDOTOOL_UNKNOWN_HELP_FALLBACK
            }
        }
        Err(error) => {
            log::warn!(
                "Could not query ydotool key syntax: {}; using raw-keycode syntax",
                error
            );
            YDOTOOL_UNKNOWN_HELP_FALLBACK
        }
    }
}

/// ydotool prints its errors, such as a missing ydotoold, on stdout rather than stderr.
#[cfg(target_os = "linux")]
fn ydotool_error(output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let message = [stderr.trim(), stdout.trim()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    format!("ydotool failed ({}): {}", output.status, message)
}

/// Check if ydotool is available (uinput-based, works on both Wayland and X11)
#[cfg(target_os = "linux")]
fn is_ydotool_available() -> bool {
    Command::new("which")
        .arg("ydotool")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn is_xdotool_available() -> bool {
    Command::new("which")
        .arg("xdotool")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// Check if kwtype is available (KDE Wayland virtual keyboard input tool)
#[cfg(target_os = "linux")]
fn is_kwtype_available() -> bool {
    Command::new("which")
        .arg("kwtype")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// Check if wl-copy is available (Wayland clipboard tool)
#[cfg(target_os = "linux")]
fn is_wl_copy_available() -> bool {
    Command::new("which")
        .arg("wl-copy")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// Type text directly via wtype on Wayland.
#[cfg(target_os = "linux")]
fn type_text_via_wtype(text: &str) -> Result<(), String> {
    let output = Command::new("wtype")
        .arg("--") // Protect against text starting with -
        .arg(text)
        .output()
        .map_err(|e| format!("Failed to execute wtype: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("wtype failed: {}", stderr));
    }

    Ok(())
}

/// Type text directly via xdotool on X11.
#[cfg(target_os = "linux")]
fn type_text_via_xdotool(text: &str) -> Result<(), String> {
    let output = Command::new("xdotool")
        .arg("type")
        .arg("--clearmodifiers")
        .arg("--")
        .arg(text)
        .output()
        .map_err(|e| format!("Failed to execute xdotool: {}", e))?;

    // `--clearmodifiers` restores the modifiers that were held when xdotool
    // started. If the user releases one while xdotool is typing, that synthetic
    // restore can leave the modifier latched on the XTEST keyboard (#1817).
    // Release both sides of Handy's supported push-style modifiers to clear any
    // stale restore. Lock keys are intentionally excluded because key events
    // toggle them.
    //
    // The release is unconditional, so it can make a modifier that is still
    // physically held appear released until the next physical event. This is
    // preferable to leaving a synthetic modifier latched system-wide.
    //
    // Clean up before checking the typing status because xdotool may have
    // changed modifier state before returning an error. Cleanup remains
    // best-effort because the text may already have been partially or fully
    // typed, but failures are logged so they can be diagnosed.
    match Command::new("xdotool")
        .arg("keyup")
        .args([
            "Control_L",
            "Control_R",
            "Shift_L",
            "Shift_R",
            "Alt_L",
            "Alt_R",
            "Super_L",
            "Super_R",
        ])
        .output()
    {
        Ok(cleanup_output) if !cleanup_output.status.success() => {
            let stderr = String::from_utf8_lossy(&cleanup_output.stderr);
            log::warn!(
                "xdotool modifier cleanup failed with status {:?}: {}",
                cleanup_output.status.code(),
                stderr.trim()
            );
        }
        Err(error) => log::warn!("Failed to execute xdotool modifier cleanup: {}", error),
        _ => {}
    }

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("xdotool failed: {}", stderr));
    }

    Ok(())
}

/// Builds the dotool stdin script that types `text`.
///
/// dotool reads one command per line, so each line of `text` gets its own
/// `type` command and line breaks are sent as `key enter`, like the other
/// typing tools do. Otherwise everything after the first newline would be run
/// as dotool commands instead of being typed.
#[cfg(target_os = "linux")]
fn dotool_type_script(text: &str) -> String {
    let mut script = String::new();
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            script.push_str("key enter\n");
        }
        let line = line.strip_suffix('\r').unwrap_or(line);
        if !line.is_empty() {
            script.push_str("type ");
            script.push_str(line);
            script.push('\n');
        }
    }
    script
}

/// Type text directly via dotool (works on both Wayland and X11 via uinput).
#[cfg(target_os = "linux")]
fn type_text_via_dotool(text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::Stdio;

    let mut child = Command::new("dotool")
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to spawn dotool: {}", e))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(dotool_type_script(text).as_bytes())
            .map_err(|e| format!("Failed to write to dotool stdin: {}", e))?;
    }

    let output = child
        .wait_with_output()
        .map_err(|e| format!("Failed to wait for dotool: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("dotool failed: {}", stderr));
    }

    Ok(())
}

/// Type text directly via ydotool (uinput-based, requires ydotoold daemon).
#[cfg(target_os = "linux")]
fn type_text_via_ydotool(text: &str) -> Result<(), String> {
    let output = ydotool_command()
        .arg("type")
        .arg("--")
        .arg(text)
        .output()
        .map_err(|e| format!("Failed to execute ydotool: {}", e))?;

    if !output.status.success() {
        return Err(ydotool_error(&output));
    }

    Ok(())
}

/// Type text directly via kwtype (KDE Wayland virtual keyboard, uses KDE Fake Input protocol).
#[cfg(target_os = "linux")]
fn type_text_via_kwtype(text: &str) -> Result<(), String> {
    let output = Command::new("kwtype")
        .arg("--")
        .arg(text)
        .output()
        .map_err(|e| format!("Failed to execute kwtype: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("kwtype failed: {}", stderr));
    }

    Ok(())
}

/// Write text to clipboard via wl-copy (Wayland clipboard tool).
/// Uses Stdio::null() to avoid blocking on repeated calls — wl-copy forks a
/// daemon that inherits piped fds, causing read_to_end to hang indefinitely.
#[cfg(target_os = "linux")]
fn write_clipboard_via_wl_copy(text: &str) -> Result<(), String> {
    use std::process::Stdio;
    let status = Command::new("wl-copy")
        .arg("--")
        .arg(text)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("Failed to execute wl-copy: {}", e))?;

    if !status.success() {
        return Err("wl-copy failed".into());
    }

    Ok(())
}

/// Send a key combination (e.g., Ctrl+V) via wtype on Wayland.
#[cfg(target_os = "linux")]
fn send_key_combo_via_wtype(paste_method: &PasteMethod) -> Result<(), String> {
    let args: Vec<&str> = match paste_method {
        PasteMethod::CtrlV => vec!["-M", "ctrl", "-k", "v", "-m", "ctrl"],
        PasteMethod::ShiftInsert => vec!["-M", "shift", "-k", "Insert", "-m", "shift"],
        PasteMethod::CtrlShiftV => vec![
            "-M", "ctrl", "-M", "shift", "-k", "v", "-m", "shift", "-m", "ctrl",
        ],
        _ => return Err("Unsupported paste method".into()),
    };

    let output = Command::new("wtype")
        .args(&args)
        .output()
        .map_err(|e| format!("Failed to execute wtype: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("wtype failed: {}", stderr));
    }

    Ok(())
}

/// Send a key combination (e.g., Ctrl+V) via dotool.
#[cfg(target_os = "linux")]
fn send_key_combo_via_dotool(paste_method: &PasteMethod) -> Result<(), String> {
    let command;
    match paste_method {
        PasteMethod::CtrlV => command = "echo key ctrl+v | dotool",
        PasteMethod::ShiftInsert => command = "echo key shift+insert | dotool",
        PasteMethod::CtrlShiftV => command = "echo key ctrl+shift+v | dotool",
        _ => return Err("Unsupported paste method".into()),
    }
    use std::process::Stdio;
    let status = Command::new("sh")
        .arg("-c")
        .arg(command)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("Failed to execute dotool: {}", e))?;
    if !status.success() {
        return Err("dotool failed".into());
    }

    Ok(())
}

#[cfg(target_os = "linux")]
fn ydotool_key_args(
    paste_method: &PasteMethod,
    syntax: YdotoolKeySyntax,
) -> Result<&'static [&'static str], String> {
    let args = match (paste_method, syntax) {
        (PasteMethod::CtrlV, YdotoolKeySyntax::Symbolic) => &["key", "ctrl+v"][..],
        (PasteMethod::CtrlShiftV, YdotoolKeySyntax::Symbolic) => &["key", "ctrl+shift+v"][..],
        (PasteMethod::ShiftInsert, YdotoolKeySyntax::Symbolic) => &["key", "shift+insert"][..],
        (PasteMethod::CtrlV, YdotoolKeySyntax::RawKeycodes) => {
            &["key", "29:1", "47:1", "47:0", "29:0"][..]
        }
        (PasteMethod::CtrlShiftV, YdotoolKeySyntax::RawKeycodes) => {
            &["key", "29:1", "42:1", "47:1", "47:0", "42:0", "29:0"][..]
        }
        (PasteMethod::ShiftInsert, YdotoolKeySyntax::RawKeycodes) => {
            &["key", "42:1", "110:1", "110:0", "42:0"][..]
        }
        _ => return Err("Unsupported paste method".into()),
    };

    Ok(args)
}

/// Send a key combination (e.g., Ctrl+V) via ydotool (requires ydotoold daemon).
#[cfg(target_os = "linux")]
fn send_key_combo_via_ydotool(paste_method: &PasteMethod) -> Result<(), String> {
    let syntax = detect_ydotool_key_syntax();
    let args = ydotool_key_args(paste_method, syntax)?;

    let output = ydotool_command()
        .args(args)
        .output()
        .map_err(|e| format!("Failed to execute ydotool: {}", e))?;

    if !output.status.success() {
        return Err(ydotool_error(&output));
    }

    Ok(())
}

/// Send a key combination (e.g., Ctrl+V) via xdotool on X11.
#[cfg(target_os = "linux")]
fn send_key_combo_via_xdotool(paste_method: &PasteMethod) -> Result<(), String> {
    let key_combo = match paste_method {
        PasteMethod::CtrlV => "ctrl+v",
        PasteMethod::CtrlShiftV => "ctrl+shift+v",
        PasteMethod::ShiftInsert => "shift+Insert",
        _ => return Err("Unsupported paste method".into()),
    };

    let output = Command::new("xdotool")
        .arg("key")
        .arg("--clearmodifiers")
        .arg(key_combo)
        .output()
        .map_err(|e| format!("Failed to execute xdotool: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("xdotool failed: {}", stderr));
    }

    Ok(())
}

/// Pastes text by invoking an external script.
/// The script receives the text to paste as a single argument.
fn paste_via_external_script(text: &str, script_path: &str) -> Result<(), String> {
    info!("Pasting via external script: {}", script_path);

    // Do not capture the script's stdio. Wayland clipboard helpers such as
    // wl-copy may fork a background selection daemon that inherits those file
    // descriptors; waiting for captured output would then block until the
    // clipboard selection is replaced instead of returning after the script
    // itself exits.
    use std::process::Stdio;
    let status = Command::new(script_path)
        .arg(text)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("Failed to execute external script '{}': {}", script_path, e))?;

    if !status.success() {
        return Err(format!(
            "External script '{}' failed with exit code {:?}",
            script_path,
            status.code()
        ));
    }

    Ok(())
}

/// Types text directly by simulating individual key presses.
fn paste_direct(
    text: &str,
    app_handle: &AppHandle,
    guard: &PasteGuard,
    #[cfg(target_os = "linux")] typing_tool: TypingTool,
) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        guard.check()?;
        if try_direct_typing_linux(text, typing_tool)? {
            return Ok(());
        }
        info!("Falling back to enigo for direct text input");
    }

    let text = text.to_string();
    let guard = guard.clone();
    with_enigo(app_handle, move |enigo| {
        guard.check()?;
        input::paste_text_direct(enigo, &text)
    })
}

pub(crate) fn send_return_key(enigo: &mut Enigo, key_type: AutoSubmitKey) -> Result<(), String> {
    match key_type {
        AutoSubmitKey::Enter => {
            enigo
                .key(Key::Return, Direction::Press)
                .map_err(|e| format!("Failed to press Return key: {}", e))?;
            enigo
                .key(Key::Return, Direction::Release)
                .map_err(|e| format!("Failed to release Return key: {}", e))?;
        }
        AutoSubmitKey::CtrlEnter => {
            enigo
                .key(Key::Control, Direction::Press)
                .map_err(|e| format!("Failed to press Control key: {}", e))?;
            enigo
                .key(Key::Return, Direction::Press)
                .map_err(|e| format!("Failed to press Return key: {}", e))?;
            enigo
                .key(Key::Return, Direction::Release)
                .map_err(|e| format!("Failed to release Return key: {}", e))?;
            enigo
                .key(Key::Control, Direction::Release)
                .map_err(|e| format!("Failed to release Control key: {}", e))?;
        }
        AutoSubmitKey::CmdEnter => {
            enigo
                .key(Key::Meta, Direction::Press)
                .map_err(|e| format!("Failed to press Meta/Cmd key: {}", e))?;
            enigo
                .key(Key::Return, Direction::Press)
                .map_err(|e| format!("Failed to press Return key: {}", e))?;
            enigo
                .key(Key::Return, Direction::Release)
                .map_err(|e| format!("Failed to release Return key: {}", e))?;
            enigo
                .key(Key::Meta, Direction::Release)
                .map_err(|e| format!("Failed to release Meta/Cmd key: {}", e))?;
        }
    }

    Ok(())
}

fn should_send_auto_submit(auto_submit: bool, paste_method: PasteMethod) -> bool {
    auto_submit && paste_method != PasteMethod::None
}

/// What [`paste_with_settings_locked`] did with the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteOutcome {
    Pasted,
    CopiedForManualPaste,
    Inactive,
    /// The focused window takes no input from Handy, so nothing arrived.
    Blocked,
}

/// Whether `paste_method` works by sending keystrokes to the focused window.
pub(crate) fn sends_keys(paste_method: PasteMethod) -> bool {
    match paste_method {
        PasteMethod::Direct
        | PasteMethod::CtrlV
        | PasteMethod::CtrlShiftV
        | PasteMethod::ShiftInsert => true,
        PasteMethod::None | PasteMethod::ExternalScript => false,
    }
}

/// Pastes `text` into the focused app. Call from a worker thread, never the main
/// thread: it sleeps between steps (input injection hops via `with_enigo`).
/// The caller holds the paste lock across dispatch and target bookkeeping.
pub(crate) fn paste_with_settings_locked(
    text: String,
    app_handle: AppHandle,
    settings: &AppSettings,
    guard: &PasteGuard,
    selected_text: Option<&str>,
) -> Result<PasteOutcome, String> {
    let blocked =
        sends_keys(settings.paste_method) && crate::utils::foreground_window_is_elevated();
    let result = guard.check().and_then(|()| {
        if let Some(selected) =
            selected_text.filter(|_| sends_keys(settings.paste_method) && !blocked)
        {
            use crate::macos_ax::AxReplaceOutcome;
            match crate::macos_ax::replace_selected_text(selected, &text)? {
                AxReplaceOutcome::Replaced => {
                    guard.record_dispatch(Instant::now());
                    return Ok(());
                }
                AxReplaceOutcome::SelectionChanged => return Err(UNVERIFIED_TARGET.into()),
                AxReplaceOutcome::Unsupported => {
                    guard.check()?;
                    if copy_and_restore_selection(&app_handle)
                        .ok()
                        .flatten()
                        .as_deref()
                        != Some(selected)
                    {
                        return Err(UNVERIFIED_TARGET.into());
                    }
                }
            }
        }
        paste_as_configured(&text, &app_handle, settings, blocked, guard)
    });
    match result {
        Err(error) if error == INACTIVE_PASTE => Ok(PasteOutcome::Inactive),
        Err(error) if error == UNVERIFIED_TARGET => {
            if !(guard.is_active)() {
                return Ok(PasteOutcome::Inactive);
            }
            write_text_to_clipboard(&app_handle, &text)?;
            Ok(PasteOutcome::CopiedForManualPaste)
        }
        result if blocked => {
            if let Err(error) = result {
                log::warn!("Paste into an elevated window failed: {error}");
            }
            Ok(PasteOutcome::Blocked)
        }
        result => result.map(|()| PasteOutcome::Pasted),
    }
}

pub(crate) fn copy_dictation_for_manual_paste(
    app: &AppHandle,
    text: &str,
    is_current: impl FnOnce() -> bool,
) -> Result<bool, String> {
    with_paste_lock(|| {
        if !is_current() {
            return Ok(false);
        }
        write_text_to_clipboard(app, text)?;
        Ok(true)
    })
}

pub(crate) fn submit_dictation(
    app: &AppHandle,
    settings: &AppSettings,
    guard: &PasteGuard,
    pasted: bool,
) {
    if !pasted || !should_send_auto_submit(settings.auto_submit, settings.paste_method) {
        return;
    }
    with_paste_lock(|| {
        std::thread::sleep(Duration::from_millis(50));
        let guard = guard.clone();
        let key = settings.auto_submit_key;
        if let Err(error) = with_enigo(app, move |enigo| {
            guard.check()?;
            send_return_key(enigo, key)
        }) {
            log::debug!("Dictation auto-submit skipped or failed: {error}");
        }
    });
}

fn paste_as_configured(
    text: &str,
    app_handle: &AppHandle,
    settings: &AppSettings,
    blocked: bool,
    guard: &PasteGuard,
) -> Result<(), String> {
    let paste_method = settings.paste_method;
    let paste_delay_ms = settings.paste_delay_ms;
    let paste_delay_after_ms = settings.paste_delay_after_ms;

    // Append trailing space if setting is enabled
    let with_space;
    let text = if settings.append_trailing_space {
        with_space = format!("{text} ");
        &with_space
    } else {
        text
    };

    info!(
        "Using paste method: {:?}, delay before: {}ms, delay after: {}ms",
        paste_method, paste_delay_ms, paste_delay_after_ms
    );

    let handling = settings.clipboard_handling;
    let mut copy_after = handling == ClipboardHandling::CopyToClipboard;
    if blocked && handling == ClipboardHandling::CopyOnFailure {
        return write_text_to_clipboard(app_handle, text);
    }

    let paste_result = (|| -> Result<bool, String> {
        match paste_method {
            PasteMethod::None => {
                info!("PasteMethod::None selected - skipping paste action");
            }
            PasteMethod::Direct => {
                paste_direct(
                    text,
                    app_handle,
                    guard,
                    #[cfg(target_os = "linux")]
                    settings.typing_tool,
                )?;
                guard.record_dispatch(Instant::now());
            }
            PasteMethod::CtrlV | PasteMethod::CtrlShiftV | PasteMethod::ShiftInsert => {
                // Debug-gated receipt-sequenced paste (#502): restore the clipboard
                // after the target actually reads the transcript, not on a timer.
                // On success it fully handles the paste (including auto-submit and
                // clipboard handling) asynchronously; on failure fall through to
                // the legacy path untouched.
                #[cfg(any(target_os = "macos", target_os = "windows"))]
                if settings.reliable_paste && guard.target.is_none() {
                    // Runs entirely on the main thread, as it requires.
                    let (text, app) = (text.to_owned(), app_handle.clone());
                    let (auto_submit, auto_submit_key, clipboard_handling) = (
                        settings.auto_submit,
                        settings.auto_submit_key,
                        settings.clipboard_handling,
                    );
                    let dispatch_guard = guard.clone();
                    let reliable_result = with_enigo(app_handle, move |enigo| {
                        dispatch_guard.check()?;
                        crate::paste_tx::try_reliable_paste(
                            &text,
                            &app,
                            &paste_method,
                            enigo,
                            auto_submit,
                            auto_submit_key,
                            clipboard_handling,
                        )
                    });
                    match reliable_result {
                        Ok(dispatched) => {
                            if let Some(at) = dispatched {
                                guard.record_dispatch(at);
                            }
                            return Ok(true);
                        }
                        Err(e) => {
                            log::warn!(
                                "Reliable paste unavailable ({e}); falling back to legacy paste"
                            )
                        }
                    }
                }
                let keep_text = copy_after
                    && !settings.auto_submit
                    && !(cfg!(target_os = "linux") && paste_method == PasteMethod::ShiftInsert);
                let paste_handling = if copy_after && !keep_text {
                    ClipboardHandling::DontModify
                } else {
                    handling
                };
                paste_via_clipboard(
                    text,
                    app_handle,
                    &paste_method,
                    paste_delay_ms,
                    paste_delay_after_ms,
                    paste_handling,
                    guard,
                )?;
                copy_after &= !keep_text;
            }
            PasteMethod::ExternalScript => {
                let script_path = settings
                    .external_script_path
                    .as_ref()
                    .filter(|p| !p.is_empty())
                    .ok_or("External script path is not configured")?;
                if guard.target.is_some() {
                    return Err(UNVERIFIED_TARGET.into());
                }
                guard.check()?;
                paste_via_external_script(text, script_path)?;
                guard.record_dispatch(Instant::now());
            }
        }

        Ok(false)
    })();
    match paste_result {
        Ok(true) => return Ok(()),
        Ok(false) => {}
        Err(error) => {
            if handling == ClipboardHandling::CopyOnFailure
                && error != INACTIVE_PASTE
                && error != UNVERIFIED_TARGET
            {
                if let Err(copy_error) = write_text_to_clipboard(app_handle, text) {
                    return Err(format!("{error}; clipboard fallback failed: {copy_error}"));
                }
            }
            return Err(error);
        }
    }

    if should_send_auto_submit(settings.auto_submit, paste_method) {
        std::thread::sleep(Duration::from_millis(50));
        let auto_submit_key = settings.auto_submit_key;
        let guard = guard.clone();
        if let Err(error) = with_enigo(app_handle, move |enigo| {
            guard.check()?;
            send_return_key(enigo, auto_submit_key)
        }) {
            log::warn!("Paste succeeded, but auto-submit failed: {error}");
        }
    }

    // After pasting, optionally copy to clipboard based on settings
    if copy_after {
        write_text_to_clipboard(app_handle, text)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn preparation_only_consumes_elapsed_pre_dispatch_delay() {
        assert_eq!(
            remaining_paste_delay(60, Duration::from_millis(15)),
            Duration::from_millis(45)
        );
        assert_eq!(
            remaining_paste_delay(60, Duration::from_millis(60)),
            Duration::ZERO
        );
        assert_eq!(
            remaining_paste_delay(60, Duration::from_millis(70)),
            Duration::ZERO
        );
        assert_eq!(remaining_paste_delay(0, Duration::ZERO), Duration::ZERO);
    }

    #[cfg(target_os = "linux")]
    const YDOTOOL_0_1_8_HELP: &str = r#"
Usage: key [--delay <ms>] [--key-delay <ms>] [--repeat <times>] [--repeat-delay <ms>] <key sequence> ...
Each key sequence can be any number of modifiers and keys, separated by plus (+)
For example: alt+r Alt+F4 CTRL+alt+f3 aLT+1+2+3 ctrl+Backspace
"#;

    #[cfg(target_os = "linux")]
    const YDOTOOL_1_0_4_HELP: &str = r#"
Usage: key [OPTION]... [KEYCODES]...
Since there's no way to know how many keyboard layouts are there in the world,
we're using raw keycodes now.
Syntax: <keycode>:<pressed>
e.g. 28:1 28:0 means pressing on the Enter button on a standard US keyboard.
"#;

    #[cfg(target_os = "linux")]
    #[test]
    fn classifies_ydotool_0_1_8_symbolic_help() {
        assert_eq!(
            classify_ydotool_key_syntax(YDOTOOL_0_1_8_HELP),
            Some(YdotoolKeySyntax::Symbolic)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn classifies_ydotool_1_0_4_raw_keycode_help() {
        assert_eq!(
            classify_ydotool_key_syntax(YDOTOOL_1_0_4_HELP),
            Some(YdotoolKeySyntax::RawKeycodes)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unknown_ydotool_help_falls_back_to_raw_keycodes() {
        let syntax = classify_ydotool_key_syntax("unrecognized help output")
            .unwrap_or(YDOTOOL_UNKNOWN_HELP_FALLBACK);

        assert_eq!(syntax, YdotoolKeySyntax::RawKeycodes);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn generates_symbolic_ydotool_arguments_for_all_paste_methods() {
        assert_eq!(
            ydotool_key_args(&PasteMethod::CtrlV, YdotoolKeySyntax::Symbolic).unwrap(),
            ["key", "ctrl+v"]
        );
        assert_eq!(
            ydotool_key_args(&PasteMethod::CtrlShiftV, YdotoolKeySyntax::Symbolic).unwrap(),
            ["key", "ctrl+shift+v"]
        );
        assert_eq!(
            ydotool_key_args(&PasteMethod::ShiftInsert, YdotoolKeySyntax::Symbolic).unwrap(),
            ["key", "shift+insert"]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn generates_raw_ydotool_arguments_for_all_paste_methods() {
        assert_eq!(
            ydotool_key_args(&PasteMethod::CtrlV, YdotoolKeySyntax::RawKeycodes).unwrap(),
            ["key", "29:1", "47:1", "47:0", "29:0"]
        );
        assert_eq!(
            ydotool_key_args(&PasteMethod::CtrlShiftV, YdotoolKeySyntax::RawKeycodes).unwrap(),
            ["key", "29:1", "42:1", "47:1", "47:0", "42:0", "29:0"]
        );
        assert_eq!(
            ydotool_key_args(&PasteMethod::ShiftInsert, YdotoolKeySyntax::RawKeycodes).unwrap(),
            ["key", "42:1", "110:1", "110:0", "42:0"]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn dotool_script_types_single_line_text_unchanged() {
        assert_eq!(dotool_type_script("hello world"), "type hello world\n");
        assert_eq!(dotool_type_script(" indented"), "type  indented\n");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn dotool_script_does_not_run_lines_of_text_as_commands() {
        // dotool reads one command per line; text after a line break must still
        // be typed, not executed as `key`/`click` commands.
        assert_eq!(
            dotool_type_script("first line\nkey super+l\r\nclick left\n"),
            "type first line\nkey enter\ntype key super+l\nkey enter\ntype click left\nkey enter\n"
        );
    }

    #[test]
    fn guarded_dispatch_requires_current_session_and_verified_target() {
        assert_eq!(check_dispatch(true, true), Ok(()));
        assert_eq!(check_dispatch(true, false), Err(UNVERIFIED_TARGET.into()));
        assert_eq!(check_dispatch(false, true), Err(INACTIVE_PASTE.into()));
        assert_eq!(check_dispatch(false, false), Err(INACTIVE_PASTE.into()));
    }

    #[test]
    fn auto_submit_requires_setting_enabled() {
        assert!(!should_send_auto_submit(false, PasteMethod::CtrlV));
        assert!(!should_send_auto_submit(false, PasteMethod::Direct));
    }

    #[test]
    fn auto_submit_skips_none_paste_method() {
        assert!(!should_send_auto_submit(true, PasteMethod::None));
    }

    #[test]
    fn auto_submit_runs_for_active_paste_methods() {
        assert!(should_send_auto_submit(true, PasteMethod::CtrlV));
        assert!(should_send_auto_submit(true, PasteMethod::Direct));
        assert!(should_send_auto_submit(true, PasteMethod::CtrlShiftV));
        assert!(should_send_auto_submit(true, PasteMethod::ShiftInsert));
    }

    #[test]
    fn successful_paste_keeps_text_only_when_requested() {
        for (handling, expected_restored) in [
            (ClipboardHandling::DontModify, true),
            (ClipboardHandling::CopyToClipboard, false),
        ] {
            let mut restored = false;
            finish_clipboard_paste(Ok(()), 0, handling, || restored = true).unwrap();
            assert_eq!(restored, expected_restored);
        }
    }

    #[test]
    fn clipboard_is_restored_before_key_injection_error_is_returned() {
        for handling in [
            ClipboardHandling::DontModify,
            ClipboardHandling::CopyToClipboard,
        ] {
            let restored = Cell::new(false);
            let result = finish_clipboard_paste(Err("input failed".into()), 0, handling, || {
                restored.set(true);
            });

            assert_eq!(result.unwrap_err(), "input failed");
            assert!(restored.get());
        }
    }

    #[test]
    fn copy_on_failure_restores_only_after_success() {
        for result in [Ok(()), Err("input failed".into())] {
            let clipboard = Cell::new("dictation");
            let outcome =
                finish_clipboard_paste(result.clone(), 0, ClipboardHandling::CopyOnFailure, || {
                    clipboard.set("previous clipboard");
                });
            assert_eq!(outcome, result);
            assert_eq!(
                clipboard.get(),
                if result.is_ok() {
                    "previous clipboard"
                } else {
                    "dictation"
                }
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn external_script_does_not_wait_for_inherited_stdio() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        use std::sync::mpsc;
        use std::thread;

        let script_path = std::env::temp_dir().join(format!(
            "handy-external-script-{}-{}.sh",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock should be after UNIX_EPOCH")
                .as_nanos()
        ));
        fs::write(&script_path, "#!/bin/sh\nsleep 3 &\nexit 0\n").expect("write external script");
        let mut permissions = fs::metadata(&script_path)
            .expect("read external script metadata")
            .permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(&script_path, permissions).expect("make external script executable");

        let (sender, receiver) = mpsc::channel();
        let script_path_for_thread = script_path.clone();
        thread::spawn(move || {
            let result =
                paste_via_external_script("test", script_path_for_thread.to_str().unwrap());
            sender.send(result).expect("send script result");
        });

        let result = receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("external script should return without waiting for its child");
        fs::remove_file(script_path).expect("remove external script");
        assert!(result.is_ok());
    }
}
