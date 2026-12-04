//! A Quick Action (an Automator service) in `~/Library/Services`, shown in
//! Finder under Quick Actions for audio and video files.
//!
//! The workflow runs `handy --from-context-menu --transcribe <files>` in the
//! background, so Automator never waits on it. In an app bundle, when Handy
//! isn't running, it starts the app with `open -a … --args` instead: macOS
//! then launches Handy as itself, rather than as a child of Automator that
//! would be refused Handy's permissions (microphone, accessibility).

use anyhow::{anyhow, Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::ARGS;

// The Info.plist keys match what Automator writes for a Quick Action: an
// icon, and no app restriction.

/// Fixed, so a language change rewrites the same workflow. Finder shows the
/// translated `NSMenuItem` title, not this name.
const WORKFLOW_NAME: &str = "Extract text with Handy.workflow";

fn workflow_dir() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").ok_or_else(|| anyhow!("HOME is not set"))?;
    Ok(Path::new(&home)
        .join("Library/Services")
        .join(WORKFLOW_NAME))
}

pub fn register(label: &str) -> Result<()> {
    let exe = std::env::current_exe().context("Failed to find Handy's executable")?;
    write_workflow(&workflow_dir()?, label, &command(&exe))?;
    refresh_services();
    Ok(())
}

fn write_workflow(dir: &Path, label: &str, command: &str) -> Result<()> {
    let contents = dir.join("Contents");
    fs::create_dir_all(&contents)
        .with_context(|| format!("Failed to create {}", contents.display()))?;
    fs::write(contents.join("Info.plist"), info_plist(label))?;
    fs::write(contents.join("document.wflow"), document(command))?;
    Ok(())
}

pub fn unregister() -> Result<()> {
    let dir = workflow_dir()?;
    if dir.exists() {
        fs::remove_dir_all(&dir).with_context(|| format!("Failed to remove {}", dir.display()))?;
        refresh_services();
    }
    Ok(())
}

/// The shell command the workflow runs, with the selected files as `"$@"`.
fn command(exe: &Path) -> String {
    match exe
        .ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
    {
        Some(bundle) => {
            let name = exe.file_name().map(Path::new).unwrap_or(exe);
            format!(
                "if pgrep -qx {name}; then {run} else open -a {bundle} --args {ARGS} \"$@\"; fi",
                name = shell_quote(name),
                run = background(exe),
                bundle = shell_quote(bundle),
            )
        }
        None => background(exe),
    }
}

/// Hands the files to Handy (a running one forwards them and exits).
fn background(exe: &Path) -> String {
    format!("nohup {} {ARGS} \"$@\" >/dev/null 2>&1 &", shell_quote(exe))
}

/// Makes Finder pick up the change without logging out.
fn refresh_services() {
    if let Err(e) = Command::new("/System/Library/CoreServices/pbs")
        .arg("-update")
        .status()
    {
        log::debug!("pbs -update failed: {e}");
    }
}

fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"))
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn info_plist(label: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>NSServices</key>
	<array>
		<dict>
			<key>NSBackgroundColorName</key>
			<string>background</string>
			<key>NSIconName</key>
			<string>NSActionTemplate</string>
			<key>NSMenuItem</key>
			<dict>
				<key>default</key>
				<string>{label}</string>
			</dict>
			<key>NSMessage</key>
			<string>runWorkflowAsService</string>
			<key>NSSendFileTypes</key>
			<array>
				<string>public.audio</string>
				<string>public.movie</string>
			</array>
		</dict>
	</array>
</dict>
</plist>
"#,
        label = xml_escape(label)
    )
}

