//! Read-only workspace and T3 Code orchestration tools exposed to the fast Voice Brain.

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{atomic::AtomicBool, Arc},
};

use serde_json::{json, Value};

use super::{
    convo::VoiceConversationManager,
    hermes_bridge::{HermesBridge, SPOKEN_PROMPT},
    t3_bridge::{resolve_t3_connection, T3Bridge},
};

const MAX_TOOL_OUTPUT_CHARS: usize = 4000;
const MAX_READ_LINES: usize = 120;

/// Context passed into each Voice Brain tool invocation.
pub struct VoiceToolContext {
    pub convo: Option<Arc<VoiceConversationManager>>,
    pub hermes_bridge: Option<Arc<HermesBridge>>,
    pub cancel: Arc<AtomicBool>,
    pub t3_bridge: Option<Arc<T3Bridge>>,
    pub bound_t3_thread_id: Option<String>,
    pub workspace_path: Option<PathBuf>,
}

/// OpenAI-format tool definitions provided to the fast conversational Voice Brain.
pub fn voice_tool_definitions(
    has_workspace: bool,
    has_t3_thread: bool,
    has_hermes: bool,
) -> Vec<Value> {
    let mut tools = vec![
        json!({
            "type": "function",
            "function": {
                "name": "save_voice_record",
                "description": "Save the current voice session as local Markdown, or start a Hermes promotion to KB or Wiki. Call only when the user explicitly asks to save the recording or promote the session to the specified destination.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "target": { "type": "string", "enum": ["archive", "kb", "wiki"], "default": "archive" }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "draw_diagram",
                "description": "Create or update a live Mermaid diagram in the Handy Voice Canvas (flowchart, sequenceDiagram, stateDiagram-v2, erDiagram, classDiagram). Use clean Mermaid syntax without markdown fences.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string", "description": "Optional stable ID to update an existing diagram (e.g. 'billing-flow')." },
                        "title": { "type": "string", "description": "Short descriptive title for the diagram." },
                        "mermaid": { "type": "string", "description": "Valid Mermaid diagram source code (e.g. 'flowchart TD\\n  A[Start] --> B[End]')." }
                    },
                    "required": ["title", "mermaid"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "send_plan_to_t3",
                "description": "Send the distilled Living Plan and all Mermaid diagrams from this brainstorm to the bound (or specified) T3 Code thread.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "thread_id": { "type": "string", "description": "Optional T3 thread ID; defaults to the bound/saved thread." }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "list_t3_threads",
                "description": "List recent T3 Code threads (id, title, project) to see what conversations exist.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "limit": { "type": "integer", "description": "Maximum number of threads to return (1-20)." }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "read_t3_thread",
                "description": if has_t3_thread {
                    "Read the latest assistant reply from the bound T3 Code thread (or a specified thread_id)."
                } else {
                    "Read the latest assistant reply from a T3 Code thread by thread_id."
                },
                "parameters": {
                    "type": "object",
                    "properties": {
                        "thread_id": { "type": "string", "description": "Optional T3 thread ID; defaults to the currently bound thread." }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "send_to_t3_thread",
                "description": "Send a message or coding instruction to the bound (or specified) T3 Code thread asynchronously. Returns immediately while T3 works in the background.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "message": { "type": "string", "description": "The prompt or instruction to send to the T3 Code thread." },
                        "thread_id": { "type": "string", "description": "Optional T3 thread ID; defaults to the currently bound thread." }
                    },
                    "required": ["message"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "delegate_t3_task",
                "description": "Delegate a background coding or research task to a T3 Code child agent without blocking the voice conversation. Completion will be announced aloud.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "task": { "type": "string", "description": "Clear description of the task for the coding agent." },
                        "label": { "type": "string", "description": "Short 2-5 word label for the task." },
                        "isolation": { "type": "string", "enum": ["shared", "worktree"], "description": "Use 'worktree' for isolated edits or 'shared' for read-only inspection." }
                    },
                    "required": ["task"]
                }
            }
        }),
    ];

    if has_hermes {
        tools.extend([
            json!({"type":"function","function":{
                "name":"ask_hermes",
                "description":"Ask Hermes a quick question about personal memory or the knowledge base, or request a quick skill or action.",
                "parameters":{"type":"object","properties":{"prompt":{"type":"string"}},"required":["prompt"]}
            }}),
            json!({"type":"function","function":{
                "name":"delegate_hermes_task",
                "description":"Start longer Hermes work in the background. Handy announces the result when it finishes.",
                "parameters":{"type":"object","properties":{"task":{"type":"string"},"label":{"type":"string"}},"required":["task"]}
            }}),
            json!({"type":"function","function":{
                "name":"steer_hermes_task",
                "description":"Send the user's revised instructions to a running Hermes task. Omit task_id to steer the latest active Hermes task.",
                "parameters":{"type":"object","properties":{"task_id":{"type":"string"},"instruction":{"type":"string"}},"required":["instruction"]}
            }}),
            json!({"type":"function","function":{
                "name":"approve_hermes_task",
                "description":"Respond to a pending Hermes approval only when the user explicitly authorizes the displayed action and scope or asks to deny it. Use hermes_status to inspect the pending request. Omit task_id to select the latest task awaiting approval.",
                "parameters":{"type":"object","properties":{"task_id":{"type":"string"},"request_id":{"type":"string","description":"The pending approval's request ID from hermes_status, if known."},"decision":{"type":"string","enum":["once","session","always","deny"]}},"required":["decision"]}
            }}),
            json!({"type":"function","function":{
                "name":"hermes_status",
                "description":"Check Hermes Gateway health and list active Hermes background tasks.",
                "parameters":{"type":"object","properties":{}}
            }}),
        ]);
    }

    if has_workspace {
        tools.push(json!({
            "type": "function",
            "function": {
                "name": "search_workspace",
                "description": "Search for a text or regex pattern inside the configured local project workspace (read-only).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Text or regex pattern to search for." },
                        "subpath": { "type": "string", "description": "Optional relative directory or file within the workspace." }
                    },
                    "required": ["query"]
                }
            }
        }));
        tools.push(json!({
            "type": "function",
            "function": {
                "name": "read_workspace_file",
                "description": "Read a bounded slice of lines from a file inside the configured local project workspace (read-only).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Relative path inside the workspace." },
                        "start_line": { "type": "integer", "description": "1-based start line (default 1)." },
                        "max_lines": { "type": "integer", "description": "Number of lines to read (default 80, max 120)." }
                    },
                    "required": ["path"]
                }
            }
        }));
        tools.push(json!({
            "type": "function",
            "function": {
                "name": "git_status",
                "description": "Read git branch status and the 5 most recent commits in the configured local project workspace.",
                "parameters": { "type": "object", "properties": {} }
            }
        }));
    }

    tools
}

