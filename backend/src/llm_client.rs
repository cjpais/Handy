use crate::settings::{PostProcessApiFormat, PostProcessProvider};
use log::{debug, error, info};
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION, CONTENT_TYPE, REFERER, USER_AGENT};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::error::Error as StdError;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatTurn {
    pub role: String,
    pub content: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamTurnResult {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
}

#[derive(Debug, Serialize)]
struct ChatMessage {
    role: String,
    content: String,
}

#[derive(Debug, Serialize)]
struct JsonSchema {
    name: String,
    strict: bool,
    schema: Value,
}

#[derive(Debug, Serialize)]
struct ResponseFormat {
    #[serde(rename = "type")]
    format_type: String,
    json_schema: JsonSchema,
}

#[derive(Debug, Serialize, Clone, Default, PartialEq)]
struct ReasoningConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exclude: Option<bool>,
}

/// Request fields used to ask an endpoint to skip reasoning/thinking.
/// Providers disagree on the field name and accepted values, so at most one of
/// these is set per request (see `reasoning_disable_params`).
#[derive(Debug, Serialize, Clone, Default, PartialEq)]
struct ReasoningParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<ReasoningConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<Value>,
}

impl ReasoningParams {
    fn is_empty(&self) -> bool {
        self.reasoning_effort.is_none() && self.reasoning.is_none() && self.thinking.is_none()
    }
}

/// Pick the reasoning-disable request fields an endpoint understands.
/// Unknown endpoints get the common OpenAI-style field; if they reject it,
/// the request is retried without it (see `send_chat_completion_with_schema`).
fn reasoning_disable_params(provider: &PostProcessProvider) -> ReasoningParams {
    let base_url = provider.base_url.to_lowercase();
    if base_url.contains("api.deepseek.com") {
        // DeepSeek rejects reasoning_effort "none" and uses its own field:
        // https://api-docs.deepseek.com/guides/thinking_mode
        ReasoningParams {
            thinking: Some(serde_json::json!({ "type": "disabled" })),
            ..Default::default()
        }
    } else if provider.id == "openrouter" {
        // OpenRouter nested object; exclude:true also keeps reasoning text out
        // of the response so it can't pollute structured-output JSON parsing
        ReasoningParams {
            reasoning: Some(ReasoningConfig {
                effort: Some("none".to_string()),
                exclude: Some(true),
            }),
            ..Default::default()
        }
    } else {
        ReasoningParams {
            reasoning_effort: Some("none".to_string()),
            ..Default::default()
        }
    }
}

/// Endpoints (base_url|model) that rejected the reasoning-disable fields with a
/// 4xx. Remembered for the lifetime of the process so every dictation after the
/// first skips the doomed attempt and goes straight to a plain request.
fn reasoning_rejections() -> &'static Mutex<HashSet<String>> {
    static REJECTED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    REJECTED.get_or_init(|| Mutex::new(HashSet::new()))
}

fn endpoint_key(provider: &PostProcessProvider, model: &str) -> String {
    format!("{}|{}", provider.base_url.trim_end_matches('/'), model)
}

fn is_known_rejected(key: &str) -> bool {
    reasoning_rejections()
        .lock()
        .map(|set| set.contains(key))
        .unwrap_or(false)
}

fn remember_rejection(key: String) {
    if let Ok(mut set) = reasoning_rejections().lock() {
        set.insert(key);
    }
}

#[derive(Debug, Serialize)]
struct ChatCompletionRequest {
    model: String,
    messages: Vec<ChatMessage>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<ResponseFormat>,
    #[serde(flatten)]
    reasoning: ReasoningParams,
}

#[derive(Debug, Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Debug, Deserialize)]
struct ChatChoice {
    message: ChatMessageResponse,
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ChatMessageResponse {
    content: Option<String>,
}

/// Output budget for Anthropic Messages requests, where `max_tokens` is
/// required. Ample for a cleaned-up dictation.
const ANTHROPIC_MAX_TOKENS: u32 = 4096;

#[derive(Debug, Serialize)]
struct AnthropicMessagesRequest {
    model: String,
    max_tokens: u32,
    #[serde(skip_serializing_if = "String::is_empty")]
    system: String,
    messages: Vec<ChatMessage>,
}

#[derive(Debug, Deserialize)]
struct AnthropicMessagesResponse {
    content: Vec<AnthropicContentBlock>,
    stop_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum AnthropicContentBlock {
    Text {
        text: String,
    },
    /// Thinking and any other non-text blocks
    #[serde(other)]
    Other,
}

impl AnthropicMessagesResponse {
    fn into_text(self) -> Option<String> {
        let text: String = self
            .content
            .into_iter()
            .filter_map(|block| match block {
                AnthropicContentBlock::Text { text } => Some(text),
                AnthropicContentBlock::Other => None,
            })
            .collect();
        (!text.is_empty()).then_some(text)
    }
}

/// Build headers for API requests based on provider type
fn build_headers(provider: &PostProcessProvider, api_key: &str) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();

    // Common headers
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(
        REFERER,
        HeaderValue::from_static("https://github.com/cjpais/Handy"),
    );
    headers.insert(
        USER_AGENT,
        HeaderValue::from_static("Handy/1.0 (+https://github.com/cjpais/Handy)"),
    );
    headers.insert("X-Title", HeaderValue::from_static("Handy"));

    // Provider-specific auth headers
    if !api_key.is_empty() {
        if provider.api_format == PostProcessApiFormat::Anthropic {
            headers.insert(
                "x-api-key",
                HeaderValue::from_str(api_key)
                    .map_err(|e| format!("Invalid API key header value: {}", e))?,
            );
            headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        } else {
            headers.insert(
                AUTHORIZATION,
                HeaderValue::from_str(&format!("Bearer {}", api_key))
                    .map_err(|e| format!("Invalid authorization header value: {}", e))?,
            );
        }
    }

    Ok(headers)
}

/// HTTP client with provider-specific headers. The headers are set per
/// request, so every instance can share one connection pool and consecutive
/// requests reuse an open connection instead of a new TCP + TLS handshake.
struct ProviderClient {
    client: &'static reqwest::Client,
    headers: HeaderMap,
}

impl ProviderClient {
    fn post(&self, url: &str) -> reqwest::RequestBuilder {
        self.client.post(url).headers(self.headers.clone())
    }