/// An Automator "Run Shell Script" action that gets the files as arguments.
fn document(command: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>AMApplicationBuild</key>
	<string>523</string>
	<key>AMApplicationVersion</key>
	<string>2.10</string>
	<key>AMDocumentVersion</key>
	<string>2</string>
	<key>actions</key>
	<array>
		<dict>
			<key>action</key>
			<dict>
				<key>AMAccepts</key>
				<dict>
					<key>Container</key>
					<string>List</string>
					<key>Optional</key>
					<true/>
					<key>Types</key>
					<array>
						<string>com.apple.cocoa.string</string>
					</array>
				</dict>
				<key>AMActionVersion</key>
				<string>2.0.3</string>
				<key>AMApplication</key>
				<array>
					<string>Automator</string>
				</array>
				<key>AMParameterProperties</key>
				<dict>
					<key>COMMAND_STRING</key>
					<dict/>
					<key>CheckedForUserDefaultShell</key>
					<dict/>
					<key>inputMethod</key>
					<dict/>
					<key>shell</key>
					<dict/>
					<key>source</key>
					<dict/>
				</dict>
				<key>AMProvides</key>
				<dict>
					<key>Container</key>
					<string>List</string>
					<key>Types</key>
					<array>
						<string>com.apple.cocoa.string</string>
					</array>
				</dict>
				<key>ActionBundlePath</key>
				<string>/System/Library/Automator/Run Shell Script.action</string>
				<key>ActionName</key>
				<string>Run Shell Script</string>
				<key>ActionParameters</key>
				<dict>
					<key>COMMAND_STRING</key>
					<string>{command}</string>
					<key>CheckedForUserDefaultShell</key>
					<true/>
					<key>inputMethod</key>
					<integer>1</integer>
					<key>shell</key>
					<string>/bin/sh</string>
					<key>source</key>
					<string></string>
				</dict>
				<key>BundleIdentifier</key>
				<string>com.apple.RunShellScript</string>
				<key>CFBundleVersion</key>
				<string>2.0.3</string>
				<key>CanShowSelectedItemsWhenRun</key>
				<false/>
				<key>CanShowWhenRun</key>
				<true/>
				<key>Category</key>
				<array>
					<string>AMCategoryUtilities</string>
				</array>
				<key>Class Name</key>
				<string>RunShellScriptAction</string>
				<key>InputUUID</key>
				<string>3B9B6E4C-6F0B-4C55-9C3E-5A1D2B7E8F01</string>
				<key>Keywords</key>
				<array>
					<string>Shell</string>
					<string>Script</string>
				</array>
				<key>OutputUUID</key>
				<string>3B9B6E4C-6F0B-4C55-9C3E-5A1D2B7E8F02</string>
				<key>UUID</key>
				<string>3B9B6E4C-6F0B-4C55-9C3E-5A1D2B7E8F03</string>
				<key>UnlocalizedApplications</key>
				<array>
					<string>Automator</string>
				</array>
				<key>isViewVisible</key>
				<integer>1</integer>
			</dict>
			<key>isViewVisible</key>
			<integer>1</integer>
		</dict>
	</array>
	<key>connectors</key>
	<dict/>
	<key>workflowMetaData</key>
	<dict>
		<key>inputTypeIdentifier</key>
		<string>com.apple.Automator.fileSystemObject</string>
		<key>outputTypeIdentifier</key>
		<string>com.apple.Automator.nothing</string>
		<key>presentationMode</key>
		<integer>15</integer>
		<key>processesInput</key>
		<integer>0</integer>
		<key>serviceInputTypeIdentifier</key>
		<string>com.apple.Automator.fileSystemObject</string>
		<key>serviceOutputTypeIdentifier</key>
		<string>com.apple.Automator.nothing</string>
		<key>serviceProcessesInput</key>
		<integer>0</integer>
		<key>systemImageName</key>
		<string>NSActionTemplate</string>
		<key>useAutomaticInputType</key>
		<integer>0</integer>
		<key>workflowTypeIdentifier</key>
		<string>com.apple.Automator.servicesMenu</string>
	</dict>
</dict>
</plist>
"#,
        command = xml_escape(command)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundles_start_with_open_a_when_not_running() {
        let exe = Path::new("/Applications/Handy.app/Contents/MacOS/handy");
        assert_eq!(
            command(exe),
            r#"if pgrep -qx 'handy'; then nohup '/Applications/Handy.app/Contents/MacOS/handy' --from-context-menu --transcribe "$@" >/dev/null 2>&1 & else open -a '/Applications/Handy.app' --args --from-context-menu --transcribe "$@"; fi"#
        );
    }

    #[test]
    fn runs_dev_builds_in_the_background() {
        let exe = Path::new("/Users/me/it's/target/debug/handy");
        assert_eq!(
            command(exe),
            r#"nohup '/Users/me/it'\''s/target/debug/handy' --from-context-menu --transcribe "$@" >/dev/null 2>&1 &"#
        );
    }

    /// The files must be property lists macOS accepts, or Finder silently
    /// drops the Quick Action.
    #[test]
    fn writes_valid_property_lists() {
        let dir = std::env::temp_dir().join(format!("handy-workflow-{}", std::process::id()));
        write_workflow(&dir, "Extract & <test>", r#"echo "$@""#).unwrap();
        for file in ["Info.plist", "document.wflow"] {
            let status = Command::new("plutil")
                .arg("-lint")
                .arg(dir.join("Contents").join(file))
                .status()
                .unwrap();
            assert!(status.success(), "{file} isn't a valid plist");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn escapes_labels_and_commands() {
        assert!(info_plist("A & <B>").contains("<string>A &amp; &lt;B&gt;</string>"));
        assert!(
            document(r#"open -a 'x' "$@""#).contains("<string>open -a 'x' &quot;$@&quot;</string>")
        );
    }
}
