//! Right-click entries for the common Linux file managers. There's no shared
//! standard, so each gets its own file, written only when the file manager is
//! on `PATH`; [`unregister`] removes all of them regardless.
//!
//! | File manager | Entry                                                  |
//! | ------------ | ------------------------------------------------------ |
//! | GNOME Files  | `$XDG_DATA_HOME/nautilus/scripts/<label>` (Scripts)     |
//! | Dolphin      | `$XDG_DATA_HOME/kio/servicemenus/handy-transcribe.desktop` |
//! | Nemo         | `$XDG_DATA_HOME/nemo/actions/handy-transcribe.nemo_action` |
//! | Thunar       | one `<action>` in `$XDG_CONFIG_HOME/Thunar/uca.xml`     |
//!
//! Each runs `handy --from-context-menu --transcribe <files>`. An AppImage points at the
//! `.AppImage` file: its `current_exe()` is a mount that's gone after exit.

// Compiled into macOS test builds too, so its tests run there.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use anyhow::{anyhow, bail, Context, Result};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Names Handy's own files and Thunar action.
const ID: &str = "handy-transcribe";
/// Marks the GNOME Files script, whose name is the (translated) label, so an
/// old one is found after a language change.
const MARKER: &str = "# Added by Handy: Settings > Advanced > Show in Right-Click Menu";
const MIME_TYPES: &str = "audio/*;video/*;";
const ICON: &str = "handy";

/// Where the entries live, from the XDG base directories.
struct Dirs {
    data: PathBuf,
    config: PathBuf,
    /// System config dirs, for Thunar's default `uca.xml`.
    system_config: Vec<PathBuf>,
}

impl Dirs {
    fn from_env() -> Result<Self> {
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| anyhow!("HOME is not set"))?;
        let xdg = |var: &str, fallback: &str| {
            std::env::var_os(var)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(fallback))
        };
        let system_config = std::env::var("XDG_CONFIG_DIRS")
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "/etc/xdg".into())
            .split(':')
            .map(PathBuf::from)
            .collect();
        Ok(Self {
            data: xdg("XDG_DATA_HOME", ".local/share"),
            config: xdg("XDG_CONFIG_HOME", ".config"),
            system_config,
        })
    }

    fn nautilus_scripts(&self) -> PathBuf {
        self.data.join("nautilus/scripts")
    }
    fn dolphin_menu(&self) -> PathBuf {
        self.data.join(format!("kio/servicemenus/{ID}.desktop"))
    }
    fn nemo_action(&self) -> PathBuf {
        self.data.join(format!("nemo/actions/{ID}.nemo_action"))
    }
    fn thunar_actions(&self) -> PathBuf {
        self.config.join("Thunar/uca.xml")
    }
}

pub fn register(label: &str) -> Result<()> {
    let exe = handy_executable()?;
    let dirs = Dirs::from_env()?;
    let mut failed = Vec::new();
    let mut run = |name: &str, step: Result<()>| {
        if let Err(e) = step {
            failed.push(format!("{name}: {e:#}"));
        }
    };
    if on_path("nautilus") {
        run("GNOME Files", write_nautilus(&dirs, label, &exe));
    }
    if on_path("dolphin") {
        run(
            "Dolphin",
            write_file(&dirs.dolphin_menu(), &dolphin_menu(label, &exe), true),
        );
    }
    if on_path("nemo") {
        run(
            "Nemo",
            write_file(&dirs.nemo_action(), &nemo_action(label, &exe), false),
        );
    }
    if on_path("thunar") {
        run("Thunar", write_thunar(&dirs, label, &exe));
    }
    finish(failed)
}

pub fn unregister() -> Result<()> {
    let dirs = Dirs::from_env()?;
    let mut failed = Vec::new();
    let mut run = |name: &str, step: Result<()>| {
        if let Err(e) = step {
            failed.push(format!("{name}: {e:#}"));
        }
    };
    run("GNOME Files", remove_nautilus(&dirs));
    run("Dolphin", remove_file(&dirs.dolphin_menu()));
    run("Nemo", remove_file(&dirs.nemo_action()));
    run("Thunar", remove_thunar(&dirs));
    finish(failed)
}