    fn get(&self, url: &str) -> reqwest::RequestBuilder {
        self.client.get(url).headers(self.headers.clone())
    }
}

/// Whether the URL points at this machine. reqwest has no built-in proxy
/// bypass for loopback, so a system proxy would otherwise capture requests to
/// a local server.
pub(crate) fn is_loopback(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback())
}

pub(crate) fn require_secure_api_key_transport(
    url: &reqwest::Url,
    api_key: &str,
) -> Result<(), String> {
    if !api_key.is_empty() && url.scheme() == "http" && !is_loopback(url.as_str()) {
        return Err(
            "Refusing to send an API key over cleartext HTTP to a non-loopback host".into(),
        );
    }
    Ok(())
}

pub(crate) fn same_http_origin(before: &str, after: &str) -> bool {
    match (reqwest::Url::parse(before), reqwest::Url::parse(after)) {
        (Ok(before), Ok(after)) if matches!(before.scheme(), "http" | "https") => {
            before.origin() == after.origin()
        }
        _ => false,
    }
}

const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

pub(crate) async fn read_bounded_response<E>(
    mut response: reqwest::Response,
    transport_error: impl Fn(reqwest::Error) -> E,
    size_error: impl FnOnce() -> E,
) -> Result<Vec<u8>, E> {
    if response
        .content_length()
        .is_some_and(|len| len > MAX_RESPONSE_BYTES as u64)
    {
        return Err(size_error());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(&transport_error)? {
        if chunk.len() > MAX_RESPONSE_BYTES - body.len() {
            return Err(size_error());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

async fn read_json_response<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
) -> Result<T, String> {
    let body = read_bounded_response(
        response,
        |e| report_reqwest_error("Failed to read API response", &e),
        || "API response exceeds the 2 MiB limit".into(),
    )
    .await?;
    serde_json::from_slice(&body).map_err(|_| "Failed to parse API response".into())
}

/// Process-wide clients, one that follows the system proxy and one that
/// connects directly for loopback providers. A short idle timeout and TCP
/// keepalive keep the pool from handing out connections that died during sleep
/// or a network change.
fn shared_client(base_url: &str) -> Result<&'static reqwest::Client, String> {
    static PROXIED: OnceLock<reqwest::Client> = OnceLock::new();
    static DIRECT: OnceLock<reqwest::Client> = OnceLock::new();
    let direct = is_loopback(base_url);
    let cell = if direct { &DIRECT } else { &PROXIED };
    if let Some(client) = cell.get() {
        return Ok(client);
    }
    let mut builder = reqwest::Client::builder()
        .pool_idle_timeout(Duration::from_secs(30))
        .tcp_keepalive(Duration::from_secs(15))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::none());
    if direct {
        builder = builder.no_proxy();
    }
    let client = builder
        .build()
        .map_err(|e| report_reqwest_error("Failed to build HTTP client", &e))?;
    Ok(cell.get_or_init(|| client))
}

/// Create an HTTP client with provider-specific headers
fn create_client(provider: &PostProcessProvider, api_key: &str) -> Result<ProviderClient, String> {
    let url = reqwest::Url::parse(&provider.base_url).map_err(|_| "Invalid provider base URL")?;
    require_secure_api_key_transport(&url, api_key)?;
    Ok(ProviderClient {
        client: shared_client(&provider.base_url)?,
        headers: build_headers(provider, api_key)?,
    })
}

/// Format a bounded error source chain.
///
/// `reqwest::Error`'s Display implementation intentionally gives only a short
/// summary. Nested causes contain the useful transport details, such as a
/// certificate validation failure, an HTTP/2 error, or a connection reset.
/// Callers must skip source types whose Display text can quote payload data.
fn error_source_chain(error: &(dyn StdError + 'static)) -> Vec<String> {
    let mut causes = Vec::new();
    let mut source = error.source();

    // Defensive cap in case a third-party error exposes a cyclic source chain.
    for _ in 0..16 {
        let Some(cause) = source else {
            break;
        };
        causes.push(cause.to_string());
        source = cause.source();
    }

    causes
}

fn reqwest_error_kinds(error: &reqwest::Error) -> String {
    let mut kinds = Vec::new();

    if error.is_builder() {
        kinds.push("builder");
    }
    if error.is_connect() {
        kinds.push("connect");
    }
    if error.is_request() {
        kinds.push("request");
    }
    if error.is_redirect() {
        kinds.push("redirect");
    }
    if error.is_timeout() {
        kinds.push("timeout");
    }
    if error.is_status() {
        kinds.push("status");
    }
    if error.is_body() {
        kinds.push("body");
    }
    if error.is_decode() {
        kinds.push("decode");
    }
    if error.is_upgrade() {
        kinds.push("upgrade");
    }

    if kinds.is_empty() {
        "unknown".to_string()
    } else {
        kinds.join(", ")
    }
}

fn sanitized_url(url: &reqwest::Url) -> String {
    let mut url = url.clone();

    // Custom endpoints should not contain credentials or query-string tokens,
    // but omit them from diagnostics in case one does.
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);

    url.to_string()
}

fn sanitized_url_for_log(url: &str) -> String {
    reqwest::Url::parse(url)
        .map(|url| sanitized_url(&url))
        // Do not echo an invalid URL: the parse failure might have been caused
        // by sensitive data entered in the custom endpoint field.
        .unwrap_or_else(|_| "<invalid URL>".to_string())
}

fn report_reqwest_error(context: &str, error: &reqwest::Error) -> String {
    let kinds = reqwest_error_kinds(error);
    let url = error
        .url()
        .map(sanitized_url)
        .map(|url| format!(", url: {url}"))
        .unwrap_or_default();

    // serde_json's error text can quote values from a malformed response. That
    // response may contain transcription content, so retain the useful decode
    // classification but never put its nested source in logs or UI errors.
    let causes = if error.is_decode() {
        Vec::new()
    } else {
        error_source_chain(error)
    };
    let cause_details = if !causes.is_empty() {
        format!(": caused by: {}", causes.join(" -> "))
    } else if error.url().is_none() {
        // Reqwest's short Display text is safe when it cannot append a raw URL.
        format!(": {error}")
    } else {
        // The sanitized URL is already included above. Avoid formatting the
        // original error because its Display implementation includes the raw URL.
        String::new()
    };

    let details = format!("{context} (kind: {kinds}{url}){cause_details}");
    error!("{details}");
    details
}

/// Send a chat completion request to an OpenAI-compatible API
/// Returns Ok(Some(content)) on success, Ok(None) if response has no content,
/// or Err on actual errors (HTTP, parsing, etc.)
pub async fn send_chat_completion(
    provider: &PostProcessProvider,
    api_key: String,
    model: &str,
    user_content: String,
    system_prompt: String,
    disable_reasoning: bool,
) -> Result<Option<String>, String> {
    send_chat_completion_with_schema(
        provider,
        api_key,
        model,
        user_content,
        system_prompt,
        None,
        disable_reasoning,
    )
    .await
}

/// Send a chat completion request with structured output support.
/// When json_schema is provided, uses structured outputs mode.
/// The instruction prefix is sent separately from the user content.
///
/// When disable_reasoning is set, the request carries the reasoning-disable
/// fields the endpoint is expected to understand. Not every OpenAI-compatible
/// endpoint accepts them (DeepSeek, Gemini's compat layer, and some OpenRouter
/// upstreams reject with 400), so a 400/422 answer to such a request triggers
/// one retry without the fields, and the rejection is remembered per
/// (base_url, model) so later requests skip the failing attempt entirely.
pub async fn send_chat_completion_with_schema(
    provider: &PostProcessProvider,
    api_key: String,
    model: &str,
    user_content: String,
    system_prompt: String,
    json_schema: Option<Value>,
    disable_reasoning: bool,
) -> Result<Option<String>, String> {
    if provider.api_format == PostProcessApiFormat::Anthropic {
        return send_anthropic_message(provider, api_key, model, user_content, system_prompt).await;
    }

    let base_url = provider.base_url.trim_end_matches('/');
    let url = format!("{}/chat/completions", base_url);

    debug!(
        "Sending chat completion request to: {}",
        sanitized_url_for_log(&url)
    );

    let client = create_client(provider, &api_key)?;

    let mut messages = Vec::with_capacity(2);
    if !system_prompt.is_empty() {
        messages.push(ChatMessage {
            role: "system".to_string(),
            content: system_prompt,
        });
    }
    messages.push(ChatMessage {
        role: "user".to_string(),
        content: user_content,
    });

    // Build response_format if schema is provided
    let response_format = json_schema.map(|schema| ResponseFormat {
        format_type: "json_schema".to_string(),
        json_schema: JsonSchema {
            name: "transcription_output".to_string(),
            strict: true,
            schema,
        },
    });

    let key = endpoint_key(provider, model);
    let reasoning = if disable_reasoning && !is_known_rejected(&key) {
        reasoning_disable_params(provider)
    } else {
        ReasoningParams::default()
    };

    let mut request_body = ChatCompletionRequest {
        model: model.to_string(),
        messages,
        stream: false,
        response_format,
        reasoning,
    };

    let mut response = client
        .post(&url)
        .json(&request_body)
        .send()
        .await
        .map_err(|e| report_reqwest_error("HTTP request failed", &e))?;
    let mut status = response.status();
    debug!(
        "Chat completion response received with status {} over {:?} from {}",
        status,
        response.version(),
        sanitized_url(response.url())
    );

    // A 400/422 on a request carrying reasoning-disable fields is almost always
    // the endpoint rejecting those fields — retry once without them.
    if !status.is_success()
        && matches!(status.as_u16(), 400 | 422)
        && !request_body.reasoning.is_empty()
    {
        info!(
            "Endpoint rejected request with reasoning disabled (status {}). Retrying without reasoning fields",
            status.as_u16()
        );
        drop(response);

        request_body.reasoning = ReasoningParams::default();
        response = client
            .post(&url)
            .json(&request_body)
            .send()
            .await
            .map_err(|e| report_reqwest_error("HTTP retry failed", &e))?;
        status = response.status();
        debug!(
            "Chat completion retry response received with status {} over {:?} from {}",
            status,
            response.version(),
            sanitized_url(response.url())
        );

        if status.is_success() {
            info!(
                "Retry without reasoning fields succeeded; '{}' (model '{}') will skip them from now on",
                sanitized_url_for_log(base_url), model
            );
            remember_rejection(key);
        }
    }

    if !status.is_success() {
        return Err(format!(
            "API request failed with HTTP status {}",
            status.as_u16()
        ));
    }

    let completion: ChatCompletionResponse = read_json_response(response).await?;

    let Some(choice) = completion.choices.into_iter().next() else {
        return Ok(None);
    };

    // A response cut off at the provider's output limit is incomplete; pasting
    // it would silently drop the end of the dictation (or, for structured
    // output, paste unparseable JSON).
    if choice.finish_reason.as_deref() == Some("length") {
        return Err("Response was truncated at the provider's output token limit".to_string());
    }

    Ok(choice.message.content)
}

/// Send a system instruction and user message to an Anthropic Messages API (`/messages`).
/// Used by every provider with the Anthropic format (the built-in Anthropic
/// provider and a custom provider set to it). None of them use structured
/// output, and thinking is off unless requested, so no reasoning fields are
/// needed.
async fn send_anthropic_message(
    provider: &PostProcessProvider,
    api_key: String,
    model: &str,
    user_content: String,
    system_prompt: String,
) -> Result<Option<String>, String> {
    let url = format!("{}/messages", provider.base_url.trim_end_matches('/'));

    debug!(
        "Sending Anthropic Messages request to: {}",
        sanitized_url_for_log(&url)
    );

    let request_body = AnthropicMessagesRequest {
        model: model.to_string(),
        max_tokens: ANTHROPIC_MAX_TOKENS,
        system: system_prompt,
        messages: vec![ChatMessage {
            role: "user".to_string(),
            content: user_content,
        }],
    };

    let response = create_client(provider, &api_key)?
        .post(&url)
        .json(&request_body)
        .send()
        .await
        .map_err(|e| report_reqwest_error("HTTP request failed", &e))?;
    let status = response.status();
    debug!(
        "Anthropic Messages response received with status {} over {:?} from {}",
        status,
        response.version(),
        sanitized_url(response.url())
    );

    if !status.is_success() {
        return Err(format!(
            "API request failed with HTTP status {}",
            status.as_u16()
        ));
    }

    let message: AnthropicMessagesResponse = read_json_response(response).await?;

    // A response cut off at the token budget is incomplete; pasting it would
    // silently drop the end of the dictation.
    if message.stop_reason.as_deref() == Some("max_tokens") {
        return Err(format!(
            "Response was truncated at the {} token limit",
            ANTHROPIC_MAX_TOKENS
        ));
    }

    Ok(message.into_text())
}

/// Parse a single SSE `data:` payload line into a text delta for OpenAI or Anthropic streams.
/// Returns `Ok(Some(text))` for a content delta, `Ok(None)` for keepalives/metadata/`[DONE]`.
pub fn parse_sse_delta(
    api_format: PostProcessApiFormat,
    data: &str,
) -> Result<Option<String>, String> {
    let trimmed = data.trim();
    if trimmed.is_empty() || trimmed == "[DONE]" {
        return Ok(None);
    }
    let value: Value =
        serde_json::from_str(trimmed).map_err(|e| format!("Invalid SSE JSON chunk: {e}"))?;
    match api_format {
        PostProcessApiFormat::OpenAi => Ok(value
            .get("choices")
            .and_then(|c| c.as_array())
            .and_then(|arr| arr.first())
            .and_then(|choice| choice.get("delta"))
            .and_then(|delta| delta.get("content"))
            .and_then(|content| content.as_str())
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)),
        PostProcessApiFormat::Anthropic => {
            if value.get("type").and_then(|t| t.as_str()) == Some("content_block_delta") {
                Ok(value
                    .get("delta")
                    .and_then(|delta| delta.get("text"))
                    .and_then(|text| text.as_str())
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned))
            } else {
                Ok(None)
            }
        }
    }
}