fn truncate_output(raw: String) -> String {
    if raw.chars().count() <= MAX_TOOL_OUTPUT_CHARS {
        return raw;
    }
    let clipped: String = raw.chars().take(MAX_TOOL_OUTPUT_CHARS).collect();
    format!("{clipped}\n... [truncated]")
}

/// Canonicalize `rel_path` inside `workspace_root`, rejecting any escape outside the workspace.
pub fn resolve_workspace_path(workspace_root: &Path, rel_path: &str) -> Result<PathBuf, String> {
    let canonical_root = workspace_root
        .canonicalize()
        .map_err(|e| format!("Invalid workspace path: {e}"))?;
    let trimmed = rel_path.trim().trim_start_matches('/');
    let candidate = if trimmed.is_empty() {
        canonical_root.clone()
    } else {
        canonical_root.join(trimmed)
    };
    let canonical_target = candidate
        .canonicalize()
        .map_err(|e| format!("Path '{rel_path}' not found: {e}"))?;
    if !canonical_target.starts_with(&canonical_root) {
        return Err("Access outside the configured workspace is not allowed".to_string());
    }
    Ok(canonical_target)
}

fn get_or_create_bridge(ctx: &VoiceToolContext) -> Result<Arc<T3Bridge>, String> {
    if let Some(bridge) = &ctx.t3_bridge {
        return Ok(Arc::clone(bridge));
    }
    let conn = resolve_t3_connection(None, None)?;
    Ok(Arc::new(T3Bridge::new(conn)?))
}