fn finish(failed: Vec<String>) -> Result<()> {
    if failed.is_empty() {
        Ok(())
    } else {
        Err(anyhow!(failed.join("; ")))
    }
}

/// The `.AppImage` file when running from one, else this binary.
fn handy_executable() -> Result<PathBuf> {
    if let Some(appimage) = std::env::var_os("APPIMAGE").filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(appimage));
    }
    std::env::current_exe().context("Failed to find Handy's executable")
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

fn write_file(path: &Path, contents: &str, executable: bool) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("Failed to create {}", dir.display()))?;
    }
    fs::write(path, contents).with_context(|| format!("Failed to write {}", path.display()))?;
    if executable {
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
            .with_context(|| format!("Failed to make {} executable", path.display()))?;
    }
    Ok(())
}

fn remove_file(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("Failed to remove {}", path.display()))
        }
        _ => Ok(()),
    }
}

// --- GNOME Files ---------------------------------------------------------

fn write_nautilus(dirs: &Dirs, label: &str, exe: &Path) -> Result<()> {
    remove_nautilus(dirs)?;
    // The file name is the menu label; `/` can't be in one.
    let path = dirs.nautilus_scripts().join(label.replace('/', "-"));
    write_file(&path, &nautilus_script(exe), true)
}

/// Removes every script carrying [`MARKER`], whatever its (old) label.
fn remove_nautilus(dirs: &Dirs) -> Result<()> {
    let Ok(entries) = fs::read_dir(dirs.nautilus_scripts()) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let ours = path.is_file()
            && fs::read_to_string(&path).is_ok_and(|text| text.lines().nth(1) == Some(MARKER));
        if ours {
            remove_file(&path)?;
        }
    }
    Ok(())
}

/// Prefers the absolute paths Nautilus puts in the environment, so search
/// results from other folders work; falls back to the arguments, which are
/// relative to the folder Nautilus runs the script in.
fn nautilus_script(exe: &Path) -> String {
    format!(
        r#"#!/bin/sh
{MARKER}
if [ -n "$NAUTILUS_SCRIPT_SELECTED_FILE_PATHS" ]; then
  IFS='
'
  set -f
  set -- $NAUTILUS_SCRIPT_SELECTED_FILE_PATHS
fi
exec {exe} {args} "$@"
"#,
        exe = shell_quote(exe),
        args = super::ARGS
    )
}

// --- Dolphin and Nemo ----------------------------------------------------

/// A KDE service menu. Plasma 6 (and KF 5.85+) reads it from
/// `kio/servicemenus` and requires it to be executable.
fn dolphin_menu(label: &str, exe: &Path) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Service\n\
         MimeType={MIME_TYPES}\n\
         Actions=transcribe;\n\
         X-KDE-ServiceTypes=KonqPopupMenu/Plugin\n\
         X-KDE-Priority=TopLevel\n\
         \n\
         [Desktop Action transcribe]\n\
         Name={name}\n\
         Icon={ICON}\n\
         Exec={exe} {args} %F\n",
        name = desktop_string(label),
        exe = desktop_exec_arg(exe),
        args = super::ARGS
    )
}

fn nemo_action(label: &str, exe: &Path) -> String {
    format!(
        "[Nemo Action]\n\
         Name={name}\n\
         Comment={name}\n\
         Exec={exe} {args} %F\n\
         Icon-Name={ICON}\n\
         Selection=notnone\n\
         Extensions=any;\n\
         Mimetypes={MIME_TYPES}\n",
        name = desktop_string(label),
        exe = desktop_exec_arg(exe),
        args = super::ARGS
    )
}

// --- Thunar --------------------------------------------------------------

fn write_thunar(dirs: &Dirs, label: &str, exe: &Path) -> Result<()> {
    let path = dirs.thunar_actions();
    // A user file replaces the system one, so start from the system one to
    // keep Thunar's default actions (such as "Open Terminal Here").
    let current = match fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => dirs
            .system_config
            .iter()
            .find_map(|dir| fs::read_to_string(dir.join("Thunar/uca.xml")).ok()),
        Err(e) => return Err(e).with_context(|| format!("Failed to read {}", path.display())),
    };
    let updated = thunar_with_action(current.as_deref(), &thunar_action(label, exe))?;
    write_file(&path, &updated, false)
}

