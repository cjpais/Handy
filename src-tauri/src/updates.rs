//! Installing an update of Handy itself. The updater plugin finds, downloads
//! and verifies every update, and installs all but two kinds of package:
//!
//! - rpm: the plugin runs `rpm -U`, and RPM 6 (Fedora 45) refuses a package
//!   without a GPG signature from a key it knows.
//! - The Arch package, which the plugin doesn't know.

use serde::Serialize;
use specta::Type;
use tauri::ipc::Channel;
use tauri::{Manager, Webview};
use tauri_plugin_updater::Update;

/// Whether this is the Arch package. Its binary comes out of a deb, so
/// packaging/arch/PKGBUILD sets this while building to tell the two apart.
pub const PACMAN_BUILD: bool = match option_env!("HANDY_PACKAGE") {
    Some(package) => matches!(package.as_bytes(), b"pacman"),
    None => false,
};

#[derive(Debug, Clone, Serialize, Type)]
pub struct UpdateProgress {
    /// Bytes downloaded so far.
    downloaded: u64,
    /// The size of the download, when the server says.
    total: Option<u64>,
}

/// The `latest.json` entry this build updates from, when it isn't the one the
/// updater plugin picks.
#[tauri::command]
#[specta::specta]
pub fn update_target() -> Option<String> {
    PACMAN_BUILD.then(|| format!("linux-{}-pacman", std::env::consts::ARCH))
}

/// Downloads and installs an update the frontend found with the updater
/// plugin's `check`; `rid` is that update's resource id. False when the user
/// closed the password prompt.
#[tauri::command]
#[specta::specta]
pub async fn install_update(
    webview: Webview,
    rid: u32,
    on_progress: Channel<UpdateProgress>,
) -> Result<bool, String> {
    let update = webview
        .resources_table()
        .get::<Update>(rid)
        .map_err(|e| e.to_string())?;

    let mut downloaded = 0;
    // Checks the download against the updater's public key.
    let bytes = update
        .download(
            |chunk, total| {
                downloaded += chunk as u64;
                let _ = on_progress.send(UpdateProgress { downloaded, total });
            },
            || {},
        )
        .await
        .map_err(|e| e.to_string())?;

    let result = tauri::async_runtime::spawn_blocking(move || install(&update, &bytes))
        .await
        .map_err(|e| e.to_string())?;
    if let Err(e) = &result {
        log::error!("Failed to install the update: {e}");
    }
    result
}

fn install(update: &Update, bytes: &[u8]) -> Result<bool, String> {
    #[cfg(target_os = "linux")]
    if let Some(package) = linux::Package::of_this_build() {
        return package.install(bytes);
    }
    update.install(bytes).map_err(|e| e.to_string())?;
    Ok(true)
}

#[cfg(target_os = "linux")]
mod linux {
    use std::process::Command;
    use tauri::utils::config::BundleType;
    use tauri::utils::platform::bundle_type;

    /// The packages Handy installs itself.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Package {
        Rpm,
        Pacman,
    }

    impl Package {
        pub fn of_this_build() -> Option<Self> {
            if super::PACMAN_BUILD {
                return Some(Self::Pacman);
            }
            matches!(bundle_type(), Some(BundleType::Rpm)).then_some(Self::Rpm)
        }

        fn file_name(self) -> &'static str {
            match self {
                Self::Rpm => "handy.rpm",
                Self::Pacman => "handy.pkg.tar.zst",
            }
        }

        fn command(self) -> &'static [&'static str] {
            match self {
                // The updater has already checked the download's signature, so
                // rpm doesn't need one of its own. It still checks digests.
                Self::Rpm => &["rpm", "-U", "--nosignature"],
                Self::Pacman => &["pacman", "-U", "--noconfirm"],
            }
        }

        /// Installs the package as root, after asking for the password. False
        /// when the user closed the prompt.
        pub fn install(self, bytes: &[u8]) -> Result<bool, String> {
            // Only this user can write here, and it's gone when this returns.
            let dir = tempfile::Builder::new()
                .prefix("handy-update")
                .tempdir()
                .map_err(|e| e.to_string())?;
            let path = dir.path().join(self.file_name());
            std::fs::write(&path, bytes).map_err(|e| e.to_string())?;

            let output = Command::new("pkexec")
                .args(self.command())
                .arg(&path)
                .output()
                .map_err(|e| format!("pkexec: {e}"))?;
            outcome(
                output.status.code(),
                &String::from_utf8_lossy(&output.stderr),
            )
        }
    }

    /// pkexec exits with the command's own code, or with 126 when the user
    /// closed the prompt.
    fn outcome(code: Option<i32>, stderr: &str) -> Result<bool, String> {
        match code {
            Some(0) => Ok(true),
            Some(126) => Ok(false),
            _ => {
                let stderr = stderr.trim();
                Err(if stderr.is_empty() {
                    format!("The installer failed (exit code {code:?})")
                } else {
                    stderr.to_string()
                })
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn outcome_tells_a_closed_prompt_from_a_failure() {
            assert_eq!(outcome(Some(0), "warning: noise"), Ok(true));
            assert_eq!(outcome(Some(126), "Request dismissed"), Ok(false));
            assert_eq!(
                outcome(Some(1), "does not verify\n"),
                Err("does not verify".into())
            );
            assert!(outcome(None, "").is_err());
        }
    }
}
