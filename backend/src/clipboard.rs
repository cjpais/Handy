use crate::app_context::{active_edit_context, ActiveAppContext};
use crate::input::{self, EnigoState};
use crate::runtime::Backend;
use crate::settings::{AppSettings, AutoSubmitKey, ClipboardHandling, PasteMethod};
use enigo::{Direction, Enigo, Key, Keyboard};
use log::info;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardTypeString, NSPasteboardWriting};
use objc2_foundation::{NSArray, NSData, NSInteger, NSString};
use std::process::Command;
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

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
    app_handle: &Backend,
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
pub fn capture_selected_text(app_handle: &Backend) -> Result<Option<String>, String> {
    let _clipboard = PASTE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let selection = copy_and_restore_selection(app_handle)?;
    Ok(selection.filter(|text| !text.trim().is_empty()))
}

// Materialize promised data before replacing its owner. Keep the original encoded
// representations (including images and rich text) rather than decoding bitmaps.
type Representation = (Retained<NSString>, Retained<NSData>);

pub(crate) struct ClipboardSnapshot {
    count: NSInteger,
    items: Vec<Vec<Representation>>,
}

impl ClipboardSnapshot {
    pub(crate) fn capture() -> Result<Self, String> {
        objc2::rc::autoreleasepool(|_| Self::read_items())
    }

    fn read_items() -> Result<Self, String> {
        let board = NSPasteboard::generalPasteboard();
        let count = board.changeCount();
        let mut items = Vec::new();
        if let Some(originals) = board.pasteboardItems() {
            for original in originals.iter() {
                let mut representations = Vec::new();
                for kind in original.types().iter() {
                    let data = original
                        .dataForType(&kind)
                        .ok_or("Could not read clipboard item")?;
                    representations.push((kind, data));
                }
                items.push(representations);
            }
        }
        if board.changeCount() != count {
            return Err("Clipboard changed during capture".into());
        }
        Ok(Self { count, items })
    }

    pub(crate) fn restore(&self, expected_count: NSInteger) -> Result<(), String> {
        let mut items = Vec::with_capacity(self.items.len());
        for representations in &self.items {
            let item = NSPasteboardItem::new();
            for (kind, data) in representations {
                if !item.setData_forType(data, kind) {
                    return Err("Could not restore clipboard item".into());
                }
            }
            items.push(ProtocolObject::<dyn NSPasteboardWriting>::from_retained(
                item,
            ));
        }
        let board = NSPasteboard::generalPasteboard();
        if board.changeCount() != expected_count {
            return Err("Clipboard changed before restoration".into());
        }
        board.clearContents();
        if !items.is_empty() && !board.writeObjects(&NSArray::from_retained_slice(&items)) {
            return Err("Could not restore the previous clipboard".into());
        }
        Ok(())
    }
}

fn copy_and_restore_selection(app: &Backend) -> Result<Option<String>, String> {
    let snapshot = ClipboardSnapshot::capture()?;
    let clipboard = NSPasteboard::generalPasteboard();
    let copy = with_enigo(app, input::send_copy);
    std::thread::sleep(Duration::from_millis(80));
    let copied_count = clipboard.changeCount();
    if copied_count == snapshot.count {
        return copy.map(|()| None);
    }
    // SAFETY: AppKit exports this process-lifetime pasteboard type constant.
    let selection = clipboard.stringForType(unsafe { NSPasteboardTypeString });
    snapshot.restore(copied_count)?;
    copy.map(|()| selection.map(|text| text.to_string()))
}

pub(crate) fn write_text_to_clipboard(text: &str) -> Result<(), String> {
    publish_text(text, None).map(|_| ())
}

