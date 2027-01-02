//! "Extract text with Handy" in the file manager's right-click menu.
//!
//! Each OS needs its own entry, but all of them run
//! `handy --from-context-menu --transcribe <files>`, which hands the files to
//! [`crate::file_intake`]. The marker tells it the files came from the menu,
//! so the "save a .txt next to the file" setting applies.
//!
//! Handy writes the entries itself (not only its installer), so they also work
//! for portable, MSI, AppImage and Nix installs. [`sync`] runs at startup and whenever the
//! setting or the app language changes: it rewrites the entry with the current
//! executable path and label, or removes it when the setting is off.

use tauri::AppHandle;

// Built into macOS test builds too, so its tests run there.
#[cfg(any(target_os = "linux", all(test, unix)))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(target_os = "windows")]
use windows as platform;

/// The extensions the built-in decoder reads. `nsis/installer.nsi` lists the
/// same ones, and `tauri.macos.conf.json` all but mkv: macOS declares no type
/// for it, and Tauri would claim it as MPEG-4.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub const EXTENSIONS: &[&str] = &[
    "mp3", "m4a", "aac", "wav", "flac", "ogg", "oga", "opus", "aif", "aiff", "mp4", "m4v", "mov",
    "webm", "mkv",
];

/// The arguments every entry passes before the files.
#[cfg_attr(
    not(any(target_os = "windows", target_os = "linux", test)),
    allow(dead_code)
)]
pub const ARGS: &str = "--from-context-menu --transcribe";

/// Adds or removes the entry to match the setting, with the current label.
pub fn sync(app: &AppHandle) {
    let settings = crate::settings::get_settings(app);
    let result = if settings.context_menu_enabled {
        let strings = crate::tray_i18n::get_tray_translations(Some(settings.app_language));
        platform::register(&strings.extract_text_with_handy)
    } else {
        platform::unregister()
    };
    if let Err(e) = result {
        log::warn!("Failed to update the context menu entry: {e:#}");
    }
}