fn remove_thunar(dirs: &Dirs) -> Result<()> {
    let path = dirs.thunar_actions();
    let Ok(current) = fs::read_to_string(&path) else {
        return Ok(());
    };
    let updated = thunar_without_action(&current);
    if updated != current {
        write_file(&path, &updated, false)?;
    }
    Ok(())
}

fn thunar_action(label: &str, exe: &Path) -> String {
    let name = xml_escape(label);
    let command = xml_escape(&format!("{} {} %F", shell_quote(exe), super::ARGS));
    format!(
        "<action>\n\
         \t<icon>{ICON}</icon>\n\
         \t<name>{name}</name>\n\
         \t<submenu></submenu>\n\
         \t<unique-id>{ID}</unique-id>\n\
         \t<command>{command}</command>\n\
         \t<description>{name}</description>\n\
         \t<range>*</range>\n\
         \t<patterns>*</patterns>\n\
         \t<audio-files/>\n\
         \t<video-files/>\n\
         </action>\n"
    )
}

/// `uca.xml` with Handy's action replaced by `action`, or a new file holding
/// only it. Fails rather than guess on a file it doesn't recognise.
fn thunar_with_action(current: Option<&str>, action: &str) -> Result<String> {
    let Some(current) = current.filter(|text| !text.trim().is_empty()) else {
        return Ok(format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<actions>\n{action}</actions>\n"
        ));
    };
    let current = thunar_without_action(current);
    if let Some(end) = current.rfind("</actions>") {
        return Ok(format!("{}{action}{}", &current[..end], &current[end..]));
    }
    if let Some(start) = current.find("<actions/>") {
        return Ok(format!(
            "{}<actions>\n{action}</actions>{}",
            &current[..start],
            &current[start + "<actions/>".len()..]
        ));
    }
    bail!("unrecognised uca.xml: no <actions> element")
}

/// `uca.xml` without Handy's action (and the line it was on).
fn thunar_without_action(current: &str) -> String {
    let id = format!("<unique-id>{ID}</unique-id>");
    let mut text = current.to_string();
    while let Some(at) = text.find(&id) {
        let (Some(start), Some(end)) = (
            text[..at].rfind("<action>"),
            text[at..]
                .find("</action>")
                .map(|i| at + i + "</action>".len()),
        ) else {
            break;
        };
        // Take the indentation before it and the newline after it too.
        let start = text[..start]
            .rfind('\n')
            .map(|i| i + 1)
            .filter(|&i| text[i..start].trim().is_empty())
            .unwrap_or(start);
        let end = if text[end..].starts_with('\n') {
            end + 1
        } else {
            end
        };
        text.replace_range(start..end, "");
    }
    text
}

// --- Quoting -------------------------------------------------------------

fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"))
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A desktop-entry string value: backslashes and line breaks escaped.
fn desktop_string(text: &str) -> String {
    text.replace('\\', r"\\")
        .replace('\n', r"\n")
        .replace('\t', r"\t")
}

