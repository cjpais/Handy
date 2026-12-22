//! Whether macOS lets Handy see its shortcut in every app and paste into them.
//!
//! From macOS 27.3 the user grants this under System & App Protection Override,
//! for everything (Override System Protections) or for chosen apps only. With
//! chosen apps `AXIsProcessTrusted()` still says yes, but the event tap gets no
//! keys and sent keystrokes are dropped, so Handy counts that as [`Limited`].
//!
//! [`Limited`]: InputAccess::Limited

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::AppHandle;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum InputAccess {
    /// Handy can use any shortcut and paste into any app. Always, off macOS.
    Full,
    /// Only for apps the user chose, which isn't enough for either.
    Limited,
    None,
}

/// Asks macOS each time, so a grant shows up while Handy runs.
pub fn current() -> InputAccess {
    imp::current()
}

pub fn is_full() -> bool {
    current() == InputAccess::Full
}

#[tauri::command]
#[specta::specta]
pub fn get_input_access() -> InputAccess {
    current()
}

/// Whether macOS grants this under System & App Protection Override (27.3 and
/// later). There apps can't prompt for it: the user adds Handy with + in that
/// list and picks Override System Protections.
#[tauri::command]
#[specta::specta]
pub fn uses_protection_override() -> bool {
    imp::uses_protection_override()
}

/// Open System Settings where the user allows this. macOS shows its own prompt
/// only sometimes before 27.3, and never from then on.
#[tauri::command]
#[specta::specta]
pub fn open_accessibility_settings() -> Result<(), String> {
    imp::open_settings()
}

/// Keeps the main window above System Settings, at the screen's left edge,
/// while it shows the setup steps. Ending it puts the window back in front.
#[tauri::command]
#[specta::specta]
pub fn float_setup_window(app: AppHandle, floating: bool) -> Result<(), String> {
    imp::float_setup_window(&app, floating)
}

