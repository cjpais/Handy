//! A shell verb on each supported extension, per user (HKCU), so it needs no
//! admin rights. `SystemFileAssociations` adds a menu entry without touching
//! which app opens the file. Windows 10 shows it in the main menu, Windows 11
//! under "Show more options".
//!
//! `nsis/installer.nsi` writes the same keys on install and removes them on
//! uninstall; keep the two in step.

use super::EXTENSIONS;
use anyhow::{Context, Result};
use std::io;
use winreg::enums::HKEY_CURRENT_USER;
use winreg::RegKey;

const VERB: &str = "HandyTranscribe";

fn verb_key(ext: &str) -> String {
    format!(r"Software\Classes\SystemFileAssociations\.{ext}\shell\{VERB}")
}

pub fn register(label: &str) -> Result<()> {
    let exe = std::env::current_exe().context("Failed to find Handy's executable")?;
    let exe = exe.display().to_string();
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    for ext in EXTENSIONS {
        let path = verb_key(ext);
        let (verb, _) = hkcu
            .create_subkey(&path)
            .with_context(|| format!("Failed to create HKCU\\{path}"))?;
        verb.set_value("MUIVerb", &label)?;
        verb.set_value("Icon", &format!("\"{exe}\",0"))?;
        // Explorer runs the verb once per file either way; the default model
        // hides it when more than 15 files are selected.
        verb.set_value("MultiSelectModel", &"Player")?;
        let (command, _) = verb.create_subkey("command")?;
        command.set_value("", &format!("\"{exe}\" {} \"%1\"", super::ARGS))?;
    }
    notify_shell();
    Ok(())
}

pub fn unregister() -> Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    for ext in EXTENSIONS {
        let path = verb_key(ext);
        match hkcu.delete_subkey_all(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                return Err(e).with_context(|| format!("Failed to remove HKCU\\{path}"));
            }
            _ => {}
        }
    }
    notify_shell();
    Ok(())
}

/// Makes Explorer pick up the change without a restart.
fn notify_shell() {
    use windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
    // SAFETY: SHCNE_ASSOCCHANGED takes no items.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}