/// One quoted `Exec` argument, per the Desktop Entry spec: quote it, escape
/// `"` `` ` `` `$` `\` inside, double `%` (field codes), then apply the string
/// escaping on top.
fn desktop_exec_arg(path: &Path) -> String {
    let mut quoted = String::from("\"");
    for c in path.to_string_lossy().chars() {
        match c {
            '"' | '`' | '$' | '\\' => {
                quoted.push('\\');
                quoted.push(c);
            }
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    desktop_string(&quoted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    const EXE: &str = "/home/me/Apps/Handy 1.AppImage";

    #[test]
    fn script_prefers_absolute_paths_and_quotes_the_exe() {
        let script = nautilus_script(Path::new("/opt/it's/handy"));
        assert!(script.starts_with(&format!("#!/bin/sh\n{MARKER}\n")));
        assert!(script.contains("set -- $NAUTILUS_SCRIPT_SELECTED_FILE_PATHS"));
        assert!(script
            .ends_with("exec '/opt/it'\\''s/handy' --from-context-menu --transcribe \"$@\"\n"));
    }

    #[test]
    fn desktop_entries_quote_exec_and_limit_to_media() {
        let dolphin = dolphin_menu("Extract text with Handy", Path::new(EXE));
        assert!(dolphin.contains("MimeType=audio/*;video/*;\n"));
        assert!(dolphin.contains(
            "Exec=\"/home/me/Apps/Handy 1.AppImage\" --from-context-menu --transcribe %F\n"
        ));
        let nemo = nemo_action("Extract text with Handy", Path::new(EXE));
        assert!(nemo.contains("Mimetypes=audio/*;video/*;\n"));
        assert!(nemo.contains("Selection=notnone\n"));
    }

    #[test]
    fn exec_arguments_escape_special_characters() {
        assert_eq!(
            desktop_exec_arg(Path::new(r#"/a "b"/$c/100%/d\e"#)),
            r#""/a \\"b\\"/\\$c/100%%/d\\\\e""#
        );
    }

    #[test]
    fn thunar_action_is_added_replaced_and_removed() {
        let stock = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<actions>\n<action>\n\t<name>Open Terminal Here</name>\n\t<unique-id>1</unique-id>\n</action>\n</actions>\n";
        let action = thunar_action("A & B", Path::new(EXE));
        assert!(action.contains("<name>A &amp; B</name>"));
        assert!(
            action.contains("<command>'/home/me/Apps/Handy 1.AppImage' --from-context-menu --transcribe %F</command>")
        );

        let added = thunar_with_action(Some(stock), &action).unwrap();
        assert!(added.contains("Open Terminal Here"));
        assert_eq!(
            added
                .matches("<unique-id>handy-transcribe</unique-id>")
                .count(),
            1
        );

        // Registering again replaces rather than duplicates.
        let again = thunar_with_action(Some(&added), &action).unwrap();
        assert_eq!(again, added);

        // Removing restores the file byte for byte.
        assert_eq!(thunar_without_action(&added), stock);
    }

    #[test]
    fn thunar_file_is_created_or_expanded_when_empty() {
        let action = thunar_action("X", Path::new(EXE));
        let created = thunar_with_action(None, &action).unwrap();
        assert!(created.starts_with("<?xml"));
        assert!(created.ends_with(&format!("<actions>\n{action}</actions>\n")));
        let expanded =
            thunar_with_action(Some("<?xml version=\"1.0\"?>\n<actions/>\n"), &action).unwrap();
        assert!(expanded.contains(&format!("<actions>\n{action}</actions>")));
        assert!(thunar_with_action(Some("not xml"), &action).is_err());
    }

    #[test]
    fn registers_and_removes_files_in_xdg_dirs() {
        let root = std::env::temp_dir().join(format!("handy-linux-menu-{}", std::process::id()));
        let dirs = Dirs {
            data: root.join("data"),
            config: root.join("config"),
            system_config: vec![root.join("etc")],
        };
        write_file(
            &root.join("etc/Thunar/uca.xml"),
            "<?xml version=\"1.0\"?>\n<actions>\n</actions>\n",
            false,
        )
        .unwrap();
        let exe = Path::new(EXE);

        write_nautilus(&dirs, "Old label", exe).unwrap();
        write_nautilus(&dirs, "New/label", exe).unwrap();
        let scripts: Vec<_> = fs::read_dir(dirs.nautilus_scripts())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(scripts, vec![OsString::from("New-label")]);
        let mode = fs::metadata(dirs.nautilus_scripts().join("New-label"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o755);

        write_thunar(&dirs, "Label", exe).unwrap();
        assert!(fs::read_to_string(dirs.thunar_actions())
            .unwrap()
            .contains(ID));

        remove_nautilus(&dirs).unwrap();
        remove_thunar(&dirs).unwrap();
        assert_eq!(fs::read_dir(dirs.nautilus_scripts()).unwrap().count(), 0);
        assert!(!fs::read_to_string(dirs.thunar_actions())
            .unwrap()
            .contains(ID));
        fs::remove_dir_all(&root).unwrap();
    }
}