/// `all_apps` is `None` before macOS 27.3, where trust has no limited form.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn classify(trusted: bool, all_apps: Option<bool>) -> InputAccess {
    match (trusted, all_apps) {
        (false, _) => InputAccess::None,
        (true, Some(false)) => InputAccess::Limited,
        (true, _) => InputAccess::Full,
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{classify, InputAccess};
    use log::info;
    use std::ffi::{c_char, c_void, CStr};
    use std::sync::{Mutex, OnceLock, PoisonError};
    use tauri::{AppHandle, Manager, PhysicalPosition};

    type CfRef = *const c_void;

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrusted() -> u8;
        fn AXIsProcessTrustedWithOptions(options: CfRef) -> u8;
        static kAXTrustedCheckOptionPrompt: CfRef;
        fn CGRequestPostEventAccess() -> bool;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFDictionaryCreate(
            allocator: CfRef,
            keys: *const CfRef,
            values: *const CfRef,
            count: isize,
            key_callbacks: CfRef,
            value_callbacks: CfRef,
        ) -> CfRef;
        fn CFRelease(value: CfRef);
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
        static kCFBooleanTrue: CfRef;
    }

    extern "C" {
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }

    /// Search every image the process has loaded.
    const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;

    fn is_trusted_with(key: CfRef, value: CfRef) -> bool {
        // SAFETY: both are CF objects the frameworks never release, and the
        // dictionary is released once, after its only use.
        unsafe {
            let options = CFDictionaryCreate(
                std::ptr::null(),
                &key,
                &value,
                1,
                std::ptr::addr_of!(kCFTypeDictionaryKeyCallBacks),
                std::ptr::addr_of!(kCFTypeDictionaryValueCallBacks),
            );
            if options.is_null() {
                return false;
            }
            let trusted = AXIsProcessTrustedWithOptions(options) != 0;
            CFRelease(options);
            trusted
        }
    }

    /// The option and value that ask about every app. New in macOS 27.3, so
    /// they're looked up: older systems lack them, and older SDKs can't link.
    fn all_apps_option() -> Option<(CfRef, CfRef)> {
        fn constant(name: &CStr) -> Option<usize> {
            // SAFETY: the symbol, if there, is a global CFStringRef.
            unsafe {
                let symbol = dlsym(RTLD_DEFAULT, name.as_ptr()) as *const CfRef;
                (!symbol.is_null())
                    .then(|| *symbol as usize)
                    .filter(|value| *value != 0)
            }
        }
        static OPTION: OnceLock<Option<(usize, usize)>> = OnceLock::new();
        OPTION
            .get_or_init(|| {
                Some((
                    constant(c"kAXTrustedCheckOptionTargetBundleIdentifier")?,
                    constant(c"kAXTrustedCheckTargetAllApplications")?,
                ))
            })
            .map(|(key, value)| (key as CfRef, value as CfRef))
    }

    pub fn current() -> InputAccess {
        // SAFETY: takes nothing and only reads this process's trust.
        let trusted = unsafe { AXIsProcessTrusted() } != 0;
        let all_apps = trusted
            .then(all_apps_option)
            .flatten()
            .map(|(key, value)| is_trusted_with(key, value));
        classify(trusted, all_apps)
    }

    pub fn uses_protection_override() -> bool {
        use objc2_foundation::{NSOperatingSystemVersion, NSProcessInfo};
        NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(NSOperatingSystemVersion {
            majorVersion: 27,
            minorVersion: 3,
            patchVersion: 0,
        })
    }

    pub fn open_settings() -> Result<(), String> {
        if uses_protection_override() && current() == InputAccess::None {
            // No prompt appears, but it lists Handy under Recently Requested in
            // the pane's + menu.
            // SAFETY: the prompt option is a framework constant.
            unsafe {
                is_trusted_with(kAXTrustedCheckOptionPrompt, kCFBooleanTrue);
                CGRequestPostEventAccess();
            }
            info!("Requested System & App Protection Override");
        }
        // On macOS 27.3 and later this opens System & App Protection Override.
        std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Failed to open macOS accessibility settings: {e}"))
    }

    /// Where the window was before it floated; `None` when it isn't floating.
    static BEFORE_FLOATING: Mutex<Option<PhysicalPosition<i32>>> = Mutex::new(None);

    pub fn float_setup_window(app: &AppHandle, floating: bool) -> Result<(), String> {
        let window = app
            .get_webview_window("main")
            .ok_or("Main window not found")?;
        let fail = |e: tauri::Error| format!("Failed to float the setup window: {e}");
        let mut before = BEFORE_FLOATING
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if floating {
            if before.is_some() {
                return Ok(());
            }
            let position = window.outer_position().map_err(fail)?;
            window.set_always_on_top(true).map_err(fail)?;
            *before = Some(position);
            if let Some(monitor) = window.current_monitor().map_err(fail)? {
                window
                    .set_position(PhysicalPosition::new(monitor.position().x, position.y))
                    .map_err(fail)?;
            }
        } else if let Some(position) = before.take() {
            window.set_always_on_top(false).map_err(fail)?;
            window.set_position(position).map_err(fail)?;
            window.set_focus().map_err(fail)?;
        }
        Ok(())
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::InputAccess;
    use tauri::AppHandle;

    pub fn current() -> InputAccess {
        InputAccess::Full
    }

    pub fn uses_protection_override() -> bool {
        false
    }

    pub fn open_settings() -> Result<(), String> {
        Err("Opening accessibility settings is only supported on macOS".to_string())
    }

    pub fn float_setup_window(_app: &AppHandle, _floating: bool) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chosen_apps_do_not_count_as_access() {
        assert_eq!(classify(true, Some(false)), InputAccess::Limited);
        assert_eq!(classify(true, Some(true)), InputAccess::Full);
        assert_eq!(classify(false, Some(false)), InputAccess::None);
    }

    #[test]
    fn trust_alone_is_enough_before_27_3() {
        assert_eq!(classify(true, None), InputAccess::Full);
        assert_eq!(classify(false, None), InputAccess::None);
    }
}
