//! Register the main app bundle under Open at Login on macOS 13+.
use crate::runtime::Backend;
use std::path::{Path, PathBuf};

use objc2::runtime::AnyClass;
use objc2_service_management::{SMAppService, SMAppServiceStatus};
pub fn apply_autostart(app: &Backend, enabled: bool) {
    if !login_item_api_available() {
        log::warn!("Login items require macOS 13 or later");
        return;
    }
    if let Ok(home) = app.path().home_dir() {
        remove_launch_agent_file(&plugin_launch_agent_path(&home, "Handy"));
    }
    set_login_item(enabled);
}

/// `SMAppService` requires macOS 13. The ServiceManagement framework is
/// linked unconditionally (it has existed since 10.6), so looking up the
/// class doubles as the OS version check: present exactly when the API is
/// usable.
fn login_item_api_available() -> bool {
    AnyClass::get(c"SMAppService").is_some()
}

/// Register or unregister the app as a login item, skipping the call when
/// the service is already in the requested state (unregistering a
/// never-registered service returns an error on every launch otherwise).
fn set_login_item(enabled: bool) {
    let service = unsafe { SMAppService::mainAppService() };
    let status = unsafe { service.status() };

    if enabled {
        if status == SMAppServiceStatus::Enabled {
            return;
        }
        match unsafe { service.registerAndReturnError() } {
            Ok(()) => log::info!("Registered login item via SMAppService"),
            // Fails in dev (no signed app bundle) and when the user has
            // switched the item off in System Settings, which apps are
            // not allowed to override.
            Err(e) => log::warn!("Failed to register login item: {}", e),
        }
    } else {
        if status == SMAppServiceStatus::NotRegistered || status == SMAppServiceStatus::NotFound {
            return;
        }
        match unsafe { service.unregisterAndReturnError() } {
            Ok(()) => log::info!("Unregistered login item via SMAppService"),
            Err(e) => log::warn!("Failed to unregister login item: {}", e),
        }
    }
}

/// Path of the plist the auto-launch crate writes:
/// `~/Library/LaunchAgents/{app name}.plist`.
fn plugin_launch_agent_path(home: &Path, app_name: &str) -> PathBuf {
    home.join("Library")
        .join("LaunchAgents")
        .join(format!("{}.plist", app_name))
}

fn remove_launch_agent_file(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => log::info!("Removed legacy autostart launch agent {:?}", path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => log::warn!("Failed to remove legacy launch agent {:?}: {}", path, e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Validates the assumption `login_item_api_available` rests on: the
    /// ServiceManagement framework is linked into the binary, so the
    /// class lookup finds `SMAppService` whenever the host is macOS 13+
    /// (which anything able to build this crate is).
    #[test]
    fn sm_app_service_class_resolves() {
        assert!(login_item_api_available());
    }

    #[test]
    fn launch_agent_path_matches_auto_launch_crate() {
        let path = plugin_launch_agent_path(Path::new("/Users/someone"), "Handy");
        assert_eq!(
            path,
            Path::new("/Users/someone/Library/LaunchAgents/Handy.plist")
        );
    }

    #[test]
    fn removes_existing_launch_agent() {
        let dir = tempfile::tempdir().unwrap();
        let plist = dir.path().join("Handy.plist");
        std::fs::write(&plist, "<plist/>").unwrap();

        remove_launch_agent_file(&plist);
        assert!(!plist.exists());
    }

    #[test]
    fn missing_launch_agent_is_a_no_op() {
        let dir = tempfile::tempdir().unwrap();
        remove_launch_agent_file(&dir.path().join("Handy.plist"));
    }
}
