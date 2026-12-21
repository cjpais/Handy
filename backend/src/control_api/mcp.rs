use super::{
    http::{ApiError, Response},
    operations::Operation,
    VERSION,
};
use serde_json::{json, Value};
use std::future::Future;

pub(super) const VERSIONS: &[&str] = &["2025-06-18", "2025-11-25"];

struct Tool {
    name: &'static str,
    description: &'static str,
    operation: Operation,
    properties: Value,
    required: &'static [&'static str],
}

fn tools() -> Vec<Tool> {
    use Operation::*;
    [
        ("handy_status", "Inspect Handy's recording, model, device and notice status.", Status, json!({}), &[][..]),
        ("handy_get_settings", "Read Handy settings with API keys redacted.", GetSettings, json!({}), &[]),
        ("handy_patch_settings", "Apply a JSON merge patch to Handy settings.", PatchSettings, json!({"patch":{"type":"object"}}), &["patch"]),
        ("handy_list_models", "List available transcription models.", ListModels, json!({}), &[]),
        ("handy_select_model", "Select a downloaded transcription model.", SelectModel, json!({"model_id":{"type":"string"}}), &["model_id"]),
        ("handy_download_model", "Start downloading a transcription model.", DownloadModel, json!({"model_id":{"type":"string"}}), &["model_id"]),
        ("handy_update_dictionary", "Add or remove custom dictionary words. Empty arguments read the resulting dictionary.", UpdateDictionary, json!({"add":{"type":"array","items":{"type":"string"}},"remove":{"type":"array","items":{"type":"string"}}}), &[]),
        ("handy_upsert_prompt", "Create or update a post-processing prompt and optionally select it.", UpsertPrompt, json!({"id":{"type":"string"},"name":{"type":"string"},"prompt":{"type":"string"},"select":{"type":"boolean"}}), &["name","prompt"]),
        ("handy_delete_prompt", "Delete a post-processing prompt by ID.", DeletePrompt, json!({"id":{"type":"string"}}), &["id"]),
        ("handy_get_active_app", "Get the frontmost app and the ID of its matched profile.", GetActiveApp, json!({}), &[]),
        ("handy_list_profiles", "List app-aware transcription profiles.", ListProfiles, json!({}), &[]),
        ("handy_upsert_profile", "Create or replace an app-aware transcription profile by ID.", UpsertProfile, json!({
            "id":{"type":"string"}, "name":{"type":"string"}, "enabled":{"type":"boolean","default":true},
            "app_bundle_ids":{"type":"array","items":{"type":"string"}},
            "app_name_patterns":{"type":"array","items":{"type":"string"}},
            "selected_language":{"type":["string","null"]},
            "post_process_enabled":{"type":["boolean","null"]},
            "post_process_prompt_id":{"type":["string","null"]},
            "custom_words":{"type":"array","items":{"type":"string"}},
            "auto_submit":{"type":["boolean","null"]},
            "selected_model":{"type":["string","null"]},
            "post_process_provider_id":{"type":["string","null"]},
            "formatting_prompt":{"type":["string","null"]},
            "privacy_mode_ram_only":{"type":["boolean","null"]},
            "redact_secrets_before_llm":{"type":["boolean","null"]},
            "context_aware_post_processing":{"type":["boolean","null"]},
            "include_recent_history_context":{"type":["boolean","null"]},
            "voice_commands_enabled":{"type":["boolean","null"]}
        }), &["id","name"]),
        ("handy_delete_profile", "Delete an app-aware transcription profile by ID.", DeleteProfile, json!({"id":{"type":"string"}}), &["id"]),
        ("handy_list_replacements", "List deterministic transcription replacement rules.", ListReplacements, json!({}), &[]),
        ("handy_upsert_replacement", "Create or replace a deterministic replacement rule by ID.", UpsertReplacement, json!({
            "id":{"type":"string"}, "pattern":{"type":"string"}, "replacement":{"type":"string"},
            "is_regex":{"type":"boolean","default":false}, "case_sensitive":{"type":"boolean","default":false},
            "enabled":{"type":"boolean","default":true}
        }), &["id","pattern","replacement"]),
        ("handy_delete_replacement", "Delete a deterministic replacement rule by ID.", DeleteReplacement, json!({"id":{"type":"string"}}), &["id"]),
        ("handy_list_snippets", "List voice snippets.", ListSnippets, json!({}), &[]),
        ("handy_upsert_snippet", "Create or replace a voice snippet by ID.", UpsertSnippet, json!({
            "id":{"type":"string"}, "trigger":{"type":"string"}, "expansion":{"type":"string"},
            "enabled":{"type":"boolean","default":true}, "command_only":{"type":"boolean","default":false}
        }), &["id","trigger","expansion"]),
        ("handy_delete_snippet", "Delete a voice snippet by ID.", DeleteSnippet, json!({"id":{"type":"string"}}), &["id"]),
        ("handy_search_history", "List transcription history or search for matching text.", SearchHistory, json!({"cursor":{"type":"integer"},"limit":{"type":"integer","minimum":1,"maximum":100},"q":{"type":"string"}}), &[]),
        ("handy_transcribe_file", "Queue a file for transcription using its absolute path.", TranscribeFile, json!({"path":{"type":"string"}}), &["path"]),
        ("handy_toggle_recording", "Toggle dictation, dictation with post-processing, or voice editing of the selected text.", Toggle, json!({"mode":{"type":"string","enum":["transcribe","post_process","edit_selection"]},"post_process":{"type":"boolean","default":false}}), &[]),
        ("handy_reedit_last", "Run post-processing again on the last pasted dictation.", ReeditLast, json!({}), &[]),
        ("handy_cancel", "Cancel the current dictation operation.", Cancel, json!({}), &[]),
        ("handy_voice_speak", "Speak text through Handy's local Piper TTS player with instant shortcut interruption.", VoiceSpeak, json!({
            "text":{"type":"string"},
            "interrupt":{"type":"boolean","default":true},
            "defer_if_busy":{"type":"boolean","default":false,"description":"Wait for dictation and Voice Mode to yield before enqueuing speech without interrupting."},
            "max_sentences":{"type":"integer","minimum":1},
            "length_scale":{"type":"number","minimum":0.5,"maximum":2.0},
            "model_path":{"type":"string"}
        }), &["text"]),
        ("handy_voice_draw_diagram", "Create or update a live Mermaid diagram in Handy's Voice Canvas.", VoiceDrawDiagram, json!({
            "id": {"type": "string"},
            "title": {"type": "string"},
            "mermaid": {"type": "string"}
        }), &["title", "mermaid"]),
        ("handy_voice_stop", "Immediately stop active voice playback and clear queued sentences.", VoiceStop, json!({}), &[]),
        ("handy_voice_pause", "Pause active voice playback while keeping the current playback position.", VoicePause, json!({}), &[]),
        ("handy_voice_resume", "Resume paused voice playback from where it stopped.", VoiceResume, json!({}), &[]),
        ("handy_voice_status", "Inspect Handy's voice TTS playback state, epoch, queue, and Piper availability.", VoiceStatus, json!({}), &[]),
        ("handy_voice_session_start", "Start continuous hands-free Voice Mode listening with AEC, Silero VAD barge-in, natural-pause endpointing, and local voice commands.", VoiceSessionStart, json!({
            "aec_mode":{"type":"string","enum":["web_rtc_aec3","bypass"]},
            "fast_silence_ms":{"type":"integer","minimum":350,"maximum":1500},
            "incomplete_silence_ms":{"type":"integer","minimum":1200,"maximum":4000}
        }), &[]),
        ("handy_voice_session_stop", "Stop continuous Voice Mode listening and release the voice microphone.", VoiceSessionStop, json!({}), &[]),
        ("handy_voice_session_status", "Inspect Voice Mode session state, AEC mode, barge-in count, and committed turn count.", VoiceSessionStatus, json!({}), &[]),
        ("handy_voice_poll_events", "Poll Voice Mode events (barge-in, local commands, committed turns, cancel execution) since a sequence number.", VoicePollEvents, json!({
            "since":{"type":"integer","minimum":0},
            "limit":{"type":"integer","minimum":1,"maximum":200}
        }), &[]),
        ("handy_voice_convo_start", "Start full-duplex streaming Voice Conversation Mode (local streaming LLM or bound T3 Code thread).", VoiceConvoStart, json!({
            "system_prompt":{"type":"string"},
            "provider_id":{"type":"string"},
            "model":{"type":"string"},
            "t3_thread_id":{"type":"string"},
            "t3_mcp_url":{"type":"string"},
            "t3_mcp_token":{"type":"string"},
            "aec_mode":{"type":"string","enum":["web_rtc_aec3","bypass"]},
            "fast_silence_ms":{"type":"integer","minimum":350,"maximum":1500},
            "incomplete_silence_ms":{"type":"integer","minimum":1200,"maximum":4000}
        }), &[]),
        ("handy_voice_convo_stop", "Stop streaming Voice Conversation Mode, cancel any active LLM stream, and stop TTS.", VoiceConvoStop, json!({}), &[]),
        ("handy_voice_convo_status", "Inspect streaming Voice Conversation Mode state, turn count, provider, model, and bound T3 thread.", VoiceConvoStatus, json!({}), &[]),
        ("handy_voice_convo_send", "Send a text turn directly into the active streaming Voice Conversation loop.", VoiceConvoSend, json!({
            "text":{"type":"string"}
        }), &["text"]),
        ("handy_voice_t3_threads", "List active T3 Code threads reachable over T3's local MCP endpoint.", VoiceT3Threads, json!({
            "limit":{"type":"integer","minimum":1,"maximum":50}
        }), &[]),
        ("handy_search_voice_sessions", "Search local archived voice sessions for all query terms and return matching snippets.", VoiceSearchSessions, json!({
            "query":{"type":"string","minLength":1},
            "limit":{"type":"integer","minimum":1,"maximum":20,"default":10}
        }), &["query"]),
        ("handy_voice_get_plan", "Read the current Voice Brainstorm Mode living plan (structured JSON and rendered markdown).", VoiceGetPlan, json!({}), &[]),
        ("handy_voice_update_plan", "Apply a structured patch (goal, decisions, architecture, open questions, next steps) to the living plan markdown file.", VoiceUpdatePlan, json!({
            "title":{"type":"string"},
            "goal":{"type":"string"},
            "add_decisions":{"type":"array","items":{"type":"string"}},
            "add_architecture":{"type":"array","items":{"type":"string"}},
            "add_open_questions":{"type":"array","items":{"type":"string"}},
            "resolve_open_questions":{"type":"array","items":{"type":"string"}},
            "add_next_steps":{"type":"array","items":{"type":"string"}}
        }), &[]),
        ("handy_voice_delegate_task", "Delegate a background coding task to a T3 Code child agent without blocking the voice conversation; announces completion via TTS.", VoiceDelegateTask, json!({
            "task":{"type":"string"},
            "label":{"type":"string"},
            "isolation":{"type":"string"}
        }), &["task"]),
        ("handy_voice_list_tasks", "List background coding tasks delegated during this voice session and their current work_state.", VoiceListTasks, json!({}), &[]),
        ("handy_voice_cancel_task", "Cancel a running delegated T3 Code background task by task_id.", VoiceCancelTask, json!({
            "task_id":{"type":"string"}
        }), &["task_id"]),
    ]
    .into_iter()
    .map(|(name, description, operation, properties, required)| Tool { name, description, operation, properties, required })
    .collect()
}