fn publish_text(text: &str, snapshot: Option<&ClipboardSnapshot>) -> Result<NSInteger, String> {
    let board = NSPasteboard::generalPasteboard();
    if snapshot.is_some_and(|saved| saved.count != board.changeCount()) {
        return Err("Clipboard changed before paste".into());
    }
    let count = board.clearContents();
    // SAFETY: AppKit exports this process-lifetime pasteboard type constant.
    if board.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString }) {
        Ok(count)
    } else {
        if let Some(saved) = snapshot {
            saved.restore(count)?;
        }
        Err("Failed to write text to the clipboard".into())
    }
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
    app_handle: &Backend,
    paste_method: &PasteMethod,
    paste_delay_ms: u64,
    paste_delay_after_ms: u64,
    handling: ClipboardHandling,
    guard: &PasteGuard,
) -> Result<(), String> {
    let started = Instant::now();
    let snapshot = ClipboardSnapshot::capture()?;
    guard.check()?;
    let count = publish_text(text, Some(&snapshot))?;
    let published = Instant::now();
    let remaining = remaining_paste_delay(paste_delay_ms, published.elapsed());
    if !remaining.is_zero() {
        std::thread::sleep(remaining);
    }

    // Capture key injection errors so clipboard policy is applied before
    // propagating them to the caller.
    let paste_result = (|| -> Result<Instant, String> {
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
    let result =
        finish_clipboard_paste(
            paste_result,
            paste_delay_after_ms,
            handling,
            || match snapshot.restore(count) {
                Ok(()) => restored_clipboard = true,
                Err(error) => log::warn!("Clipboard restoration skipped: {error}"),
            },
        );
    if restored_clipboard {
        crate::dictation_perf::record("clipboard_restore", dispatch_finished.elapsed());
        log::debug!(
            "[clipboard-paste] restoration finished {:?} after dispatch",
            dispatch_finished.elapsed()
        );
    }

    result
}

/// Pastes text by invoking an external script.
/// The script receives the text to paste as a single argument.
fn paste_via_external_script(text: &str, script_path: &str) -> Result<(), String> {
    info!("Pasting via external script: {}", script_path);

    // A child process inheriting captured stdio would delay completion.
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
fn paste_direct(text: &str, app_handle: &Backend, guard: &PasteGuard) -> Result<(), String> {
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
    app_handle: Backend,
    settings: &AppSettings,
    guard: &PasteGuard,
    selected_text: Option<&str>,
) -> Result<PasteOutcome, String> {
    let result = guard.check().and_then(|()| {
        if let Some(selected) = selected_text.filter(|_| sends_keys(settings.paste_method)) {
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
        paste_as_configured(&text, &app_handle, settings, guard)
    });
    match result {
        Err(error) if error == INACTIVE_PASTE => Ok(PasteOutcome::Inactive),
        Err(error) if error == UNVERIFIED_TARGET => {
            if !(guard.is_active)() {
                return Ok(PasteOutcome::Inactive);
            }
            write_text_to_clipboard(&text)?;
            Ok(PasteOutcome::CopiedForManualPaste)
        }
        result => result.map(|()| PasteOutcome::Pasted),
    }
}

pub(crate) fn copy_dictation_for_manual_paste(
    _app: &Backend,
    text: &str,
    is_current: impl FnOnce() -> bool,
) -> Result<bool, String> {
    with_paste_lock(|| {
        if !is_current() {
            return Ok(false);
        }
        write_text_to_clipboard(text)?;
        Ok(true)
    })
}

pub(crate) fn submit_dictation(
    app: &Backend,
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
    app_handle: &Backend,
    settings: &AppSettings,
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

    let paste_result = (|| -> Result<bool, String> {
        match paste_method {
            PasteMethod::None => {
                info!("PasteMethod::None selected - skipping paste action");
            }
            PasteMethod::Direct => {
                paste_direct(text, app_handle, guard)?;
                guard.record_dispatch(Instant::now());
            }
            PasteMethod::CtrlV | PasteMethod::CtrlShiftV | PasteMethod::ShiftInsert => {
                // Debug-gated receipt-sequenced paste (#502): restore the clipboard
                // after the target actually reads the transcript, not on a timer.
                // On success it fully handles the paste (including auto-submit and
                // clipboard handling) asynchronously; on failure fall through to
                // the legacy path untouched.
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
                let keep_text = copy_after && !settings.auto_submit;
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
                if let Err(copy_error) = write_text_to_clipboard(text) {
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
        write_text_to_clipboard(text)?;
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
