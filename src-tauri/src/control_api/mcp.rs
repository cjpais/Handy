use super::{
    http::{ApiError, Response},
    operations::Operation,
    VERSION,
};
use serde_json::{json, Value};
use std::future::Future;

pub(super) const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];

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
        ("handy_search_history", "List transcription history or search for matching text.", SearchHistory, json!({"cursor":{"type":"integer"},"limit":{"type":"integer","minimum":1,"maximum":100},"q":{"type":"string"}}), &[]),
        ("handy_transcribe_file", "Queue a file for transcription using its absolute path.", TranscribeFile, json!({"path":{"type":"string"}}), &["path"]),
        ("handy_toggle_recording", "Toggle dictation recording and optionally request post-processing.", Toggle, json!({"post_process":{"type":"boolean","default":false}}), &[]),
        ("handy_cancel", "Cancel the current dictation operation.", Cancel, json!({}), &[]),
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
            let tools: Vec<_> = tools().into_iter().map(|tool| json!({
                "name": tool.name,
                "description": tool.description,
                "inputSchema": {"type":"object","properties":tool.properties,"required":tool.required},
            })).collect();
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
                "handy_search_history",
                "handy_transcribe_file",
                "handy_toggle_recording",
                "handy_cancel",
            ]
        );
        assert_eq!(tools[2]["inputSchema"]["required"], json!(["patch"]));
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