fn error(id: Value, code: i32, message: &str) -> Response {
    Response::json(
        200,
        json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}),
    )
}

pub(super) async fn dispatch<F, Fut>(body: &[u8], run: F) -> Response
where
    F: FnOnce(Operation, Value) -> Fut,
    Fut: Future<Output = Result<Value, ApiError>>,
{
    let message: Value = match serde_json::from_slice(body) {
        Ok(message) => message,
        Err(_) => return error(Value::Null, -32700, "Parse error"),
    };
    let id = message.get("id");
    let method = message.get("method").and_then(Value::as_str);
    if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        || id.is_some_and(|id| !id.is_string() && !id.is_number() && !id.is_null())
        || method.is_none()
    {
        return error(Value::Null, -32600, "Invalid Request");
    }
    let Some(id) = id.cloned() else {
        // Notifications never invoke a tool or receive a JSON-RPC response.
        return Response::empty(202);
    };

    let params = message.get("params");
    if params.is_some_and(|params| !params.is_object()) {
        return error(id, -32602, "Invalid params");
    }
    let param = |name| params.and_then(|params| params.get(name));
    let result = match method {
        Some("initialize") => {
            let Some(requested) = param("protocolVersion").and_then(Value::as_str) else {
                return error(id, -32602, "protocolVersion is required");
            };
            let version = if VERSIONS.contains(&requested) {
                requested
            } else {
                VERSIONS[0]
            };
            json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"Handy","version":VERSION}})
        }
        Some("ping") => json!({}),
        Some("tools/list") => {
            let tools: Vec<_> = tools().into_iter().map(|tool| {
                let mut item = json!({
                    "name": tool.name,
                    "description": tool.description,
                    "inputSchema": {"type":"object","properties":tool.properties,"required":tool.required},
                });
                if tool.operation == Operation::VoiceSearchSessions {
                    item["annotations"] = json!({"readOnlyHint":true});
                }
                item
            }).collect();
            json!({"tools": tools})
        }
        Some("tools/call") => {
            let name = param("name").and_then(Value::as_str);
            let Some(tool) = tools().into_iter().find(|tool| Some(tool.name) == name) else {
                return error(id, -32602, "Unknown tool");
            };
            let arguments = param("arguments").cloned().unwrap_or_else(|| json!({}));
            if !arguments.is_object()
                || tool
                    .required
                    .iter()
                    .any(|key| arguments.get(*key).is_none())
            {
                return error(id, -32602, "Invalid tool arguments");
            }
            match run(tool.operation, arguments).await {
                Ok(value) => json!({"content":[{"type":"text","text":value.to_string()}]}),
                Err(ApiError(_, message)) => {
                    json!({"content":[{"type":"text","text":message}],"isError":true})
                }
            }
        }
        _ => return error(id, -32601, "Method not found"),
    };
    Response::json(200, json!({"jsonrpc":"2.0","id":id,"result":result}))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn no_tool(_: Operation, _: Value) -> Result<Value, ApiError> {
        panic!("unexpected tool dispatch");
    }

    #[tokio::test]
    async fn batch_capable_protocol_version_is_not_negotiated() {
        let request = br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#;
        let response = dispatch(request, no_tool).await.body.unwrap();
        assert_eq!(response["result"]["protocolVersion"], "2025-06-18");
        assert!(!VERSIONS.contains(&"2025-03-26"));
    }

    #[tokio::test]
    async fn initialize_negotiates_version_and_acknowledges_notification() {
        let initialize = br#"{"jsonrpc":"2.0","id":"init","method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#;
        let body = dispatch(initialize, no_tool).await.body.unwrap();
        assert_eq!(body["id"], "init");
        assert_eq!(body["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(body["result"]["capabilities"]["tools"], json!({}));
        let response = dispatch(
            br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            no_tool,
        )
        .await;
        assert_eq!(response.status, 202);
        assert!(response.body.is_none());
    }

    #[tokio::test]
    async fn tools_list_contains_all_requested_tools_and_schemas() {
        let body = dispatch(
            br#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
            no_tool,
        )
        .await
        .body
        .unwrap();
        let tools = body["result"]["tools"].as_array().unwrap();
        let names: Vec<_> = tools
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "handy_status",
                "handy_get_settings",
                "handy_patch_settings",
                "handy_list_models",
                "handy_select_model",
                "handy_download_model",
                "handy_update_dictionary",
                "handy_upsert_prompt",
                "handy_delete_prompt",
                "handy_get_active_app",
                "handy_list_profiles",
                "handy_upsert_profile",
                "handy_delete_profile",
                "handy_list_replacements",
                "handy_upsert_replacement",
                "handy_delete_replacement",
                "handy_list_snippets",
                "handy_upsert_snippet",
                "handy_delete_snippet",
                "handy_search_history",
                "handy_transcribe_file",
                "handy_toggle_recording",
                "handy_reedit_last",
                "handy_cancel",
                "handy_voice_speak",
                "handy_voice_draw_diagram",
                "handy_voice_stop",
                "handy_voice_pause",
                "handy_voice_resume",
                "handy_voice_status",
                "handy_voice_session_start",
                "handy_voice_session_stop",
                "handy_voice_session_status",
                "handy_voice_poll_events",
                "handy_voice_convo_start",
                "handy_voice_convo_stop",
                "handy_voice_convo_status",
                "handy_voice_convo_send",
                "handy_voice_t3_threads",
                "handy_search_voice_sessions",
                "handy_voice_get_plan",
                "handy_voice_update_plan",
                "handy_voice_delegate_task",
                "handy_voice_list_tasks",
                "handy_voice_cancel_task",
            ]
        );
        assert_eq!(tools[2]["inputSchema"]["required"], json!(["patch"]));
    }

    #[tokio::test]
    async fn tools_dispatch_profile_replacement_and_toggle_arguments() {
        for (name, operation, arguments) in [
            ("handy_get_active_app", Operation::GetActiveApp, json!({})),
            ("handy_list_profiles", Operation::ListProfiles, json!({})),
            (
                "handy_upsert_profile",
                Operation::UpsertProfile,
                json!({"id":"app","name":"App"}),
            ),
            (
                "handy_delete_profile",
                Operation::DeleteProfile,
                json!({"id":"app"}),
            ),
            (
                "handy_list_replacements",
                Operation::ListReplacements,
                json!({}),
            ),
            (
                "handy_upsert_replacement",
                Operation::UpsertReplacement,
                json!({"id":"rule","pattern":"x","replacement":""}),
            ),
            (
                "handy_delete_replacement",
                Operation::DeleteReplacement,
                json!({"id":"rule"}),
            ),
            (
                "handy_toggle_recording",
                Operation::Toggle,
                json!({"mode":"edit_selection"}),
            ),
            (
                "handy_voice_speak",
                Operation::VoiceSpeak,
                json!({"text":"Привет!","interrupt":true}),
            ),
            (
                "handy_voice_draw_diagram",
                Operation::VoiceDrawDiagram,
                json!({"title":"Example","mermaid":"flowchart LR; A --> B"}),
            ),
            ("handy_voice_stop", Operation::VoiceStop, json!({})),
            ("handy_voice_pause", Operation::VoicePause, json!({})),
            ("handy_voice_resume", Operation::VoiceResume, json!({})),
            ("handy_voice_status", Operation::VoiceStatus, json!({})),
            (
                "handy_voice_session_start",
                Operation::VoiceSessionStart,
                json!({"aec_mode":"web_rtc_aec3"}),
            ),
            (
                "handy_voice_session_stop",
                Operation::VoiceSessionStop,
                json!({}),
            ),
            (
                "handy_voice_session_status",
                Operation::VoiceSessionStatus,
                json!({}),
            ),
            (
                "handy_voice_poll_events",
                Operation::VoicePollEvents,
                json!({"since":0,"limit":10}),
            ),
            (
                "handy_voice_convo_start",
                Operation::VoiceConvoStart,
                json!({"aec_mode":"web_rtc_aec3"}),
            ),
            (
                "handy_voice_convo_stop",
                Operation::VoiceConvoStop,
                json!({}),
            ),
            (
                "handy_voice_convo_status",
                Operation::VoiceConvoStatus,
                json!({}),
            ),
            (
                "handy_voice_convo_send",
                Operation::VoiceConvoSend,
                json!({"text":"Привет!"}),
            ),
            (
                "handy_voice_t3_threads",
                Operation::VoiceT3Threads,
                json!({"limit":10}),
            ),
            (
                "handy_search_voice_sessions",
                Operation::VoiceSearchSessions,
                json!({"query":"living plan","limit":2}),
            ),
            ("handy_voice_get_plan", Operation::VoiceGetPlan, json!({})),
            (
                "handy_voice_update_plan",
                Operation::VoiceUpdatePlan,
                json!({"add_decisions":["Per-location pricing"]}),
            ),
        ] {
            let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                "name": name, "arguments": arguments
            }});
            let response = dispatch(
                &serde_json::to_vec(&request).unwrap(),
                |actual, args| async move {
                    assert_eq!(actual, operation);
                    assert_eq!(args, arguments);
                    Ok(json!({}))
                },
            )
            .await;
            assert_eq!(response.body.unwrap()["result"]["content"][0]["text"], "{}");
        }
    }

    #[tokio::test]
    async fn tools_call_dispatches_arguments_and_returns_tool_errors() {
        let call = br#"{"jsonrpc":"2.0","method":"tools/call","id":3,"params":{"name":"handy_select_model","arguments":{"model_id":"example"}}}"#;
        let body = dispatch(call, |operation, args| async move {
            assert_eq!(operation, Operation::SelectModel);
            assert_eq!(args, json!({"model_id":"example"}));
            Ok(json!({"selected_model":"example"}))
        })
        .await
        .body
        .unwrap();
        assert_eq!(body["id"], 3);
        assert_eq!(
            body["result"]["content"][0]["text"],
            "{\"selected_model\":\"example\"}"
        );
        let body = dispatch(call, |_, _| async {
            Err(ApiError(409, "Unavailable".into()))
        })
        .await
        .body
        .unwrap();
        assert_eq!(body["result"]["isError"], true);
    }

    #[tokio::test]
    async fn invalid_json_unknown_method_and_invalid_arguments_return_protocol_errors() {
        for (request, code) in [
            ("{", -32700),
            ("[]", -32600),
            (r#"{"jsonrpc":"2.0","id":1,"method":"unknown"}"#, -32601),
            (
                r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"handy_select_model"}}"#,
                -32602,
            ),
        ] {
            let body = dispatch(request.as_bytes(), no_tool).await.body.unwrap();
            assert_eq!(body["error"]["code"], code);
        }
    }
}