/// Execute a single tool call requested by the Voice Brain and return a bounded JSON/text result.
pub async fn execute_tool(name: &str, raw_args: &str, ctx: &VoiceToolContext) -> String {
    let args: Value = serde_json::from_str(raw_args).unwrap_or_else(|_| json!({}));
    let result: Result<String, String> = match name {
        "ask_hermes"
        | "delegate_hermes_task"
        | "steer_hermes_task"
        | "approve_hermes_task"
        | "hermes_status" => execute_hermes_tool(name, &args, ctx).await,
        "save_voice_record" => save_voice_record(raw_args, ctx).await,
        "draw_diagram" => {
            let id = args
                .get("id")
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned);
            let title = args
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("Diagram")
                .to_string();
            let mermaid = args
                .get("mermaid")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            if mermaid.trim().is_empty() {
                Err("mermaid source must not be empty".to_string())
            } else if let Some(convo) = &ctx.convo {
                let d = convo.upsert_diagram(id, title, mermaid);
                Ok(format!(
                    "Rendered diagram '{}' (id={}) in Voice Canvas.",
                    d.title, d.id
                ))
            } else {
                Err("VoiceConversationManager unavailable".to_string())
            }
        }
        "send_plan_to_t3" => {
            let thread_id = args
                .get("thread_id")
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned);
            if let Some(convo) = &ctx.convo {
                convo.send_plan_to_t3(thread_id).await
            } else {
                Err("VoiceConversationManager unavailable".to_string())
            }
        }
        "list_t3_threads" => {
            let limit = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .unwrap_or(10)
                .clamp(1, 20) as usize;
            match get_or_create_bridge(ctx) {
                Ok(bridge) => bridge
                    .list_threads(limit)
                    .await
                    .map(|val| serde_json::to_string(&val).unwrap_or_default()),
                Err(e) => Err(e),
            }
        }
        "read_t3_thread" => {
            let thread_id = args
                .get("thread_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| ctx.bound_t3_thread_id.clone());
            match thread_id {
                None => Err("No T3 thread ID specified or bound.".to_string()),
                Some(tid) => match get_or_create_bridge(ctx) {
                    Ok(bridge) => bridge
                        .read_latest_assistant_message(&tid)
                        .await
                        .map(|opt| opt.unwrap_or_else(|| "No assistant messages yet.".to_string())),
                    Err(e) => Err(e),
                },
            }
        }
        "send_to_t3_thread" => {
            let message = args
                .get("message")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or_default();
            let thread_id = args
                .get("thread_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| ctx.bound_t3_thread_id.clone());
            if message.is_empty() {
                Err("message must not be empty".to_string())
            } else if let Some(tid) = thread_id {
                match get_or_create_bridge(ctx) {
                    Ok(bridge) => bridge
                        .send_message(&tid, message, "auto")
                        .await
                        .map(|_| format!("Sent to T3 thread {tid}.")),
                    Err(e) => Err(e),
                }
            } else {
                Err("No T3 thread ID specified or bound.".to_string())
            }
        }
        "delegate_t3_task" => {
            let task = args
                .get("task")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or_default()
                .to_string();
            let label = args
                .get("label")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let isolation = args
                .get("isolation")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            if let Some(convo) = &ctx.convo {
                convo
                    .delegate_task(task, label, isolation)
                    .await
                    .map(|rec| {
                        format!(
                            "Delegated background task '{}' (id={}).",
                            rec.label, rec.task_id
                        )
                    })
            } else {
                match get_or_create_bridge(ctx) {
                    Ok(bridge) => bridge
                        .delegate_task(&task, label.as_deref(), isolation.as_deref())
                        .await
                        .map(|h| format!("Delegated background task (id={}).", h.task_id)),
                    Err(e) => Err(e),
                }
            }
        }
        "search_workspace" => {
            let query = args
                .get("query")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or_default();
            let subpath = args
                .get("subpath")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if query.is_empty() {
                Err("query must not be empty".to_string())
            } else if let Some(root) = &ctx.workspace_path {
                run_search_workspace(root, subpath, query)
            } else {
                Err("No workspace directory configured in Voice Mode settings.".to_string())
            }
        }
        "read_workspace_file" => {
            let rel = args
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let start_line = args
                .get("start_line")
                .and_then(|v| v.as_u64())
                .unwrap_or(1)
                .max(1) as usize;
            let max_lines = args
                .get("max_lines")
                .and_then(|v| v.as_u64())
                .unwrap_or(80)
                .clamp(1, MAX_READ_LINES as u64) as usize;
            if let Some(root) = &ctx.workspace_path {
                run_read_workspace_file(root, rel, start_line, max_lines)
            } else {
                Err("No workspace directory configured in Voice Mode settings.".to_string())
            }
        }
        "git_status" => {
            if let Some(root) = &ctx.workspace_path {
                run_git_status(root)
            } else {
                Err("No workspace directory configured in Voice Mode settings.".to_string())
            }
        }
        other => Err(format!("Unknown voice tool '{other}'")),
    };

    match result {
        Ok(out) => truncate_output(out),
        Err(err) => format!("Tool error: {err}"),
    }
}

