//! Resolve post-processing API keys via an optional shell command.
//!
//! Some providers — typically corporate LLM gateways — issue short-lived
//! tokens through a credential helper CLI. When a provider has an
//! `api_key_command` configured, Handy runs it before each request and uses
//! its trimmed stdout as the API key. The static key stored in settings
//! remains the fallback whenever the command is unset, fails, times out,
//! or prints nothing, so a broken helper degrades to the saved credential
//! instead of breaking post-processing entirely.

use std::process::Stdio;
use std::time::Duration;

use log::{debug, warn};
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::time::timeout;

/// How long a credential command may run before it is killed.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

/// Credential helpers only ever print a token; cap the output we read so a
/// runaway command (e.g. one that ignores its arguments and dumps a file)
/// cannot balloon memory or leak unrelated secrets into request headers.
const MAX_OUTPUT_BYTES: usize = 64 * 1024;

/// Resolve the API key for a provider.
///
/// `command` is the configured `api_key_command` (empty means unset).
/// `fallback` is the static API key from settings.
pub async fn resolve_api_key(command: &str, fallback: &str) -> String {
    resolve_api_key_within(command, fallback, COMMAND_TIMEOUT).await
}

pub(crate) async fn resolve_api_key_within(
    command: &str,
    fallback: &str,
    max_wait: Duration,
) -> String {
    let command = command.trim();
    if command.is_empty() {
        return fallback.to_string();
    }
    match run_command(command, max_wait).await {
        CommandOutcome::Token(token) => token,
        CommandOutcome::NoOutput => {
            debug!("API key command produced no output; falling back to the static API key");
            fallback.to_string()
        }
        CommandOutcome::Failed(reason) => {
            warn!(
                "API key command failed ({}); falling back to the static API key",
                reason
            );
            fallback.to_string()
        }
    }
}

enum CommandOutcome {
    /// Trimmed, non-empty stdout.
    Token(String),
    /// Command succeeded but printed nothing usable.
    NoOutput,
    /// Command failed, was killed, or timed out. Never carries the output.
    Failed(String),
}

async fn run_command(command: &str, max_wait: Duration) -> CommandOutcome {
    let mut child = match spawn_command(command) {
        Ok(child) => child,
        Err(e) => return CommandOutcome::Failed(format!("failed to spawn: {}", e)),
    };
    let mut stdout = child
        .stdout
        .take()
        .expect("stdout must be piped when spawning");
    // Read the output while the command runs, bounded both by size and by the
    // overall timeout. Reading stops at EOF (normal exit) or at the cap.
    let run = async {
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut oversize = false;
        loop {
            let n = stdout.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.len() > MAX_OUTPUT_BYTES {
                oversize = true;
                break;
            }
        }
        if oversize {
            // The child is likely blocked writing to a full pipe; kill the
            // group now instead of deadlocking on wait().
            kill_process_group(&mut child);
            let _ = child.wait().await;
            return Ok::<(Vec<u8>, Option<std::process::ExitStatus>), std::io::Error>((buf, None));
        }
        let status = child.wait().await?;
        Ok((buf, Some(status)))
    };
    // Bound the whole read + wait by the timeout so a command that keeps
    // stdout open but never exits cannot hold the request hostage.
    match timeout(max_wait, run).await {
        Ok(Ok((buf, status))) => {
            if status.is_none() {
                return CommandOutcome::Failed("output exceeded the size limit".to_string());
            }
            let status = status.expect("checked above");
            if !status.success() {
                return CommandOutcome::Failed("non-zero exit status".to_string());
            }
            let token = String::from_utf8_lossy(&buf).trim().to_string();
            if token.is_empty() {
                CommandOutcome::NoOutput
            } else {
                CommandOutcome::Token(token)
            }
        }
        Ok(Err(e)) => CommandOutcome::Failed(format!("failed to run: {}", e)),
        Err(_) => {
            // Timed out. Kill the whole process group (the shell plus any
            // helpers it spawned), then reap the direct child.
            kill_process_group(&mut child);
            let _ = child.wait().await;
            CommandOutcome::Failed("timed out".to_string())
        }
    }
}