/// Stream a multi-turn chat completion over SSE, invoking `on_delta` for each text chunk.
/// Stops immediately when `cancel` becomes true or `on_delta` returns false.
pub async fn send_chat_completion_stream<F>(
    provider: &PostProcessProvider,
    api_key: String,
    model: &str,
    system_prompt: String,
    turns: Vec<ChatTurn>,
    cancel: &std::sync::atomic::AtomicBool,
    mut on_delta: F,
) -> Result<String, String>
where
    F: FnMut(&str) -> bool,
{
    use futures_util::StreamExt;
    use std::sync::atomic::Ordering;

    let base_url = provider.base_url.trim_end_matches('/');
    let (url, body) = match provider.api_format {
        PostProcessApiFormat::OpenAi => {
            let mut messages = Vec::with_capacity(turns.len() + 1);
            if !system_prompt.trim().is_empty() {
                messages.push(serde_json::json!({
                    "role": "system",
                    "content": system_prompt,
                }));
            }
            for turn in turns {
                messages.push(serde_json::json!({
                    "role": turn.role,
                    "content": turn.content,
                }));
            }
            (
                format!("{base_url}/chat/completions"),
                serde_json::json!({
                    "model": model,
                    "messages": messages,
                    "stream": true,
                }),
            )
        }
        PostProcessApiFormat::Anthropic => {
            let messages: Vec<Value> = turns
                .into_iter()
                .map(|turn| {
                    serde_json::json!({
                        "role": turn.role,
                        "content": turn.content,
                    })
                })
                .collect();
            (
                format!("{base_url}/messages"),
                serde_json::json!({
                    "model": model,
                    "max_tokens": 1024,
                    "system": system_prompt,
                    "messages": messages,
                    "stream": true,
                }),
            )
        }
    };

    let response = create_client(provider, &api_key)?
        .post(&url)
        .header("Accept", "text/event-stream")
        .json(&body)
        .send()
        .await
        .map_err(|e| report_reqwest_error("Streaming HTTP request failed", &e))?;

    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "Streaming API request failed with HTTP status {}",
            status.as_u16()
        ));
    }

    // Some OpenAI-compatible servers (including local proxies) ignore `stream: true`
    // and return a regular `application/json` completion response. Handle that cleanly
    // instead of silently returning empty text.
    let is_plain_json = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("application/json"));
    if is_plain_json {
        let text = match provider.api_format {
            PostProcessApiFormat::OpenAi => {
                let completion: ChatCompletionResponse = read_json_response(response).await?;
                completion
                    .choices
                    .into_iter()
                    .next()
                    .and_then(|c| c.message.content)
                    .unwrap_or_default()
            }
            PostProcessApiFormat::Anthropic => {
                let message: AnthropicMessagesResponse = read_json_response(response).await?;
                message.into_text().unwrap_or_default()
            }
        };
        if !text.is_empty() && !cancel.load(Ordering::Acquire) {
            let _ = on_delta(&text);
        }
        return Ok(text);
    }

    let mut stream = response.bytes_stream();
    let mut byte_buf: Vec<u8> = Vec::new();
    let mut full_text = String::new();

    while let Some(chunk_res) = stream.next().await {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        let chunk = chunk_res
            .map_err(|e| report_reqwest_error("Failed reading streaming response chunk", &e))?;
        byte_buf.extend_from_slice(&chunk);

        while let Some(newline_idx) = byte_buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = byte_buf.drain(..=newline_idx).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            let line = line.trim_end_matches(['\r', '\n']);

            if let Some(data) = line.strip_prefix("data:") {
                if let Ok(Some(delta)) = parse_sse_delta(provider.api_format, data) {
                    full_text.push_str(&delta);
                    if cancel.load(Ordering::Acquire) || !on_delta(&delta) {
                        return Ok(full_text);
                    }
                }
            }
        }
    }

    // Flush any final SSE line or non-SSE JSON body that arrived without a trailing newline.
    let trailing_owned = String::from_utf8_lossy(&byte_buf);
    let trailing = trailing_owned.trim();
    if !trailing.is_empty() && !cancel.load(Ordering::Acquire) {
        if let Some(data) = trailing.strip_prefix("data:") {
            if let Ok(Some(delta)) = parse_sse_delta(provider.api_format, data) {
                full_text.push_str(&delta);
                let _ = on_delta(&delta);
            }
        } else if full_text.is_empty() && trailing.starts_with('{') {
            let parsed = match provider.api_format {
                PostProcessApiFormat::OpenAi => {
                    serde_json::from_str::<ChatCompletionResponse>(trailing)
                        .ok()
                        .and_then(|c| c.choices.into_iter().next())
                        .and_then(|c| c.message.content)
                }
                PostProcessApiFormat::Anthropic => {
                    serde_json::from_str::<AnthropicMessagesResponse>(trailing)
                        .ok()
                        .and_then(|m| m.into_text())
                }
            };
            if let Some(text) = parsed.filter(|s| !s.is_empty()) {
                full_text.push_str(&text);
                let _ = on_delta(&text);
            }
        }
    }

    Ok(full_text)
}

