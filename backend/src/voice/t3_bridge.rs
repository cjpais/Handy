//! Bidirectional Streamable HTTP MCP client for T3 Code (`http://127.0.0.1:3773/mcp`).
//! Connects Handy's VoiceConversationManager to an active T3 thread for
//! sending turns, reading replies, and independently interrupting agent runs.

use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    process::Command,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, OnceLock,
    },
    time::Duration,
};

const DEFAULT_T3_MCP_URL: &str = "http://127.0.0.1:3773/mcp";
const MCP_PROTOCOL_VERSION: &str = "2025-06-18";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct T3ConnectionConfig {
    pub url: String,
    pub bearer_token: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DelegatedTaskHandle {
    pub task_id: String,
    pub child_thread_id: Option<String>,
    pub raw: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DelegatedTaskStatus {
    pub task_id: String,
    pub work_state: String,
    pub summary: Option<String>,
    pub is_terminal: bool,
}

struct CachedT3Token {
    origin: (String, String, u16),
    token: String,
}

static CACHED_TOKEN: OnceLock<Mutex<Option<CachedT3Token>>> = OnceLock::new();

fn cached_token_slot() -> &'static Mutex<Option<CachedT3Token>> {
    CACHED_TOKEN.get_or_init(|| Mutex::new(None))
}

pub fn clear_cached_t3_token() {
    *cached_token_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
}

fn find_t3_cli() -> Option<String> {
    if let Ok(path) = std::env::var("T3CODE_CLI_PATH") {
        if !path.trim().is_empty() && std::path::Path::new(&path).is_file() {
            return Some(path);
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        for candidate in [
            format!("{home}/.t3/bin/t3"),
            format!("{home}/.local/bin/t3"),
        ] {
            if std::path::Path::new(&candidate).is_file() {
                return Some(candidate);
            }
        }
    }
    Some("t3".to_string())
}

pub fn discover_t3_mcp_url(override_url: Option<&str>) -> String {
    if let Some(url) = override_url.map(str::trim).filter(|s| !s.is_empty()) {
        return url.to_string();
    }
    if let Ok(url) = std::env::var("T3_MCP_URL") {
        let trimmed = url.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Some(cli) = find_t3_cli() {
        if let Ok(output) = Command::new(cli).args(["mcp", "url", "--json"]).output() {
            if output.status.success() {
                if let Ok(val) = serde_json::from_slice::<Value>(&output.stdout) {
                    if let Some(url) = val.get("url").and_then(Value::as_str) {
                        if !url.trim().is_empty() {
                            return url.trim().to_string();
                        }
                    }
                }
            }
        }
    }
    DEFAULT_T3_MCP_URL.to_string()
}

pub fn resolve_t3_bearer_token(
    override_token: Option<&str>,
    origin_url: &str,
) -> Result<String, String> {
    if let Some(token) = override_token.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(token.to_string());
    }
    if let Ok(token) = std::env::var("T3_MCP_BEARER_TOKEN") {
        let trimmed = token.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }
    let origin = t3_origin(origin_url);
    {
        let guard = cached_token_slot()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let (Some(cached), Some(origin)) = (guard.as_ref(), origin.as_ref()) {
            if cached.origin == *origin {
                return Ok(cached.token.clone());
            }
        }
    }

    let cli = find_t3_cli()
        .ok_or_else(|| "T3 CLI not found to mint a local session token".to_string())?;
    let output = Command::new(&cli)
        .args([
            "auth",
            "session",
            "issue",
            "--scope",
            "orchestration:read",
            "--scope",
            "orchestration:operate",
            "--label",
            "handy-voice",
            "--ttl",
            "30d",
            "--token-only",
        ])
        .output()
        .map_err(|e| format!("Failed to invoke `{cli} auth session issue`: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "Failed to mint T3 bearer token ({}): {}",
            output.status,
            stderr.trim()
        ));
    }
    let token = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if token.is_empty() {
        return Err("T3 auth session issue returned an empty token".to_string());
    }
    if let Some(origin) = origin {
        *cached_token_slot()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(CachedT3Token {
            origin,
            token: token.clone(),
        });
    }
    Ok(token)
}

fn t3_origin(url: &str) -> Option<(String, String, u16)> {
    let parsed = reqwest::Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let port = parsed.port_or_known_default()?;
    Some((parsed.scheme().to_ascii_lowercase(), host, port))
}

fn t3_url_is_trusted_origin(url: &str) -> bool {
    let Some(candidate) = t3_origin(url) else {
        return false;
    };
    let trusted = discover_t3_mcp_url(None);
    t3_origin(&trusted).is_some_and(|origin| origin == candidate)
}

pub fn resolve_t3_connection(
    override_url: Option<&str>,
    override_token: Option<&str>,
) -> Result<T3ConnectionConfig, String> {
    let url = discover_t3_mcp_url(override_url);
    if !t3_url_is_trusted_origin(&url) {
        let bearer_token = override_token
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .map(ToOwned::to_owned)
            .ok_or_else(|| "T3 MCP requires an explicit token for that origin".to_string())?;
        return Ok(T3ConnectionConfig { url, bearer_token });
    }
    let bearer_token = resolve_t3_bearer_token(override_token, &url)?;
    Ok(T3ConnectionConfig { url, bearer_token })
}

pub struct T3Bridge {
    config: T3ConnectionConfig,
    http: Client,
    next_id: AtomicU64,
    session_id: tokio::sync::Mutex<Option<String>>,
}

// Handy Direct talks to Hermes separately. T3 also receives spoken turns
// when there is no voice model to apply the system prompt.
fn spoken_t3_request(text: &str) -> Result<String, String> {
    use super::hermes_bridge::{recall_policy, HermesMode};

    let command = text.split_whitespace().next().unwrap_or_default();
    if command
        .trim_end_matches(['.', ',', ':', '?', '!'])
        .eq_ignore_ascii_case("/recall")
    {
        return Err("Use Handy Direct for /recall.".to_owned());
    }
    Ok(format!(
        "Handy spoken mode. {}\n\n{text}",
        recall_policy(HermesMode::Hybrid)
    ))
}

impl T3Bridge {
    pub fn new(config: T3ConnectionConfig) -> Result<Self, String> {
        let http = Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(|e| format!("Failed to build T3 HTTP client: {e}"))?;
        Ok(Self {
            config,
            http,
            next_id: AtomicU64::new(1),
            session_id: tokio::sync::Mutex::new(None),
        })
    }

    async fn ensure_session(&self) -> Result<Option<String>, String> {
        let mut guard = self.session_id.lock().await;
        if let Some(sid) = guard.as_ref() {
            return Ok(Some(sid.clone()));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let init_payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "initialize",
            "params": {
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {
                    "name": "Handy",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            }
        });
        let response = self
            .http
            .post(&self.config.url)
            .bearer_auth(&self.config.bearer_token)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", MCP_PROTOCOL_VERSION)
            .json(&init_payload)
            .send()
            .await
            .map_err(|e| format!("T3 MCP initialize failed: {e}"))?;
        let status = response.status();
        let sid = response
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(ToOwned::to_owned);
        if !status.is_success() {
            if status.as_u16() == 401 {
                clear_cached_t3_token();
            }
            return Err(format!(
                "T3 MCP initialize returned HTTP {}",
                status.as_u16()
            ));
        }
        *guard = sid.clone();
        Ok(sid)
    }

    pub async fn list_threads(&self, limit: usize) -> Result<Value, String> {
        let clamped = limit.clamp(1, 50);
        match self
            .call_tool(
                "t3_thread_list",
                json!({
                    "allProjects": true,
                    "limit": clamped,
                }),
            )
            .await
        {
            Ok(val) => Ok(val),
            Err(mcp_err) => cli_list_threads(clamped)
                .map_err(|cli_err| format!("{mcp_err} (CLI fallback also failed: {cli_err})")),
        }
    }

    pub async fn send_message(
        &self,
        thread_id: &str,
        text: &str,
        mode: &str,
    ) -> Result<Value, String> {
        match self
            .call_tool(
                "t3_thread_send",
                json!({
                    "threadId": thread_id,
                    "text": spoken_t3_request(text)?,
                    "mode": mode,
                }),
            )
            .await
        {
            Ok(val) => Ok(val),
            Err(mcp_err) => Err(mcp_err),
        }
    }

    pub async fn interrupt_thread(&self, thread_id: &str) -> Result<Value, String> {
        self.call_tool(
            "t3_thread_interrupt",
            json!({
                "threadId": thread_id,
            }),
        )
        .await
    }

    pub async fn delegate_task(
        &self,
        task: &str,
        title: Option<&str>,
        isolation: Option<&str>,
    ) -> Result<DelegatedTaskHandle, String> {
        let mut args = json!({
            "task": spoken_t3_request(task)?,
        });
        if let Some(t) = title.map(str::trim).filter(|s| !s.is_empty()) {
            args["title"] = json!(t);
        }
        if let Some(iso) = isolation.map(str::trim).filter(|s| !s.is_empty()) {
            args["isolation"] = json!(iso);
        }
        let raw = self.call_tool("delegate_task", args).await?;
        let task_id = raw
            .get("taskId")
            .or_else(|| raw.get("task_id"))
            .or_else(|| raw.get("id"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .ok_or_else(|| format!("T3 delegate_task response missing taskId: {raw}"))?;
        let child_thread_id = raw
            .get("childThreadId")
            .or_else(|| raw.get("child_thread_id"))
            .or_else(|| raw.get("threadId"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        Ok(DelegatedTaskHandle {
            task_id,
            child_thread_id,
            raw,
        })
    }

    pub async fn task_status(&self, task_id: &str) -> Result<DelegatedTaskStatus, String> {
        let raw = self
            .call_tool("task_status", json!({ "taskId": task_id }))
            .await?;
        Ok(parse_delegated_task_status(task_id, &raw))
    }

    pub async fn task_cancel(&self, task_id: &str) -> Result<Value, String> {
        self.call_tool("task_cancel", json!({ "taskId": task_id }))
            .await
    }

    pub async fn wait_for_thread(&self, thread_id: &str) -> Result<Value, String> {
        self.call_tool(
            "t3_thread_wait",
            json!({
                "threadId": thread_id,
            }),
        )
        .await
    }

    pub async fn read_latest_assistant_message(
        &self,
        thread_id: &str,
    ) -> Result<Option<String>, String> {
        match self
            .call_tool(
                "t3_thread_read",
                json!({
                    "threadId": thread_id,
                    "view": "messages",
                    "limit": 6,
                }),
            )
            .await
        {
            Ok(value) => Ok(extract_latest_assistant_text(&value)),
            Err(mcp_err) => cli_read_latest_assistant_message(thread_id)
                .map_err(|cli_err| format!("{mcp_err} (CLI fallback also failed: {cli_err})")),
        }
    }

    async fn call_tool(&self, name: &str, arguments: Value) -> Result<Value, String> {
        let sid = self.ensure_session().await?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": name,
                "arguments": arguments,
            }
        });

        let mut req = self
            .http
            .post(&self.config.url)
            .bearer_auth(&self.config.bearer_token)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", MCP_PROTOCOL_VERSION);
        if let Some(sid) = sid {
            req = req.header("Mcp-Session-Id", sid);
        }
        let response = req
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("T3 MCP request `{name}` failed: {e}"))?;

        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| format!("Failed reading T3 MCP response for `{name}`: {e}"))?;
        if !status.is_success() {
            return Err(format!("T3 MCP `{name}` returned HTTP {}", status.as_u16()));
        }

        parse_mcp_tool_result(&body)
    }
}