async fn save_voice_record(raw_args: &str, ctx: &VoiceToolContext) -> Result<String, String> {
    #[derive(serde::Deserialize)]
    struct Args {
        target: Option<String>,
    }
    let args: Args = serde_json::from_str(raw_args).map_err(|error| error.to_string())?;
    let convo = ctx
        .convo
        .as_ref()
        .ok_or("Voice conversation manager unavailable")?;
    if ctx.cancel.load(std::sync::atomic::Ordering::Acquire) {
        return Err("Voice session save cancelled".into());
    }
    match args.target.as_deref().unwrap_or("archive") {
        "archive" => convo
            .save_current_session_record()
            .map(|record| format!("Saved voice session '{}'.", record.title)),
        target @ ("kb" | "wiki") => convo
            .promote_session_record_with_cancel(None, target, &ctx.cancel)
            .await
            .map(|record| {
                format!(
                    "Started Hermes task '{}' (id={}).",
                    record.label, record.task_id
                )
            }),
        _ => Err("Save target must be archive, kb, or wiki".into()),
    }
}

async fn execute_hermes_tool(
    name: &str,
    args: &Value,
    ctx: &VoiceToolContext,
) -> Result<String, String> {
    let bridge = ctx
        .hermes_bridge
        .as_ref()
        .ok_or("Hermes Gateway is unavailable")?;
    let field = |key| {
        args.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
    };
    match name {
        "ask_hermes" => {
            let prompt = field("prompt");
            if prompt.is_empty() {
                return Err("prompt must not be empty".into());
            }
            bridge
                .ask_turn(
                    prompt,
                    Some(SPOKEN_PROMPT),
                    super::hermes_bridge::HYBRID_SESSION_KEY,
                    &ctx.cancel,
                )
                .await
        }
        "delegate_hermes_task" => {
            let convo = ctx
                .convo
                .as_ref()
                .ok_or("Voice conversation manager unavailable")?;
            let record = convo
                .delegate_hermes_task(
                    bridge.clone(),
                    field("task"),
                    Some(field("label")),
                    &ctx.cancel,
                )
                .await?;
            Ok(format!(
                "Delegated Hermes task '{}' (id={}).",
                record.label, record.task_id
            ))
        }
        "steer_hermes_task" | "approve_hermes_task" => {
            let convo = ctx
                .convo
                .as_ref()
                .ok_or("Voice conversation manager unavailable")?;
            if ctx.cancel.load(std::sync::atomic::Ordering::Acquire) {
                return Err("Hermes control cancelled".into());
            }
            let task_id = args.get("task_id").and_then(Value::as_str);
            if name == "steer_hermes_task" {
                convo
                    .steer_hermes_task(task_id, field("instruction"))
                    .await?;
            } else {
                let request_id = args.get("request_id").and_then(Value::as_str);
                convo
                    .approve_hermes_task(task_id, field("decision"), request_id)
                    .await?;
            }
            Ok(json!({"ok": true}).to_string())
        }
        "hermes_status" => {
            let health = bridge.health_check().await;
            let tasks = ctx
                .convo
                .as_ref()
                .map(|convo| convo.active_hermes_tasks())
                .unwrap_or_default();
            Ok(json!({"health": health, "active_tasks": tasks}).to_string())
        }
        _ => Err("Unknown Hermes tool".into()),
    }
}