fn merge_openai_tool_call_deltas(acc: &mut Vec<ToolCall>, value: &Value) {
    let Some(deltas) = value
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|arr| arr.first())
        .and_then(|choice| choice.get("delta"))
        .and_then(|delta| delta.get("tool_calls"))
        .and_then(|tc| tc.as_array())
    else {
        return;
    };

    for item in deltas {
        let idx = item
            .get("index")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .unwrap_or(acc.len());
        while acc.len() <= idx {
            acc.push(ToolCall {
                id: String::new(),
                name: String::new(),
                arguments: String::new(),
            });
        }
        let slot = &mut acc[idx];
        if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
            if !id.is_empty() {
                slot.id = id.to_string();
            }
        }
        if let Some(func) = item.get("function") {
            if let Some(name) = func.get("name").and_then(|v| v.as_str()) {
                slot.name.push_str(name);
            }
            if let Some(args) = func.get("arguments").and_then(|v| v.as_str()) {
                slot.arguments.push_str(args);
            }
        }
    }
}

/// Stream a chat completion with optional OpenAI-format function calling tools.
/// Streams any spoken text deltas via `on_delta` while accumulating any tool calls.
pub async fn send_chat_completion_stream_with_tools<F>(
    provider: &PostProcessProvider,
    api_key: String,
    model: &str,
    messages: Vec<Value>,
    tools: Option<Vec<Value>>,
    cancel: &std::sync::atomic::AtomicBool,
    mut on_delta: F,
) -> Result<StreamTurnResult, String>
where
    F: FnMut(&str) -> bool,
{
    use futures_util::StreamExt;
    use std::sync::atomic::Ordering;

    if provider.api_format != PostProcessApiFormat::OpenAi {
        // Fallback for non-OpenAI formats: extract system + turns and run regular stream.
        let mut system_prompt = String::new();
        let mut turns = Vec::new();
        for msg in messages {
            let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("user");
            let content = msg
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            if role == "system" {
                system_prompt = content;
            } else if !content.is_empty() {
                turns.push(ChatTurn {
                    role: if role == "tool" {
                        "user".to_string()
                    } else {
                        role.to_string()
                    },
                    content,
                });
            }
        }
        let text = send_chat_completion_stream(
            provider,
            api_key,
            model,
            system_prompt,
            turns,
            cancel,
            on_delta,
        )
        .await?;
        return Ok(StreamTurnResult {
            text,
            tool_calls: Vec::new(),
        });
    }

    let base_url = provider.base_url.trim_end_matches('/');
    let url = format!("{base_url}/chat/completions");
    let mut body = serde_json::json!({
        "model": model,
        "messages": messages,
        "stream": true,
    });
    if let Some(tool_defs) = tools.filter(|t| !t.is_empty()) {
        body["tools"] = Value::Array(tool_defs);
        body["tool_choice"] = Value::String("auto".to_string());
    }

    let response = create_client(provider, &api_key)?
        .post(&url)
        .header("Accept", "text/event-stream")
        .json(&body)
        .send()
        .await
        .map_err(|e| report_reqwest_error("Streaming tool-calling HTTP request failed", &e))?;

    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "Streaming API request failed with HTTP status {}",
            status.as_u16()
        ));
    }

    let is_plain_json = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("application/json"));
    if is_plain_json {
        let raw_bytes = read_bounded_response(
            response,
            |e| report_reqwest_error("Failed reading JSON response", &e),
            || "Response exceeded maximum size".to_string(),
        )
        .await?;
        let val: Value = serde_json::from_slice(&raw_bytes)
            .map_err(|e| format!("Invalid JSON completion response: {e}"))?;
        let msg = val
            .get("choices")
            .and_then(|c| c.as_array())
            .and_then(|arr| arr.first())
            .and_then(|c| c.get("message"));
        let text = msg
            .and_then(|m| m.get("content"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let mut tool_calls = Vec::new();
        if let Some(arr) = msg
            .and_then(|m| m.get("tool_calls"))
            .and_then(|v| v.as_array())
        {
            for item in arr {
                let id = item
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let name = item
                    .get("function")
                    .and_then(|f| f.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let arguments = item
                    .get("function")
                    .and_then(|f| f.get("arguments"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("{}")
                    .to_string();
                if !name.is_empty() {
                    tool_calls.push(ToolCall {
                        id,
                        name,
                        arguments,
                    });
                }
            }
        }
        if !text.is_empty() && !cancel.load(Ordering::Acquire) {
            let _ = on_delta(&text);
        }
        return Ok(StreamTurnResult { text, tool_calls });
    }

    let mut stream = response.bytes_stream();
    let mut byte_buf: Vec<u8> = Vec::new();
    let mut result = StreamTurnResult::default();

    while let Some(chunk_res) = stream.next().await {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        let chunk = chunk_res
            .map_err(|e| report_reqwest_error("Failed reading streaming response chunk", &e))?;
        byte_buf.extend_from_slice(&chunk);

        while let Some(newline_idx) = byte_buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = byte_buf.drain(..=newline_idx).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            let line = line.trim_end_matches(['\r', '\n']);

            if let Some(data) = line.strip_prefix("data:") {
                let trimmed = data.trim();
                if trimmed.is_empty() || trimmed == "[DONE]" {
                    continue;
                }
                if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
                    merge_openai_tool_call_deltas(&mut result.tool_calls, &value);
                    if let Some(delta) = value
                        .get("choices")
                        .and_then(|c| c.as_array())
                        .and_then(|arr| arr.first())
                        .and_then(|choice| choice.get("delta"))
                        .and_then(|delta| delta.get("content"))
                        .and_then(|content| content.as_str())
                        .filter(|s| !s.is_empty())
                    {
                        result.text.push_str(delta);
                        if cancel.load(Ordering::Acquire) || !on_delta(delta) {
                            return Ok(result);
                        }
                    }
                }
            }
        }
    }

    if !byte_buf.is_empty() && !cancel.load(Ordering::Acquire) {
        let trailing = String::from_utf8_lossy(&byte_buf);
        if let Some(data) = trailing.trim().strip_prefix("data:") {
            let trimmed = data.trim();
            if !trimmed.is_empty() && trimmed != "[DONE]" {
                if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
                    merge_openai_tool_call_deltas(&mut result.tool_calls, &value);
                    if let Some(delta) = value
                        .get("choices")
                        .and_then(|c| c.as_array())
                        .and_then(|arr| arr.first())
                        .and_then(|choice| choice.get("delta"))
                        .and_then(|delta| delta.get("content"))
                        .and_then(|content| content.as_str())
                        .filter(|s| !s.is_empty())
                    {
                        result.text.push_str(delta);
                        let _ = on_delta(delta);
                    }
                }
            }
        }
    }

    result.tool_calls.retain(|tc| !tc.name.is_empty());
    Ok(result)
}

/// Fetch available models from an OpenAI-compatible API
/// Returns a list of model IDs
pub async fn fetch_models(
    provider: &PostProcessProvider,
    api_key: String,
) -> Result<Vec<String>, String> {
    let base_url = provider.base_url.trim_end_matches('/');
    let url = format!("{}/models", base_url);

    debug!("Fetching models from: {}", sanitized_url_for_log(&url));

    let client = create_client(provider, &api_key)?;

    let response = client
        .get(&url)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| report_reqwest_error("Failed to fetch models", &e))?;

    let status = response.status();
    debug!(
        "Model list response received with status {} over {:?} from {}",
        status,
        response.version(),
        sanitized_url(response.url())
    );
    if !status.is_success() {
        return Err(format!(
            "API request failed with HTTP status {}",
            status.as_u16()
        ));
    }

    let parsed: serde_json::Value = read_json_response(response).await?;

    let mut models = Vec::new();

    // Handle OpenAI format: { data: [ { id: "..." }, ... ] }
    if let Some(data) = parsed.get("data").and_then(|d| d.as_array()) {
        for entry in data {
            if let Some(id) = entry.get("id").and_then(|i| i.as_str()) {
                models.push(id.to_string());
            } else if let Some(name) = entry.get("name").and_then(|n| n.as_str()) {
                models.push(name.to_string());
            }
        }
    }
    // Handle array format: [ "model1", "model2", ... ]
    else if let Some(array) = parsed.as_array() {
        for entry in array {
            if let Some(model) = entry.as_str() {
                models.push(model.to_string());
            }
        }
    }

    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[derive(Debug)]
    struct TestError {
        message: &'static str,
        source: Option<Box<TestError>>,
    }

    impl fmt::Display for TestError {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str(self.message)
        }
    }

    impl StdError for TestError {
        fn source(&self) -> Option<&(dyn StdError + 'static)> {
            self.source
                .as_deref()
                .map(|source| source as &(dyn StdError + 'static))
        }
    }

    fn provider(id: &str, base_url: &str) -> PostProcessProvider {
        PostProcessProvider {
            id: id.to_string(),
            label: id.to_string(),
            base_url: base_url.to_string(),
            allow_base_url_edit: true,
            models_endpoint: None,
            supports_structured_output: false,
            api_format: PostProcessApiFormat::OpenAi,
            is_editor_provider: false,
        }
    }

    fn anthropic_format_provider(base_url: &str) -> PostProcessProvider {
        PostProcessProvider {
            api_format: PostProcessApiFormat::Anthropic,
            ..provider("custom", base_url)
        }
    }

    fn request_json(reasoning: ReasoningParams) -> Value {
        let request = ChatCompletionRequest {
            model: "test-model".to_string(),
            messages: vec![ChatMessage {
                role: "user".to_string(),
                content: "hi".to_string(),
            }],
            stream: false,
            response_format: None,
            reasoning,
        };
        serde_json::to_value(&request).unwrap()
    }

    async fn serve_one_response(status: &str, body: &str) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );

        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 2048];
            let _ = stream.read(&mut request).await.unwrap();
            stream.write_all(response.as_bytes()).await.unwrap();
        });

        format!("http://{address}")
    }

    #[test]
    fn error_source_chain_includes_all_nested_causes() {
        let error = TestError {
            message: "request failed",
            source: Some(Box::new(TestError {
                message: "TLS handshake failed",
                source: Some(Box::new(TestError {
                    message: "unknown certificate authority",
                    source: None,
                })),
            })),
        };

        assert_eq!(
            error_source_chain(&error),
            vec!["TLS handshake failed", "unknown certificate authority"]
        );
    }

    #[test]
    fn log_url_sanitization_removes_credentials_and_tokens() {
        let url = "https://user:password@example.com/v1/models?api_key=secret#private";
        assert_eq!(sanitized_url_for_log(url), "https://example.com/v1/models");
    }

    #[test]
    fn loopback_base_urls_bypass_the_proxy() {
        for url in [
            "http://localhost:8080/v1",
            "http://LOCALHOST:8080/v1",
            "http://llm.localhost/v1",
            "http://127.0.0.1:8080/v1",
            "http://127.1.2.3/v1",
            "http://[::1]:8080/v1",
            "http://[::ffff:127.0.0.1]:8080/v1",
        ] {
            assert!(is_loopback(url), "{url} should be loopback");
        }
        for url in [
            "https://api.openai.com/v1",
            "http://192.168.1.5:8080/v1",
            "http://[::ffff:192.168.1.5]:8080/v1",
            "http://localhost.example.com/v1",
            "not a URL",
        ] {
            assert!(!is_loopback(url), "{url} should not be loopback");
        }
    }

    #[test]
    fn api_keys_require_https_or_loopback() {
        for url in [
            "http://localhost/v1",
            "http://127.0.0.1/v1",
            "http://[::1]/v1",
            "http://[::ffff:127.0.0.1]/v1",
            "https://example.test/v1",
        ] {
            assert!(create_client(&anthropic_format_provider(url), "test-key").is_ok());
        }
        let provider = anthropic_format_provider("http://example.test/v1");
        assert!(create_client(&provider, "test-key")
            .err()
            .unwrap()
            .contains("cleartext HTTP"));
        assert!(create_client(&provider, "").is_ok());
    }

    #[tokio::test]
    async fn model_requests_do_not_follow_redirects_or_echo_error_bodies() {
        let target = serve_one_response("200 OK", r#"["redirected"]"#).await;
        for status in [
            "301 Moved Permanently",
            "302 Found",
            "307 Temporary Redirect",
            "308 Permanent Redirect",
        ] {
            let headers = format!("{status}\r\nLocation: {target}/models");
            let url = serve_one_response(&headers, "test-key").await;
            let error = fetch_models(&anthropic_format_provider(&url), "test-key".into())
                .await
                .unwrap_err();
            assert_eq!(
                error,
                format!("API request failed with HTTP status {}", &status[..3])
            );
        }
    }

    #[tokio::test]
    async fn bounded_reader_enforces_limit_for_chunked_responses() {
        for size in [MAX_RESPONSE_BYTES, MAX_RESPONSE_BYTES + 1] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let _ = socket.read(&mut [0; 2048]).await.unwrap();
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
                    .await
                    .unwrap();
                let block = "a".repeat(1024);
                for _ in 0..(MAX_RESPONSE_BYTES / block.len()) {
                    socket
                        .write_all(format!("400\r\n{block}\r\n").as_bytes())
                        .await
                        .unwrap();
                }
                if size > MAX_RESPONSE_BYTES {
                    socket.write_all(b"1\r\na\r\n").await.unwrap();
                }
                let _ = socket.write_all(b"0\r\n\r\n").await;
            });
            let response = shared_client(&url).unwrap().get(&url).send().await.unwrap();
            let result = read_bounded_response(response, |_| "transport", || "too large").await;
            if size == MAX_RESPONSE_BYTES {
                assert_eq!(result.unwrap().len(), MAX_RESPONSE_BYTES);
            } else {
                assert_eq!(result.unwrap_err(), "too large");
            }
            server.await.unwrap();
        }
    }

    #[test]
    fn invalid_log_urls_are_not_echoed() {
        assert_eq!(
            sanitized_url_for_log("not a URL containing secret"),
            "<invalid URL>"
        );
    }

    #[tokio::test]
    async fn decode_error_does_not_echo_response_values() {
        let base_url =
            serve_one_response("200 OK", r#"{"choices":"PRIVATE TRANSCRIPTION CONTENT"}"#).await;
        let error = reqwest::get(base_url)
            .await
            .unwrap()
            .json::<ChatCompletionResponse>()
            .await
            .unwrap_err();

        let details = report_reqwest_error("Failed to parse API response", &error);
        assert!(details.contains("kind: decode"));
        assert!(!details.contains("PRIVATE TRANSCRIPTION CONTENT"));
    }

    #[tokio::test]
    async fn raw_error_url_is_not_reintroduced_without_a_source() {
        let base_url = serve_one_response("400 Bad Request", "bad request").await;
        let error = reqwest::get(format!(
            "{base_url}/private?api_key=SECRET_QUERY_TOKEN#private"
        ))
        .await
        .unwrap()
        .error_for_status()
        .unwrap_err();

        let details = report_reqwest_error("Request failed", &error);
        assert!(details.contains(&format!("url: {base_url}/private")));
        assert!(!details.contains("SECRET_QUERY_TOKEN"));
        assert!(!details.contains("#private"));
    }

    #[test]
    fn requests_explicitly_disable_streaming() {
        let json = request_json(ReasoningParams::default());
        assert_eq!(json["stream"], false);
    }

    #[test]
    fn default_reasoning_params_serialize_to_no_fields() {
        let json = request_json(ReasoningParams::default());
        assert!(json.get("reasoning_effort").is_none());
        assert!(json.get("reasoning").is_none());
        assert!(json.get("thinking").is_none());
    }

    #[test]
    fn custom_provider_uses_top_level_reasoning_effort() {
        let params = reasoning_disable_params(&provider("custom", "http://localhost:11434/v1"));
        let json = request_json(params);
        assert_eq!(json["reasoning_effort"], "none");
        assert!(json.get("reasoning").is_none());
        assert!(json.get("thinking").is_none());
    }

    #[test]
    fn openrouter_uses_nested_reasoning_object() {
        let params =
            reasoning_disable_params(&provider("openrouter", "https://openrouter.ai/api/v1"));
        let json = request_json(params);
        assert!(json.get("reasoning_effort").is_none());
        assert_eq!(json["reasoning"]["effort"], "none");
        assert_eq!(json["reasoning"]["exclude"], true);
        assert!(json.get("thinking").is_none());
    }

    #[test]
    fn deepseek_base_url_uses_thinking_disabled() {
        let params = reasoning_disable_params(&provider("custom", "https://api.deepseek.com"));
        let json = request_json(params);
        assert!(json.get("reasoning_effort").is_none());
        assert!(json.get("reasoning").is_none());
        assert_eq!(json["thinking"]["type"], "disabled");
    }

    #[test]
    fn reasoning_params_is_empty_tracks_all_fields() {
        assert!(ReasoningParams::default().is_empty());
        assert!(!ReasoningParams {
            reasoning_effort: Some("none".to_string()),
            ..Default::default()
        }
        .is_empty());
        assert!(!ReasoningParams {
            thinking: Some(serde_json::json!({ "type": "disabled" })),
            ..Default::default()
        }
        .is_empty());
    }

    #[test]
    fn rejection_memo_is_keyed_by_base_url_and_model() {
        let deepseek = provider("custom", "https://api.deepseek.com/");
        let key = endpoint_key(&deepseek, "deepseek-chat");
        assert_eq!(key, "https://api.deepseek.com|deepseek-chat");
        assert!(!is_known_rejected(&key));
        remember_rejection(key.clone());
        assert!(is_known_rejected(&key));
        // A different model on the same endpoint is tracked separately
        assert!(!is_known_rejected(&endpoint_key(&deepseek, "other-model")));
    }

    #[test]
    fn anthropic_format_uses_api_key_headers() {
        let headers = build_headers(
            &anthropic_format_provider("https://example.com/anthropic/v1"),
            "key",
        )
        .unwrap();
        assert_eq!(headers["x-api-key"], "key");
        assert_eq!(headers["anthropic-version"], "2023-06-01");
        assert!(headers.get(AUTHORIZATION).is_none());

        let headers =
            build_headers(&provider("custom", "http://localhost:11434/v1"), "key").unwrap();
        assert_eq!(headers[AUTHORIZATION], "Bearer key");
        assert!(headers.get("x-api-key").is_none());
    }

    #[test]
    fn anthropic_request_carries_required_max_tokens() {
        let request = AnthropicMessagesRequest {
            model: "claude-haiku".to_string(),
            max_tokens: ANTHROPIC_MAX_TOKENS,
            system: "Clean the transcript".to_string(),
            messages: vec![ChatMessage {
                role: "user".to_string(),
                content: "hi".to_string(),
            }],
        };
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(json["max_tokens"], ANTHROPIC_MAX_TOKENS);
        assert_eq!(json["system"], "Clean the transcript");
        assert_eq!(
            json["messages"],
            serde_json::json!([{"role": "user", "content": "hi"}])
        );
        assert!(json.get("stream").is_none());
        assert!(json.get("reasoning_effort").is_none());
    }

    #[test]
    fn anthropic_response_keeps_only_text_blocks() {
        let response: AnthropicMessagesResponse = serde_json::from_str(
            r#"{"content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"Hello"},{"type":"text","text":" world"}]}"#,
        )
        .unwrap();
        assert_eq!(response.into_text().as_deref(), Some("Hello world"));

        let empty: AnthropicMessagesResponse = serde_json::from_str(r#"{"content":[]}"#).unwrap();
        assert_eq!(empty.into_text(), None);
    }

    #[tokio::test]
    async fn anthropic_format_parses_messages_response() {
        let base_url = serve_one_response(
            "200 OK",
            r#"{"type":"message","role":"assistant","content":[{"type":"text","text":"Cleaned text"}]}"#,
        )
        .await;
        let result = send_chat_completion(
            &anthropic_format_provider(&base_url),
            "key".to_string(),
            "claude-haiku",
            "raw text".to_string(),
            "Clean the transcript".to_string(),
            true,
        )
        .await;
        assert_eq!(result, Ok(Some("Cleaned text".to_string())));
    }

    #[tokio::test]
    async fn chat_completion_rejects_truncated_response() {
        let base_url = serve_one_response(
            "200 OK",
            r#"{"choices":[{"message":{"content":"Cut off"},"finish_reason":"length"}]}"#,
        )
        .await;
        let result = send_chat_completion(
            &provider("custom", &base_url),
            "key".to_string(),
            "test-model",
            "raw text".to_string(),
            "Clean the transcript".to_string(),
            false,
        )
        .await;
        assert!(result.unwrap_err().contains("truncated"));
    }

    #[tokio::test]
    async fn anthropic_format_rejects_truncated_response() {
        let base_url = serve_one_response(
            "200 OK",
            r#"{"type":"message","stop_reason":"max_tokens","content":[{"type":"text","text":"Cut off"}]}"#,
        )
        .await;
        let result = send_chat_completion(
            &anthropic_format_provider(&base_url),
            "key".to_string(),
            "claude-haiku",
            "raw text".to_string(),
            "Clean the transcript".to_string(),
            true,
        )
        .await;
        assert!(result.unwrap_err().contains("truncated"));
    }

    #[tokio::test]
    async fn streaming_completion_falls_back_to_plain_json_response() {
        let base_url = serve_one_response(
            "200 OK",
            r#"{"choices":[{"message":{"content":"Привет! Чем помочь?"}}]}"#,
        )
        .await;
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut received = String::new();
        let result = send_chat_completion_stream(
            &provider("custom", &base_url),
            "key".to_string(),
            "test-model",
            "Be concise.".to_string(),
            vec![ChatTurn {
                role: "user".to_string(),
                content: "Привет".to_string(),
            }],
            &cancel,
            |delta| {
                received.push_str(delta);
                true
            },
        )
        .await;
        assert_eq!(result, Ok("Привет! Чем помочь?".to_string()));
        assert_eq!(received, "Привет! Чем помочь?");
    }

    #[test]
    fn merges_streaming_openai_tool_call_deltas() {
        let mut acc = Vec::new();
        let chunk1: Value = serde_json::json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_123",
                        "function": { "name": "read_workspace_file", "arguments": "{\"path\":" }
                    }]
                }
            }]
        });
        let chunk2: Value = serde_json::json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "function": { "arguments": "\"src/lib.rs\"}" }
                    }]
                }
            }]
        });
        merge_openai_tool_call_deltas(&mut acc, &chunk1);
        merge_openai_tool_call_deltas(&mut acc, &chunk2);
        assert_eq!(
            acc,
            vec![ToolCall {
                id: "call_123".to_string(),
                name: "read_workspace_file".to_string(),
                arguments: "{\"path\":\"src/lib.rs\"}".to_string(),
            }]
        );
    }
}