/// Parse a Streamable HTTP MCP `tools/call` response (either plain JSON or SSE `data:` framed).
pub fn parse_mcp_tool_result(raw: &str) -> Result<Value, String> {
    let json_payload = if let Some(data_line) = raw
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("data:").map(str::trim))
        .filter(|s| !s.is_empty() && *s != "[DONE]")
    {
        data_line
    } else {
        raw.trim()
    };

    let msg: Value = serde_json::from_str(json_payload)
        .map_err(|e| format!("Invalid T3 MCP JSON response: {e}"))?;

    if let Some(error) = msg.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Unknown T3 MCP error");
        return Err(message.to_string());
    }

    let result = msg
        .get("result")
        .ok_or_else(|| "T3 MCP response missing `result`".to_string())?;
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if let Some(text) = result
        .get("content")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|item| item.get("text"))
        .and_then(Value::as_str)
    {
        if is_error {
            return Err(text.to_string());
        }
        if let Ok(parsed) = serde_json::from_str::<Value>(text) {
            return Ok(parsed);
        }
        return Ok(Value::String(text.to_string()));
    }

    Ok(result.clone())
}

pub fn parse_delegated_task_status(task_id: &str, raw: &Value) -> DelegatedTaskStatus {
    let work_state = raw
        .get("workState")
        .or_else(|| raw.get("work_state"))
        .or_else(|| raw.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let summary = raw
        .get("result")
        .and_then(Value::as_str)
        .or_else(|| raw.get("summary").and_then(Value::as_str))
        .or_else(|| raw.get("error").and_then(Value::as_str))
        .or_else(|| raw.get("lastMessage").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let is_terminal = matches!(
        work_state.as_str(),
        "result_available" | "completed" | "failed" | "cancelled" | "canceled" | "error"
    );
    DelegatedTaskStatus {
        task_id: task_id.to_string(),
        work_state,
        summary,
        is_terminal,
    }
}

/// Extract the newest assistant message text from a `t3_thread_read` payload.
pub fn extract_latest_assistant_text(payload: &Value) -> Option<String> {
    let messages = payload
        .get("messages")
        .or_else(|| payload.get("items"))
        .and_then(Value::as_array)?;

    for msg in messages.iter().rev() {
        let role = msg
            .get("role")
            .or_else(|| msg.get("author"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if role.eq_ignore_ascii_case("assistant") || role.eq_ignore_ascii_case("agent") {
            if let Some(text) = msg
                .get("text")
                .or_else(|| msg.get("content"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(text.to_string());
            }
        }
    }
    None
}

/// Fallback: list threads across local `~/.t3/projects/*` via the official `t3 thread list` CLI.
fn cli_list_threads(limit: usize) -> Result<Value, String> {
    let cli = find_t3_cli().ok_or_else(|| "T3 CLI not found".to_string())?;
    let mut project_dirs: Vec<(std::time::SystemTime, String, std::path::PathBuf)> = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        let projects_root = std::path::PathBuf::from(home).join(".t3").join("projects");
        if let Ok(entries) = std::fs::read_dir(&projects_root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name.starts_with('.') {
                        continue;
                    }
                    let mtime = entry
                        .metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                    project_dirs.push((mtime, name, path));
                }
            }
        }
    }
    project_dirs.sort_by(|a, b| b.0.cmp(&a.0));

    let mut threads: Vec<Value> = Vec::new();
    for (_, project_name, path) in project_dirs.into_iter().take(8) {
        if threads.len() >= limit {
            break;
        }
        let Ok(output) = Command::new(&cli)
            .args(["thread", "list", "--project"])
            .arg(&path)
            .arg("--json")
            .output()
        else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let Ok(Value::Array(items)) = serde_json::from_slice::<Value>(&output.stdout) else {
            continue;
        };
        for mut item in items {
            if threads.len() >= limit {
                break;
            }
            if let Some(obj) = item.as_object_mut() {
                obj.entry("projectTitle".to_string())
                    .or_insert_with(|| json!(project_name));
            }
            threads.push(item);
        }
    }
    Ok(json!({ "threads": threads }))
}

/// Fallback: read the latest assistant message from a T3 thread via `t3 thread show`.
fn cli_read_latest_assistant_message(thread_id: &str) -> Result<Option<String>, String> {
    let cli = find_t3_cli().ok_or_else(|| "T3 CLI not found".to_string())?;
    let output = Command::new(&cli)
        .args(["thread", "show", "--messages", "6", "--json", thread_id])
        .output()
        .map_err(|e| format!("Failed invoking `{cli} thread show`: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("`t3 thread show` failed: {}", stderr.trim()));
    }
    let val: Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("Invalid JSON from `t3 thread show`: {e}"))?;
    Ok(extract_latest_assistant_text(&val))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spoken_t3_requests_keep_the_recall_boundary_without_a_voice_model() {
        for input in [
            "/recall",
            "  /RECALL yesterday",
            "/recall: previous decisions",
        ] {
            assert!(spoken_t3_request(input).is_err());
        }
        let message = spoken_t3_request("Check the build").unwrap();
        assert!(message.contains("Do not request /recall"));
        assert!(message.ends_with("Check the build"));
        assert!(spoken_t3_request("Read src/recall.rs").is_ok());
    }

    #[test]
    fn remote_t3_url_requires_an_explicit_token() {
        let error = resolve_t3_connection(Some("https://t3.example/mcp"), None).unwrap_err();
        assert!(error.contains("explicit token"));
        let conn =
            resolve_t3_connection(Some("https://t3.example/mcp"), Some("remote-token")).unwrap();
        assert_eq!(conn.bearer_token, "remote-token");
        let other_port =
            resolve_t3_connection(Some("http://127.0.0.1:3999/mcp"), None).unwrap_err();
        assert!(other_port.contains("explicit token"));
        assert!(t3_url_is_trusted_origin(&discover_t3_mcp_url(None)));
    }

    #[test]
    fn parses_plain_and_sse_wrapped_mcp_tool_results() {
        let plain = r#"{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"{\"ok\":true}"}]}}"#;
        assert_eq!(parse_mcp_tool_result(plain).unwrap(), json!({"ok": true}));

        let sse = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"{\\\"threads\\\":[]}\"}]}}\n\n";
        assert_eq!(parse_mcp_tool_result(sse).unwrap(), json!({"threads": []}));
    }

    #[test]
    fn extracts_latest_assistant_message_from_thread_read() {
        let payload = json!({
            "messages": [
                {"role": "user", "text": "Посмотри биллинг"},
                {"role": "assistant", "text": "Инфраструктура уже готова, нужно поменять расчёт прав."}
            ]
        });
        assert_eq!(
            extract_latest_assistant_text(&payload),
            Some("Инфраструктура уже готова, нужно поменять расчёт прав.".to_string())
        );
    }

    #[test]
    fn parses_delegated_task_status_and_terminal_states() {
        let working = parse_delegated_task_status("t1", &json!({"workState": "working"}));
        assert!(!working.is_terminal);
        assert_eq!(working.work_state, "working");

        let done = parse_delegated_task_status(
            "t2",
            &json!({"workState": "result_available", "summary": "PR #42 ready"}),
        );
        assert!(done.is_terminal);
        assert_eq!(done.summary.as_deref(), Some("PR #42 ready"));
    }
}