fn run_search_workspace(root: &Path, subpath: &str, query: &str) -> Result<String, String> {
    let target = resolve_workspace_path(root, subpath)?;
    let output = Command::new("rg")
        .args([
            "--no-heading",
            "--line-number",
            "--max-count",
            "5",
            "--max-filesize",
            "512K",
            "--",
            query,
        ])
        .arg(&target)
        .current_dir(root)
        .output()
        .or_else(|_| {
            Command::new("grep")
                .args(["-rnI", "-m", "5", "--", query])
                .arg(&target)
                .current_dir(root)
                .output()
        })
        .map_err(|e| format!("Failed to run workspace search: {e}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if stdout.is_empty() {
        Ok("No matches found.".to_string())
    } else {
        Ok(stdout)
    }
}

fn run_read_workspace_file(
    root: &Path,
    rel_path: &str,
    start_line: usize,
    max_lines: usize,
) -> Result<String, String> {
    let target = resolve_workspace_path(root, rel_path)?;
    if !target.is_file() {
        return Err(format!("'{rel_path}' is not a regular file"));
    }
    let content = std::fs::read_to_string(&target)
        .map_err(|e| format!("Failed reading '{rel_path}': {e}"))?;
    let lines: Vec<String> = content
        .lines()
        .enumerate()
        .skip(start_line.saturating_sub(1))
        .take(max_lines)
        .map(|(idx, line)| format!("{}: {}", idx + 1, line))
        .collect();
    if lines.is_empty() {
        Ok("File is empty or start_line is past EOF.".to_string())
    } else {
        Ok(lines.join("\n"))
    }
}

fn run_git_status(root: &Path) -> Result<String, String> {
    let status = Command::new("git")
        .args(["status", "-sb"])
        .current_dir(root)
        .output()
        .map_err(|e| format!("Failed running git status: {e}"))?;
    let log = Command::new("git")
        .args(["log", "-n", "5", "--oneline"])
        .current_dir(root)
        .output()
        .map_err(|e| format!("Failed running git log: {e}"))?;
    Ok(format!(
        "STATUS:\n{}\n\nRECENT COMMITS:\n{}",
        String::from_utf8_lossy(&status.stdout).trim(),
        String::from_utf8_lossy(&log.stdout).trim()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_workspace_path_blocks_parent_escape() {
        let dir =
            std::env::temp_dir().join(format!("handy-voice-tools-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("sample.txt");
        std::fs::write(&file, "line1\nline2\nline3\n").unwrap();

        assert!(resolve_workspace_path(&dir, "sample.txt").is_ok());
        assert!(resolve_workspace_path(&dir, "../etc/hosts").is_err());

        let slice = run_read_workspace_file(&dir, "sample.txt", 2, 2).unwrap();
        assert_eq!(slice, "2: line2\n3: line3");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tool_definitions_include_workspace_tools_only_when_configured() {
        let without_ws = voice_tool_definitions(false, true, false);
        let with_ws = voice_tool_definitions(true, true, false);
        assert!(without_ws
            .iter()
            .any(|tool| tool["function"]["name"] == "save_voice_record"));
        for name in ["search_workspace", "read_workspace_file", "git_status"] {
            assert!(!without_ws
                .iter()
                .any(|tool| tool["function"]["name"] == name));
            assert!(with_ws.iter().any(|tool| tool["function"]["name"] == name));
        }
    }
    #[test]
    fn hermes_tools_coexist_with_t3_tools_only_when_connected() {
        let names = |connected| {
            voice_tool_definitions(false, true, connected)
                .into_iter()
                .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        let connected = names(true);
        let disconnected = names(false);
        assert!(connected.iter().any(|name| name == "delegate_t3_task"));
        for name in [
            "ask_hermes",
            "delegate_hermes_task",
            "hermes_status",
            "steer_hermes_task",
            "approve_hermes_task",
        ] {
            assert!(connected.iter().any(|tool| tool == name));
            assert!(!disconnected.iter().any(|tool| tool == name));
        }
    }
}