/// Kill the command's whole process group. `kill_on_drop` only covers the
/// direct child, and dropping does not happen while we still hold it for
/// reaping, so timeouts and runaway output need an explicit group kill.
#[cfg(unix)]
fn kill_process_group(child: &mut Child) {
    if let Some(pid) = child.id() {
        // Negative pid targets the process group the child leads.
        unsafe {
            libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
        }
    }
}

#[cfg(windows)]
fn kill_process_group(child: &mut Child) {
    let _ = child.kill();
}

fn spawn_command(command: &str) -> std::io::Result<Child> {
    let mut cmd = Command::new(shell_path());
    cmd.arg(shell_flag()).arg(command);
    cmd.stdout(Stdio::piped())
        .stderr(Stdio::null())
        .stdin(Stdio::null());
    // Kill the whole process group when we drop the child (timeout path), so
    // helper processes spawned by the shell do not outlive the request.
    cmd.kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    cmd.spawn()
}

#[cfg(unix)]
fn shell_path() -> &'static str {
    "/bin/sh"
}

#[cfg(unix)]
fn shell_flag() -> &'static str {
    "-c"
}

#[cfg(windows)]
fn shell_path() -> &'static str {
    "cmd"
}

#[cfg(windows)]
fn shell_flag() -> &'static str {
    "/C"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    #[test]
    fn empty_command_returns_fallback() {
        let key = rt().block_on(resolve_api_key_within(
            "   ",
            "static",
            Duration::from_secs(5),
        ));
        assert_eq!(key, "static");
    }

    #[test]
    fn unset_command_returns_fallback() {
        let key = rt().block_on(resolve_api_key_within("", "static", Duration::from_secs(5)));
        assert_eq!(key, "static");
    }

    #[test]
    fn command_output_overrides_fallback() {
        let key = rt().block_on(resolve_api_key_within(
            "printf 'dynamic-token'",
            "static",
            Duration::from_secs(5),
        ));
        assert_eq!(key, "dynamic-token");
    }

    #[test]
    fn command_output_is_trimmed() {
        let key = rt().block_on(resolve_api_key_within(
            "printf '\\n  padded  \\n'",
            "static",
            Duration::from_secs(5),
        ));
        assert_eq!(key, "padded");
    }

    #[test]
    fn empty_command_output_falls_back() {
        let key = rt().block_on(resolve_api_key_within(
            "printf ''",
            "static",
            Duration::from_secs(5),
        ));
        assert_eq!(key, "static");
    }

    #[test]
    fn whitespace_command_output_falls_back() {
        let key = rt().block_on(resolve_api_key_within(
            "printf '  \\n\\t'",
            "static",
            Duration::from_secs(5),
        ));
        assert_eq!(key, "static");
    }

    #[test]
    fn failing_command_falls_back() {
        let key = rt().block_on(resolve_api_key_within(
            "exit 3",
            "static",
            Duration::from_secs(5),
        ));
        assert_eq!(key, "static");
    }

    #[test]
    fn missing_command_falls_back() {
        let key = rt().block_on(resolve_api_key_within(
            "definitely-not-a-real-command-xyz",
            "static",
            Duration::from_secs(5),
        ));
        assert_eq!(key, "static");
    }

    #[test]
    fn timed_out_command_falls_back() {
        let started = std::time::Instant::now();
        let key = rt().block_on(resolve_api_key_within(
            "sleep 30",
            "static",
            Duration::from_millis(100),
        ));
        assert_eq!(key, "static");
        // The command must actually be abandoned at the timeout, not waited out.
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn oversized_command_output_is_rejected() {
        // Output beyond the cap is killed and rejected, never becomes a header.
        let started = std::time::Instant::now();
        let key = rt().block_on(resolve_api_key_within(
            "dd if=/dev/zero bs=1024 count=512 2>/dev/null | tr '\\0' 'x'",
            "static",
            Duration::from_secs(10),
        ));
        assert_eq!(key, "static");
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
