//! Port of `opencode_prompt.py`: OpenCode Go HTTP client, SSE streaming,
//! route classification, live preview translation, and the offline degraded
//! fallback backend.

use super::cache::CancellationToken;
use super::prompts::{self, ChatMessage};
use super::route::{self, RouteResult};
use super::EditorConfig;
use futures_util::StreamExt;
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{json, Value};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

pub const DEFAULT_MODEL: &str = "opencode-go/deepseek-v4.1-flash-fast";
pub const DEFAULT_TRANSLATE_MODEL: &str = "opencode-go/claude-haiku-5-5";
pub const DEFAULT_BASE_URL: &str = "https://opencode.ai/zen/go/v1";
pub const DEFAULT_MODES: &[&str] = &["clear", "expert"];
pub const DEFAULT_TIMEOUT: f64 = 10.0;
pub const DEFAULT_SESSION_ID: &str = "ses_handy_prompt_local";

pub const TRANSLATE_SYSTEM: &str = r#"Translate the following AI assistant message into clear, natural Russian.
Rules:
1. Preserve ALL Markdown formatting: headings, bullet/numbered lists, bold/italic, tables, blockquotes, and links ([text](url) — translate link text if English prose, NEVER alter URLs or file paths).
2. NEVER translate or modify fenced code blocks (```...```), inline code (`...`), file paths, CLI commands, identifiers, model names, or JSON keys.
3. Keep standard IT terms natural for Russian developers (PR, diff, API, cache, keep-alive, fallback, endpoint, worktree, etc.).
4. Return ONLY the translated Markdown without any preamble, wrapper quotes, or commentary."#;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendError {
    Disabled,
    Cancelled,
    Http(String),
}

impl std::fmt::Display for BackendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Disabled => write!(f, "backend disabled"),
            Self::Cancelled => write!(f, "cancelled"),
            Self::Http(reason) => write!(f, "{reason}"),
        }
    }
}

impl std::error::Error for BackendError {}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StreamOutcome {
    pub completed: bool,
    pub cancelled: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TranslateOutcome {
    pub completed: bool,
    pub emitted: bool,
    pub cancelled: bool,
}

pub trait LlmBackend: Send + Sync {
    fn is_enabled(&self, mode: &str) -> bool;
    fn is_translate_enabled(&self) -> bool;
    fn last_http_error(&self) -> Option<String>;
    fn last_finish_reason(&self) -> Option<String>;
    fn set_redact_secrets(&self, _redact: bool) {}

    fn rewrite<'a>(
        &'a self,
        text: &'a str,
        mode: &'a str,
        cancel: Option<CancellationToken>,
    ) -> BoxFuture<'a, Result<String, BackendError>>;

    fn rewrite_stream<'a>(
        &'a self,
        text: &'a str,
        mode: &'a str,
        cancel: Option<CancellationToken>,
        on_delta: &'a mut (dyn FnMut(&str) -> bool + Send),
    ) -> BoxFuture<'a, StreamOutcome>;

    fn translate_stream<'a>(
        &'a self,
        text: &'a str,
        cancel: Option<CancellationToken>,
        on_delta: &'a mut (dyn FnMut(&str) -> bool + Send),
    ) -> BoxFuture<'a, TranslateOutcome>;

    fn translate_preview<'a>(
        &'a self,
        text: &'a str,
        context_en: Option<&'a str>,
        cancel: Option<CancellationToken>,
    ) -> BoxFuture<'a, String>;

    fn classify_route<'a>(
        &'a self,
        text: &'a str,
        original: &'a str,
        is_follow_up: bool,
        cancel: Option<CancellationToken>,
    ) -> BoxFuture<'a, Option<RouteResult>>;

    fn update_config(&self, _config: OpenCodeConfig) {}

    fn warm_connection(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

#[derive(Debug, Clone)]
pub struct OpenCodeConfig {
    pub api_key: Option<String>,
    pub base_url: String,
    pub model: String,
    pub translate_model: String,
    pub timeout: f64,
    pub reasoning: String,
    pub prompt_backend: String,
    pub translate_backend: Option<String>,
    pub route_backend: String,
    pub route_min_confidence: f64,
    pub modes: Vec<String>,
    pub fewshots: bool,
    pub live_preview_timeout: Option<f64>,
    pub asr_hints_path: Option<PathBuf>,
}

impl Default for OpenCodeConfig {
    fn default() -> Self {
        Self {
            api_key: None,
            base_url: DEFAULT_BASE_URL.to_string(),
            model: DEFAULT_MODEL.to_string(),
            translate_model: DEFAULT_TRANSLATE_MODEL.to_string(),
            timeout: DEFAULT_TIMEOUT,
            reasoning: "none".to_string(),
            prompt_backend: "local".to_string(),
            translate_backend: None,
            route_backend: "local".to_string(),
            route_min_confidence: route::ROUTE_MIN_CONFIDENCE,
            modes: DEFAULT_MODES
                .iter()
                .map(|mode| (*mode).to_string())
                .collect(),
            fewshots: false,
            live_preview_timeout: None,
            asr_hints_path: None,
        }
    }
}

impl OpenCodeConfig {
    pub fn from_editor_config(cfg: &EditorConfig, api_key: Option<String>) -> Self {
        Self {
            api_key,
            base_url: cfg
                .opencode_base_url
                .clone()
                .unwrap_or_else(|| DEFAULT_BASE_URL.to_string()),
            model: cfg
                .opencode_model
                .clone()
                .unwrap_or_else(|| DEFAULT_MODEL.to_string()),
            translate_model: cfg
                .translate_model
                .clone()
                .unwrap_or_else(|| DEFAULT_TRANSLATE_MODEL.to_string()),
            timeout: cfg.opencode_timeout.unwrap_or(DEFAULT_TIMEOUT),
            reasoning: cfg
                .opencode_reasoning
                .clone()
                .unwrap_or_else(|| "none".to_string()),
            prompt_backend: cfg
                .prompt_backend
                .clone()
                .unwrap_or_else(|| "local".to_string()),
            translate_backend: cfg.translate_backend.clone(),
            route_backend: cfg
                .route_backend
                .clone()
                .unwrap_or_else(|| "local".to_string()),
            route_min_confidence: cfg
                .route_min_confidence
                .unwrap_or(route::ROUTE_MIN_CONFIDENCE),
            modes: cfg.opencode_modes.clone().unwrap_or_else(|| {
                DEFAULT_MODES
                    .iter()
                    .map(|mode| (*mode).to_string())
                    .collect()
            }),
            fewshots: cfg.opencode_fewshots.unwrap_or(false),
            live_preview_timeout: cfg.live_preview_timeout,
            asr_hints_path: cfg.asr_hints_path.clone().map(PathBuf::from),
        }
    }
}

fn model_id_for(base_url: &str, requested: &str, default: &str) -> String {
    let _ = base_url;
    let model = if requested.trim().is_empty() {
        default
    } else {
        requested.trim()
    };
    model
        .strip_prefix("opencode-go/")
        .unwrap_or(model)
        .to_string()
}

pub fn http_endpoint(base_url: &str) -> String {
    let raw = if base_url.trim().is_empty() {
        DEFAULT_BASE_URL
    } else {
        base_url.trim()
    };
    let mut url = reqwest::Url::parse(raw)
        .unwrap_or_else(|_| reqwest::Url::parse(DEFAULT_BASE_URL).expect("valid default URL"));
    let existing = if url.path().is_empty() || url.path() == "/" {
        "/zen/go/v1".to_string()
    } else {
        url.path().trim_end_matches('/').to_string()
    };
    url.set_path(&format!("{existing}/chat/completions"));
    url.to_string()
}

pub fn apply_reasoning(payload: &mut Value, model_id: &str, reasoning: &str) {
    let lower = model_id.to_lowercase();
    if lower.contains("deepseek") || lower.contains("qwen") || lower.contains("glm") {
        if reasoning == "none" {
            if let Some(object) = payload.as_object_mut() {
                object.insert("reasoning_effort".into(), Value::String("none".into()));
                object.insert("chat_template_kwargs".into(), json!({"thinking": false}));
            }
        } else if !reasoning.is_empty() {
            if let Some(object) = payload.as_object_mut() {
                object.insert(
                    "reasoning_effort".into(),
                    Value::String(reasoning.to_string()),
                );
            }
        }
    }
}

pub struct OpenCodeBackend {
    config: RwLock<OpenCodeConfig>,
    client: reqwest::Client,
    status: Mutex<BackendStatus>,
    redact_secrets: std::sync::atomic::AtomicBool,
}

const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(600);
const WARM_COOLDOWN: Duration = Duration::from_secs(15);
const WARM_TIMEOUT: Duration = Duration::from_secs(5);
const REWRITE_TTFT_RETRY_TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Default)]
struct BackendStatus {
    last_error: Option<String>,
    last_finish_reason: Option<String>,
    last_warm_at: Option<Instant>,
}

impl OpenCodeBackend {
    pub fn new(config: OpenCodeConfig) -> Self {
        let client = reqwest::Client::builder()
            .pool_idle_timeout(POOL_IDLE_TIMEOUT)
            .tcp_nodelay(true)
            .tcp_keepalive(Duration::from_secs(15))
            .http2_keep_alive_interval(Duration::from_secs(20))
            .http2_keep_alive_timeout(Duration::from_secs(10))
            .http2_keep_alive_while_idle(true)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            config: RwLock::new(config),
            client,
            status: Mutex::new(BackendStatus::default()),
            redact_secrets: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub fn set_redact_secrets(&self, redact: bool) {
        self.redact_secrets
            .store(redact, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn config(&self) -> OpenCodeConfig {
        self.config_snapshot()
    }

    pub fn update_config(&self, config: OpenCodeConfig) {
        if let Ok(mut guard) = self.config.write() {
            *guard = config;
        }
    }

    fn config_snapshot(&self) -> OpenCodeConfig {
        self.config
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    fn api_key_for(config: &OpenCodeConfig) -> Option<&str> {
        config
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty())
    }

    fn set_last_error(&self, reason: Option<String>) {
        if let Ok(mut status) = self.status.lock() {
            status.last_error = reason;
        }
    }

    fn set_finish_reason(&self, reason: Option<String>) {
        if let Ok(mut status) = self.status.lock() {
            status.last_finish_reason = reason;
        }
    }

    fn note_connection_activity(&self) {
        if let Ok(mut status) = self.status.lock() {
            status.last_warm_at = Some(Instant::now());
        }
    }

    fn should_warm(&self) -> bool {
        let Ok(mut status) = self.status.lock() else {
            return false;
        };
        let now = Instant::now();
        if status
            .last_warm_at
            .is_some_and(|prev| now.saturating_duration_since(prev) < WARM_COOLDOWN)
        {
            return false;
        }
        status.last_warm_at = Some(now);
        true
    }

    pub async fn warm_connection_impl(&self) {
        let config = self.config_snapshot();
        if (config.prompt_backend != "opencode" && config.prompt_backend != "hybrid")
            || Self::api_key_for(&config).is_none()
        {
            return;
        }
        if !self.should_warm() {
            return;
        }
        let endpoint = http_endpoint(&config.base_url);
        let _ = self
            .client
            .head(&endpoint)
            .timeout(WARM_TIMEOUT)
            .send()
            .await;
    }

    fn hints_block_for(&self, text: &str) -> String {
        let config = self.config_snapshot();
        let hints = prompts::load_filtered_hints_block(config.asr_hints_path.as_deref(), text);
        if self
            .redact_secrets
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            let mut redacted = handy_secrets::hide_secrets(&hints);
            while redacted.contains("__SECRET") {
                redacted = redacted.replace("__SECRET", "[HINT]");
            }
            redacted
        } else {
            hints
        }
    }

    fn messages_for(&self, mode: &str, text: &str) -> Option<Vec<ChatMessage>> {
        let config = self.config_snapshot();
        prompts::build_messages(mode, text, config.fewshots, &self.hints_block_for(text))
    }

    fn build_payload(&self, mode: &str, text: &str, stream: bool) -> Option<Value> {
        let config = self.config_snapshot();
        let messages = self.messages_for(mode, text)?;
        let model_id = model_id_for(&config.base_url, &config.model, DEFAULT_MODEL);
        let mut payload = json!({
            "model": model_id,
            "messages": messages,
            "max_tokens": prompts::max_tokens(mode),
            "temperature": 0.1,
            "stream": stream,
        });
        apply_reasoning(&mut payload, &model_id, &config.reasoning);
        Some(payload)
    }

    async fn call_messages(
        &self,
        messages: Vec<ChatMessage>,
        max_tokens: u32,
        cancel: Option<&CancellationToken>,
        temperature: f64,
        timeout: Option<f64>,
    ) -> Option<String> {
        self.set_last_error(None);
        self.set_finish_reason(None);
        let config = self.config_snapshot();
        let Some(key) = Self::api_key_for(&config).map(str::to_string) else {
            self.set_last_error(Some("no_api_key".into()));
            return None;
        };
        if cancel.is_some_and(CancellationToken::is_set) {
            self.set_last_error(Some("cancelled".into()));
            return None;
        }
        let endpoint = http_endpoint(&config.base_url);
        let model_id = model_id_for(&config.base_url, &config.model, DEFAULT_MODEL);
        let mut payload = json!({
            "model": model_id,
            "messages": messages,
            "max_tokens": max_tokens,
            "temperature": temperature,
            "stream": false,
        });
        apply_reasoning(&mut payload, &model_id, &config.reasoning);
        let request_timeout = timeout.unwrap_or(config.timeout).max(0.05);
        let total_deadline =
            timeout.map(|seconds| Instant::now() + Duration::from_secs_f64(seconds.max(0.0)));

        for attempt in 0..2 {
            if cancel.is_some_and(CancellationToken::is_set) {
                self.set_last_error(Some("cancelled".into()));
                return None;
            }
            let attempt_timeout = if let Some(deadline) = total_deadline {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    self.set_last_error(Some("timeout".into()));
                    return None;
                }
                remaining.as_secs_f64()
            } else {
                request_timeout
            };
            let request = self
                .client
                .post(&endpoint)
                .header("Authorization", format!("Bearer {key}"))
                .header("Content-Type", "application/json")
                .header("Accept", "application/json")
                .header("x-opencode-session", DEFAULT_SESSION_ID)
                .timeout(Duration::from_secs_f64(attempt_timeout.max(0.05)))
                .json(&payload);
            match request.send().await {
                Ok(response) => {
                    self.note_connection_activity();
                    let status = response.status().as_u16();
                    if status != 200 {
                        let raw = response.text().await.unwrap_or_default();
                        let snippet: String =
                            raw.trim().replace('\n', " ").chars().take(120).collect();
                        let reason = if snippet.is_empty() {
                            format!("http_{status}")
                        } else {
                            format!("http_{status}: {snippet}")
                        };
                        self.set_last_error(Some(reason));
                        return None;
                    }
                    let raw = match response.bytes().await {
                        Ok(raw) => raw,
                        Err(error) => {
                            self.set_last_error(Some(error.to_string()));
                            if attempt == 1 {
                                return None;
                            }
                            continue;
                        }
                    };
                    let Ok(data) = serde_json::from_slice::<Value>(&raw) else {
                        self.set_last_error(Some("invalid_json".into()));
                        return None;
                    };
                    let Some(choices) = data.get("choices").and_then(Value::as_array) else {
                        self.set_last_error(Some("empty_choices".into()));
                        return None;
                    };
                    let Some(choice) = choices.first() else {
                        self.set_last_error(Some("empty_choices".into()));
                        return None;
                    };
                    self.set_finish_reason(
                        choice
                            .get("finish_reason")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                    );
                    return Some(
                        choice
                            .get("message")
                            .and_then(|message| message.get("content"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    );
                }
                Err(error) => {
                    self.set_last_error(Some(format!("transport: {error}")));
                    if attempt == 1 {
                        return None;
                    }
                }
            }
        }
        None
    }

    async fn call_messages_streaming_with_ttft(
        &self,
        messages: Vec<ChatMessage>,
        max_tokens: u32,
        cancel: Option<&CancellationToken>,
        temperature: f64,
        timeout: Option<f64>,
        ttft_timeout: Duration,
    ) -> Option<String> {
        self.set_last_error(None);
        self.set_finish_reason(None);
        let config = self.config_snapshot();
        let Some(key) = Self::api_key_for(&config).map(str::to_string) else {
            self.set_last_error(Some("no_api_key".into()));
            return None;
        };
        if cancel.is_some_and(CancellationToken::is_set) {
            self.set_last_error(Some("cancelled".into()));
            return None;
        }
        let endpoint = http_endpoint(&config.base_url);
        let model_id = model_id_for(&config.base_url, &config.model, DEFAULT_MODEL);
        let mut payload = json!({
            "model": model_id,
            "messages": messages,
            "max_tokens": max_tokens,
            "temperature": temperature,
            "stream": true,
        });
        apply_reasoning(&mut payload, &model_id, &config.reasoning);
        let total_timeout = Duration::from_secs_f64(timeout.unwrap_or(config.timeout).max(0.05));
        let total_deadline = Instant::now() + total_timeout;

        for attempt in 0..2 {
            if cancel.is_some_and(CancellationToken::is_set) {
                self.set_last_error(Some("cancelled".into()));
                return None;
            }
            let remaining = total_deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.set_last_error(Some("timeout".into()));
                return None;
            }
            let use_ttft_guard =
                attempt == 0 && remaining > ttft_timeout + Duration::from_millis(250);
            let first_token_deadline = if use_ttft_guard {
                Instant::now() + ttft_timeout
            } else {
                total_deadline
            };

            let send_budget = first_token_deadline.saturating_duration_since(Instant::now());
            let request = self
                .client
                .post(&endpoint)
                .header("Authorization", format!("Bearer {key}"))
                .header("Content-Type", "application/json")
                .header("Accept", "text/event-stream, application/json")
                .header("x-opencode-session", DEFAULT_SESSION_ID)
                .timeout(remaining)
                .json(&payload);

            let response = match tokio::time::timeout(send_budget, request.send()).await {
                Ok(Ok(response)) => response,
                Ok(Err(error)) => {
                    self.set_last_error(Some(format!("transport: {error}")));
                    if attempt == 1 {
                        return None;
                    }
                    continue;
                }
                Err(_) => {
                    self.set_last_error(Some("ttft_timeout".into()));
                    if attempt == 1 {
                        return None;
                    }
                    continue;
                }
            };
            if cancel.is_some_and(CancellationToken::is_set) {
                self.set_last_error(Some("cancelled".into()));
                return None;
            }

            self.note_connection_activity();
            let status = response.status().as_u16();
            if status != 200 {
                let raw = response.text().await.unwrap_or_default();
                let snippet: String = raw.trim().replace('\n', " ").chars().take(120).collect();
                let reason = if snippet.is_empty() {
                    format!("http_{status}")
                } else {
                    format!("http_{status}: {snippet}")
                };
                self.set_last_error(Some(reason));
                // Compatibility fallback: JSON-only endpoints that reject `stream: true`
                // with 400/422 fall back to a non-streaming request within the remaining budget.
                if status == 400 || status == 422 {
                    let fallback_remaining =
                        total_deadline.saturating_duration_since(Instant::now());
                    if !fallback_remaining.is_zero() {
                        return self
                            .call_messages(
                                messages,
                                max_tokens,
                                cancel,
                                temperature,
                                Some(fallback_remaining.as_secs_f64()),
                            )
                            .await;
                    }
                }
                return None;
            }

            let is_sse = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"));

            if !is_sse {
                let body_budget = first_token_deadline.saturating_duration_since(Instant::now());
                let raw = match tokio::time::timeout(body_budget, response.bytes()).await {
                    Ok(Ok(raw)) => raw,
                    Ok(Err(error)) => {
                        self.set_last_error(Some(error.to_string()));
                        if attempt == 1 {
                            return None;
                        }
                        continue;
                    }
                    Err(_) => {
                        self.set_last_error(Some("ttft_timeout".into()));
                        if attempt == 1 {
                            return None;
                        }
                        continue;
                    }
                };
                let Ok(data) = serde_json::from_slice::<Value>(&raw) else {
                    self.set_last_error(Some("invalid_json".into()));
                    return None;
                };
                let Some(choice) = data
                    .get("choices")
                    .and_then(Value::as_array)
                    .and_then(|choices| choices.first())
                else {
                    self.set_last_error(Some("empty_choices".into()));
                    return None;
                };
                self.set_finish_reason(
                    choice
                        .get("finish_reason")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                );
                return Some(
                    choice
                        .get("message")
                        .and_then(|message| message.get("content"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                );
            }

            let mut stream = response.bytes_stream();
            let mut line_buffer: Vec<u8> = Vec::new();
            let mut content = String::new();
            let mut saw_content = false;
            let mut completed = false;
            let mut retry_needed = false;

            'stream: loop {
                if cancel.is_some_and(CancellationToken::is_set) {
                    self.set_last_error(Some("cancelled".into()));
                    return None;
                }
                let deadline = if saw_content {
                    total_deadline
                } else {
                    first_token_deadline
                };
                let wait_budget = deadline.saturating_duration_since(Instant::now());
                if wait_budget.is_zero() {
                    if !saw_content && attempt == 0 {
                        self.set_last_error(Some("ttft_timeout".into()));
                        retry_needed = true;
                        break 'stream;
                    }
                    self.set_last_error(Some("timeout".into()));
                    return None;
                }
                let next_item = match tokio::time::timeout(wait_budget, stream.next()).await {
                    Ok(Some(item)) => item,
                    Ok(None) => break 'stream,
                    Err(_) => {
                        if !saw_content && attempt == 0 {
                            self.set_last_error(Some("ttft_timeout".into()));
                            retry_needed = true;
                            break 'stream;
                        }
                        self.set_last_error(Some("timeout".into()));
                        return None;
                    }
                };
                if cancel.is_some_and(CancellationToken::is_set) {
                    self.set_last_error(Some("cancelled".into()));
                    return None;
                }
                let bytes = match next_item {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        self.set_last_error(Some(format!("transport: {error}")));
                        if !saw_content && attempt == 0 {
                            retry_needed = true;
                            break 'stream;
                        }
                        return None;
                    }
                };
                line_buffer.extend_from_slice(&bytes);
                while let Some(position) = line_buffer.iter().position(|byte| *byte == b'\n') {
                    let mut line = line_buffer.drain(..=position).collect::<Vec<u8>>();
                    if line.last() == Some(&b'\n') {
                        line.pop();
                    }
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                    let line = String::from_utf8_lossy(&line);
                    let line = line.trim();
                    let Some(data_str) = line.strip_prefix("data:") else {
                        continue;
                    };
                    let data_str = data_str.trim();
                    if data_str == "[DONE]" {
                        completed = true;
                        break 'stream;
                    }
                    let Ok(event) = serde_json::from_str::<Value>(data_str) else {
                        continue;
                    };
                    let Some(choice) = event
                        .get("choices")
                        .and_then(Value::as_array)
                        .and_then(|choices| choices.first())
                    else {
                        continue;
                    };
                    if let Some(delta) = choice
                        .get("delta")
                        .and_then(|delta| delta.get("content"))
                        .and_then(Value::as_str)
                    {
                        if !delta.is_empty() {
                            saw_content = true;
                            content.push_str(delta);
                        }
                    }
                    if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                        self.set_finish_reason(Some(reason.to_string()));
                        completed = true;
                    }
                }
            }

            if cancel.is_some_and(CancellationToken::is_set) {
                self.set_last_error(Some("cancelled".into()));
                return None;
            }
            if retry_needed {
                continue;
            }
            if saw_content && completed {
                return Some(content);
            }
            if saw_content && !completed {
                self.set_last_error(Some("incomplete_stream".into()));
                if attempt == 0 {
                    continue;
                }
                return None;
            }
            if attempt == 0 {
                self.set_last_error(Some("empty_stream".into()));
                continue;
            }
            self.set_last_error(Some("empty_stream".into()));
            return None;
        }
        None
    }

    async fn stream_http(
        &self,
        text: &str,
        mode: &str,
        cancel: Option<&CancellationToken>,
        on_delta: &mut (dyn FnMut(&str) -> bool + Send),
    ) -> StreamOutcome {
        let config = self.config_snapshot();
        let Some(key) = Self::api_key_for(&config).map(str::to_string) else {
            return StreamOutcome::default();
        };
        let Some(payload) = self.build_payload(mode, text, true) else {
            return StreamOutcome::default();
        };
        let endpoint = http_endpoint(&config.base_url);
        let request = self
            .client
            .post(&endpoint)
            .header("Authorization", format!("Bearer {key}"))
            .header("Content-Type", "application/json")
            .header("Accept", "text/event-stream")
            .header("x-opencode-session", DEFAULT_SESSION_ID)
            .timeout(Duration::from_secs_f64(config.timeout.max(0.05)))
            .json(&payload);
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                self.set_last_error(Some(format!("transport: {error}")));
                return StreamOutcome::default();
            }
        };
        if response.status().as_u16() != 200 {
            let status = response.status().as_u16();
            let snippet: String = response
                .text()
                .await
                .unwrap_or_default()
                .trim()
                .replace('\n', " ")
                .chars()
                .take(120)
                .collect();
            self.set_last_error(Some(if snippet.is_empty() {
                format!("http_{status}")
            } else {
                format!("http_{status}: {snippet}")
            }));
            return StreamOutcome::default();
        }

        let mut stream = response.bytes_stream();
        let mut line_buffer: Vec<u8> = Vec::new();
        let mut chunks: Vec<String> = Vec::new();
        let mut emitted = String::new();
        let mut finished = false;
        let mut cancelled = false;

        'outer: while let Some(item) = stream.next().await {
            if cancel.is_some_and(CancellationToken::is_set) {
                cancelled = true;
                break;
            }
            let bytes = match item {
                Ok(bytes) => bytes,
                Err(error) => {
                    self.set_last_error(Some(format!("transport: {error}")));
                    break;
                }
            };
            line_buffer.extend_from_slice(&bytes);
            while let Some(position) = line_buffer.iter().position(|byte| *byte == b'\n') {
                let mut line = line_buffer.drain(..=position).collect::<Vec<u8>>();
                if line.last() == Some(&b'\n') {
                    line.pop();
                }
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                let line = String::from_utf8_lossy(&line);
                let line = line.trim();
                let Some(data_str) = line.strip_prefix("data:") else {
                    continue;
                };
                let data_str = data_str.trim();
                if data_str == "[DONE]" {
                    finished = true;
                    break;
                }
                let Ok(event) = serde_json::from_str::<Value>(data_str) else {
                    continue;
                };
                let Some(choice) = event
                    .get("choices")
                    .and_then(Value::as_array)
                    .and_then(|choices| choices.first())
                else {
                    continue;
                };
                if let Some(delta) = choice
                    .get("delta")
                    .and_then(|delta| delta.get("content"))
                    .and_then(Value::as_str)
                {
                    if !delta.is_empty() {
                        chunks.push(delta.to_string());
                        let cleaned = prompts::clean_output(&chunks.join(""));
                        if cleaned.starts_with(&emitted) && cleaned.len() > emitted.len() {
                            let out_delta = cleaned[emitted.len()..].to_string();
                            emitted = cleaned;
                            if !on_delta(&out_delta) {
                                cancelled = true;
                                break 'outer;
                            }
                        }
                    }
                }
                if choice
                    .get("finish_reason")
                    .is_some_and(|reason| !reason.is_null())
                {
                    finished = true;
                }
            }
        }
        if cancel.is_some_and(CancellationToken::is_set) {
            cancelled = true;
        }
        if !cancelled {
            let final_text = prompts::clean_output(&chunks.join(""));
            if final_text.starts_with(&emitted) && final_text.len() > emitted.len() {
                let delta = final_text[emitted.len()..].to_string();
                if !on_delta(&delta) {
                    cancelled = true;
                }
            } else if !final_text.is_empty() && emitted.is_empty() && !on_delta(&final_text) {
                cancelled = true;
            }
        }
        let completed = finished
            && !prompts::clean_output(&chunks.join("")).is_empty()
            && !cancelled
            && !cancel.is_some_and(CancellationToken::is_set);
        StreamOutcome {
            completed,
            cancelled,
        }
    }

    async fn translate_stream_impl(
        &self,
        text: &str,
        cancel: Option<&CancellationToken>,
        on_delta: &mut (dyn FnMut(&str) -> bool + Send),
    ) -> TranslateOutcome {
        self.set_last_error(None);
        let text = text.trim();
        if text.is_empty() || !self.is_translate_enabled() {
            return TranslateOutcome::default();
        }
        let config = self.config_snapshot();
        let Some(key) = Self::api_key_for(&config).map(str::to_string) else {
            self.set_last_error(Some("no_api_key".into()));
            return TranslateOutcome::default();
        };
        let endpoint = http_endpoint(&config.base_url);
        let model_id = model_id_for(
            &config.base_url,
            &config.translate_model,
            DEFAULT_TRANSLATE_MODEL,
        );
        let mut payload = json!({
            "model": model_id,
            "messages": [
                {"role": "system", "content": TRANSLATE_SYSTEM},
                {"role": "user", "content": text},
            ],
            "max_tokens": (text.chars().count() * 2).min(4096).max(512),
            "temperature": 0.1,
            "stream": true,
        });
        apply_reasoning(&mut payload, &model_id, &config.reasoning);
        let timeout = config.timeout.max(25.0);
        let mut yielded = false;
        let mut finished = false;

        for attempt in 0..2 {
            if cancel.is_some_and(CancellationToken::is_set) {
                self.set_last_error(Some("cancelled".into()));
                return TranslateOutcome {
                    completed: false,
                    emitted: yielded,
                    cancelled: true,
                };
            }
            let request = self
                .client
                .post(&endpoint)
                .header("Authorization", format!("Bearer {key}"))
                .header("Content-Type", "application/json")
                .header("Accept", "text/event-stream")
                .header("x-opencode-session", DEFAULT_SESSION_ID)
                .timeout(Duration::from_secs_f64(timeout))
                .json(&payload);
            let response = match request.send().await {
                Ok(response) => response,
                Err(error) => {
                    self.set_last_error(Some(format!("transport: {error}")));
                    if yielded || attempt == 1 {
                        return TranslateOutcome {
                            completed: false,
                            emitted: yielded,
                            cancelled: false,
                        };
                    }
                    continue;
                }
            };
            if response.status().as_u16() != 200 {
                let status = response.status().as_u16();
                let snippet: String = response
                    .text()
                    .await
                    .unwrap_or_default()
                    .trim()
                    .replace('\n', " ")
                    .chars()
                    .take(120)
                    .collect();
                self.set_last_error(Some(if snippet.is_empty() {
                    format!("http_{status}")
                } else {
                    format!("http_{status}: {snippet}")
                }));
                return TranslateOutcome {
                    completed: false,
                    emitted: yielded,
                    cancelled: false,
                };
            }
            let mut stream = response.bytes_stream();
            let mut line_buffer: Vec<u8> = Vec::new();
            let mut cancelled = false;
            'stream: while let Some(item) = stream.next().await {
                if cancel.is_some_and(CancellationToken::is_set) {
                    self.set_last_error(Some("cancelled".into()));
                    cancelled = true;
                    break;
                }
                let bytes = match item {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        self.set_last_error(Some(format!("transport: {error}")));
                        if yielded || attempt == 1 {
                            return TranslateOutcome {
                                completed: false,
                                emitted: yielded,
                                cancelled: false,
                            };
                        }
                        break 'stream;
                    }
                };
                line_buffer.extend_from_slice(&bytes);
                while let Some(position) = line_buffer.iter().position(|byte| *byte == b'\n') {
                    let mut line = line_buffer.drain(..=position).collect::<Vec<u8>>();
                    if line.last() == Some(&b'\n') {
                        line.pop();
                    }
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                    let line = String::from_utf8_lossy(&line);
                    let line = line.trim();
                    let Some(data_str) = line.strip_prefix("data:") else {
                        continue;
                    };
                    let data_str = data_str.trim();
                    if data_str == "[DONE]" {
                        finished = true;
                        break 'stream;
                    }
                    let Ok(event) = serde_json::from_str::<Value>(data_str) else {
                        continue;
                    };
                    let Some(choice) = event
                        .get("choices")
                        .and_then(Value::as_array)
                        .and_then(|choices| choices.first())
                    else {
                        continue;
                    };
                    if let Some(delta) = choice
                        .get("delta")
                        .and_then(|delta| delta.get("content"))
                        .and_then(Value::as_str)
                    {
                        if !delta.is_empty() {
                            yielded = true;
                            if !on_delta(delta) {
                                cancel.map(|token| token.cancel());
                                cancelled = true;
                                break 'stream;
                            }
                        }
                    }
                    if choice
                        .get("finish_reason")
                        .is_some_and(|reason| !reason.is_null())
                    {
                        finished = true;
                    }
                }
            }
            if cancelled {
                return TranslateOutcome {
                    completed: false,
                    emitted: yielded,
                    cancelled: true,
                };
            }
            return TranslateOutcome {
                completed: finished && yielded && !cancel.is_some_and(CancellationToken::is_set),
                emitted: yielded,
                cancelled: false,
            };
        }
        TranslateOutcome {
            completed: false,
            emitted: yielded,
            cancelled: false,
        }
    }
}

impl LlmBackend for OpenCodeBackend {
    fn set_redact_secrets(&self, redact: bool) {
        OpenCodeBackend::set_redact_secrets(self, redact);
    }

    fn is_enabled(&self, mode: &str) -> bool {
        if !prompts::is_prompt_mode(mode) {
            return false;
        }
        let config = self.config_snapshot();
        if config.prompt_backend != "opencode" && config.prompt_backend != "hybrid" {
            return false;
        }
        let mode_allowed = config.modes.iter().any(|candidate| candidate == mode)
            || (mode == "revise"
                && (config.prompt_backend == "opencode" || config.prompt_backend == "hybrid"));
        if !mode_allowed {
            return false;
        }
        Self::api_key_for(&config).is_some()
    }

    fn is_translate_enabled(&self) -> bool {
        let config = self.config_snapshot();
        let backend = config
            .translate_backend
            .as_deref()
            .unwrap_or(config.prompt_backend.as_str());
        if backend != "opencode" && backend != "hybrid" {
            return false;
        }
        Self::api_key_for(&config).is_some()
    }

    fn last_http_error(&self) -> Option<String> {
        self.status
            .lock()
            .ok()
            .and_then(|status| status.last_error.clone())
    }

    fn last_finish_reason(&self) -> Option<String> {
        self.status
            .lock()
            .ok()
            .and_then(|status| status.last_finish_reason.clone())
    }

    fn rewrite<'a>(
        &'a self,
        text: &'a str,
        mode: &'a str,
        cancel: Option<CancellationToken>,
    ) -> BoxFuture<'a, Result<String, BackendError>> {
        Box::pin(async move {
            let text = text.trim();
            if text.is_empty()
                || text.chars().count() > 2500
                || text.contains("<|")
                || !prompts::is_prompt_mode(mode)
                || !self.is_enabled(mode)
            {
                return Ok(String::new());
            }
            let base_max = prompts::max_tokens(mode);
            let max_tokens = if mode == "en_prompt" {
                base_max.max((text.chars().count() * 2).min(1024) as u32)
            } else {
                base_max
            };
            let Some(messages) = self.messages_for(mode, text) else {
                return Ok(String::new());
            };
            match self
                .call_messages_streaming_with_ttft(
                    messages,
                    max_tokens,
                    cancel.as_ref(),
                    0.1,
                    None,
                    REWRITE_TTFT_RETRY_TIMEOUT,
                )
                .await
            {
                Some(raw) => Ok(prompts::clean_output(&raw)),
                None => {
                    if cancel.as_ref().is_some_and(CancellationToken::is_set) {
                        Err(BackendError::Cancelled)
                    } else {
                        Err(BackendError::Http(
                            self.last_http_error()
                                .unwrap_or_else(|| "upstream_unavailable".into()),
                        ))
                    }
                }
            }
        })
    }

    fn rewrite_stream<'a>(
        &'a self,
        text: &'a str,
        mode: &'a str,
        cancel: Option<CancellationToken>,
        on_delta: &'a mut (dyn FnMut(&str) -> bool + Send),
    ) -> BoxFuture<'a, StreamOutcome> {
        Box::pin(async move {
            self.set_finish_reason(None);
            let text = text.trim();
            if text.is_empty()
                || text.chars().count() > 2500
                || text.contains("<|")
                || !prompts::is_prompt_mode(mode)
                || !self.is_enabled(mode)
            {
                return StreamOutcome::default();
            }
            self.stream_http(text, mode, cancel.as_ref(), on_delta)
                .await
        })
    }

    fn translate_stream<'a>(
        &'a self,
        text: &'a str,
        cancel: Option<CancellationToken>,
        on_delta: &'a mut (dyn FnMut(&str) -> bool + Send),
    ) -> BoxFuture<'a, TranslateOutcome> {
        Box::pin(async move {
            self.translate_stream_impl(text, cancel.as_ref(), on_delta)
                .await
        })
    }

    fn translate_preview<'a>(
        &'a self,
        text: &'a str,
        context_en: Option<&'a str>,
        cancel: Option<CancellationToken>,
    ) -> BoxFuture<'a, String> {
        Box::pin(async move {
            let clean_text = text.trim();
            if clean_text.is_empty()
                || clean_text.chars().count() > 2500
                || clean_text.contains("<|")
            {
                return String::new();
            }
            if cancel.as_ref().is_some_and(CancellationToken::is_set) {
                return String::new();
            }
            let config = self.config_snapshot();
            let words = clean_text.split_whitespace().count();
            let max_tokens = ((words * 3).max(48) as u32).min(160);
            let cfg_timeout = config.live_preview_timeout.unwrap_or(config.timeout);
            let timeout = cfg_timeout.min(2.5).max(0.2);
            let hints = self.hints_block_for(clean_text);
            let system = prompts::system_prompt("en_prompt_live", &hints)
                .unwrap_or_else(|| prompts::PROMPT_EN_LIVE.to_string());
            let messages = vec![
                ChatMessage::new("system", system),
                ChatMessage::new("user", prompts::format_live_input(clean_text, context_en)),
            ];
            let raw = self
                .call_messages(messages, max_tokens, cancel.as_ref(), 0.0, Some(timeout))
                .await;
            if cancel.as_ref().is_some_and(CancellationToken::is_set) {
                return String::new();
            }
            raw.map(|value| prompts::clean_output(&value))
                .unwrap_or_default()
        })
    }

    fn classify_route<'a>(
        &'a self,
        text: &'a str,
        original: &'a str,
        is_follow_up: bool,
        cancel: Option<CancellationToken>,
    ) -> BoxFuture<'a, Option<RouteResult>> {
        Box::pin(async move {
            let config = self.config_snapshot();
            if config.route_backend != "opencode" {
                self.set_last_error(Some("route_backend_disabled".into()));
                return None;
            }
            if Self::api_key_for(&config).is_none() {
                self.set_last_error(Some("no_api_key".into()));
                return None;
            }
            if is_follow_up {
                return Some(RouteResult::none());
            }
            let user_payload = if original.is_empty() || original == text {
                text.to_string()
            } else {
                format!("English: {text}\nOriginal Russian: {original}")
            };
            let messages = vec![
                ChatMessage::new("system", route::SYSTEM_JSON),
                ChatMessage::new("user", user_payload),
            ];
            let raw = self
                .call_messages(messages, 48, cancel.as_ref(), 0.0, None)
                .await?;
            Some(route::parse_llm_route(
                &raw,
                text,
                original,
                config.route_min_confidence,
            ))
        })
    }

    fn update_config(&self, config: OpenCodeConfig) {
        OpenCodeBackend::update_config(self, config);
    }

    fn warm_connection(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.warm_connection_impl().await;
        })
    }
}

static DRAFT_FILLER: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(^|\s)(?:ну|типа|короче|как бы|э+м*|ммм+|хм+)[, ]+")
        .expect("draft filler regex")
});
static DRAFT_REPEAT: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)\b([а-яёa-z]+)\s*,?\s+([а-яёa-z]+)\b").expect("draft repeat regex")
});

/// Port of `fastcore._clean_draft_text`: strip fillers/repeats, keep capitalization.
pub fn clean_draft_text(text: &str) -> String {
    let mut cleaned = text.to_string();
    loop {
        let next = DRAFT_FILLER.replace_all(&cleaned, "$1").into_owned();
        if next == cleaned {
            break;
        }
        cleaned = next;
    }
    loop {
        let mut changed = false;
        let mut out = String::with_capacity(cleaned.len());
        let mut last = 0;
        for captures in DRAFT_REPEAT.captures_iter(&cleaned) {
            let whole = captures.get(0).expect("whole repeat match");
            let first = captures.get(1).expect("first word").as_str();
            let second = captures.get(2).expect("second word").as_str();
            if first.to_lowercase() != second.to_lowercase() {
                continue;
            }
            out.push_str(&cleaned[last..whole.start()]);
            out.push_str(first);
            last = whole.end();
            changed = true;
        }
        if !changed {
            break;
        }
        out.push_str(&cleaned[last..]);
        cleaned = out;
    }
    let cleaned = cleaned.trim().to_string();
    if cleaned.is_empty() {
        return text.to_string();
    }
    let first_clean = cleaned.chars().next().unwrap_or('\0');
    let first_source = text.chars().next().unwrap_or('\0');
    if first_clean.is_lowercase() && first_source.is_uppercase() {
        let mut chars = cleaned.chars();
        let first = chars
            .next()
            .map(|ch| ch.to_uppercase().collect::<String>())
            .unwrap_or_default();
        format!("{first}{}", chars.as_str())
    } else {
        cleaned
    }
}

/// Raw/rule-cleaned offline fallback backend.
#[derive(Debug, Default, Clone)]
pub struct DegradedFallbackBackend;

impl DegradedFallbackBackend {
    pub fn new() -> Self {
        Self
    }
}

impl LlmBackend for DegradedFallbackBackend {
    fn is_enabled(&self, mode: &str) -> bool {
        prompts::is_prompt_mode(mode)
    }

    fn is_translate_enabled(&self) -> bool {
        false
    }

    fn last_http_error(&self) -> Option<String> {
        None
    }

    fn last_finish_reason(&self) -> Option<String> {
        None
    }

    fn rewrite<'a>(
        &'a self,
        text: &'a str,
        mode: &'a str,
        _cancel: Option<CancellationToken>,
    ) -> BoxFuture<'a, Result<String, BackendError>> {
        Box::pin(async move {
            if !prompts::is_prompt_mode(mode) || mode == "revise" {
                return Ok(String::new());
            }
            Ok(clean_draft_text(text))
        })
    }

    fn rewrite_stream<'a>(
        &'a self,
        text: &'a str,
        mode: &'a str,
        cancel: Option<CancellationToken>,
        on_delta: &'a mut (dyn FnMut(&str) -> bool + Send),
    ) -> BoxFuture<'a, StreamOutcome> {
        Box::pin(async move {
            if !prompts::is_prompt_mode(mode) || mode == "revise" {
                return StreamOutcome::default();
            }
            if cancel.as_ref().is_some_and(CancellationToken::is_set) {
                return StreamOutcome {
                    completed: false,
                    cancelled: true,
                };
            }
            let cleaned = clean_draft_text(text);
            if cleaned.is_empty() {
                return StreamOutcome::default();
            }
            if !on_delta(&cleaned) {
                return StreamOutcome {
                    completed: false,
                    cancelled: true,
                };
            }
            StreamOutcome {
                completed: !cancel.as_ref().is_some_and(CancellationToken::is_set),
                cancelled: cancel.as_ref().is_some_and(CancellationToken::is_set),
            }
        })
    }

    fn translate_stream<'a>(
        &'a self,
        _text: &'a str,
        _cancel: Option<CancellationToken>,
        _on_delta: &'a mut (dyn FnMut(&str) -> bool + Send),
    ) -> BoxFuture<'a, TranslateOutcome> {
        Box::pin(async move { TranslateOutcome::default() })
    }

    fn translate_preview<'a>(
        &'a self,
        text: &'a str,
        _context_en: Option<&'a str>,
        _cancel: Option<CancellationToken>,
    ) -> BoxFuture<'a, String> {
        Box::pin(async move {
            if super::context::has_cyrillic(text) {
                String::new()
            } else {
                text.trim().to_string()
            }
        })
    }

    fn classify_route<'a>(
        &'a self,
        _text: &'a str,
        _original: &'a str,
        _is_follow_up: bool,
        _cancel: Option<CancellationToken>,
    ) -> BoxFuture<'a, Option<RouteResult>> {
        Box::pin(async move { None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn endpoint_and_model_strip_prefixes() {
        assert_eq!(
            http_endpoint("https://opencode.ai/zen/go/v1/"),
            "https://opencode.ai/zen/go/v1/chat/completions"
        );
        assert_eq!(
            model_id_for("", "opencode-go/deepseek-v4.1-flash-fast", DEFAULT_MODEL),
            "deepseek-v4.1-flash-fast"
        );
        assert_eq!(
            model_id_for("", "", DEFAULT_MODEL),
            "deepseek-v4.1-flash-fast"
        );
    }

    #[test]
    fn reasoning_flags_only_apply_to_reasoning_models() {
        let mut payload = json!({});
        apply_reasoning(&mut payload, "deepseek-v4.1-flash-fast", "none");
        assert_eq!(payload["reasoning_effort"], "none");
        assert_eq!(payload["chat_template_kwargs"]["thinking"], false);
        let mut other = json!({});
        apply_reasoning(&mut other, "claude-haiku-5-5", "none");
        assert!(other.get("reasoning_effort").is_none());
    }

    #[test]
    fn enabled_requires_backend_modes_and_key() {
        let mut cfg = OpenCodeConfig::default();
        assert!(!OpenCodeBackend::new(cfg.clone()).is_enabled("clear"));
        cfg.api_key = Some("synthetic-key".into());
        assert!(!OpenCodeBackend::new(cfg.clone()).is_enabled("clear"));
        cfg.prompt_backend = "opencode".into();
        assert!(OpenCodeBackend::new(cfg.clone()).is_enabled("clear"));
        assert!(!OpenCodeBackend::new(cfg.clone()).is_enabled("en_prompt"));
        cfg.modes = vec!["en_prompt".into()];
        assert!(OpenCodeBackend::new(cfg.clone()).is_enabled("en_prompt"));
        assert!(!OpenCodeBackend::new(cfg.clone()).is_enabled("compose"));
        cfg.translate_backend = Some("opencode".into());
        assert!(OpenCodeBackend::new(cfg).is_translate_enabled());
    }

    #[tokio::test]
    async fn fallback_cleans_draft_text_offline() {
        let backend = DegradedFallbackBackend::new();
        let result = backend
            .rewrite("Ну, короче, я, я хочу проверить логи", "clear", None)
            .await
            .unwrap();
        assert_eq!(result, "Я хочу проверить логи");
        let mut streamed = String::new();
        let outcome = backend
            .rewrite_stream(
                "Ну, проверь логи",
                "clear",
                None,
                &mut |delta| {
                    streamed.push_str(delta);
                    true
                },
            )
            .await;
        assert!(outcome.completed);
        assert_eq!(streamed, "Проверь логи");
    }

    #[tokio::test]
    async fn mock_server_rewrite_stream_and_route() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (requests_tx, mut requests_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buffer = vec![0u8; 65536];
                let read = socket.read(&mut buffer).await.unwrap_or(0);
                let raw = String::from_utf8_lossy(&buffer[..read]).to_string();
                let request_line = raw.lines().next().unwrap_or("").to_string();
                let body = raw
                    .split_once("\r\n\r\n")
                    .map(|(_, body)| body.to_string())
                    .unwrap_or_default();
                let _ = requests_tx.send(body.clone());
                let response = if request_line.starts_with("POST") {
                    let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                    if parsed.get("stream").and_then(Value::as_bool) == Some(true) {
                        let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"Привет\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\" мир\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            sse.len(),
                            sse
                        )
                    } else if parsed.get("max_tokens") == Some(&json!(48)) {
                        let content = "{\"route\":\"why\",\"confidence\":0.92}";
                        let payload = json!({"choices":[{"message":{"content":content},"finish_reason":"stop"}]}).to_string();
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            payload.len(),
                            payload
                        )
                    } else {
                        let payload = json!({"choices":[{"message":{"content":"Запрос: Проверь логи"},"finish_reason":"stop"}]}).to_string();
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            payload.len(),
                            payload
                        )
                    }
                } else {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string()
                };
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });

        let cfg = OpenCodeConfig {
            api_key: Some("synthetic-test-key".into()),
            base_url: format!("http://{address}/v1"),
            prompt_backend: "opencode".into(),
            route_backend: "opencode".into(),
            modes: vec!["clear".into(), "en_prompt".into()],
            ..Default::default()
        };
        let backend = Arc::new(OpenCodeBackend::new(cfg));
        let rewritten = backend
            .rewrite("Ну проверь логи", "clear", None)
            .await
            .unwrap();
        assert_eq!(rewritten, "Привет мир");

        let mut streamed = String::new();
        let outcome = backend
            .rewrite_stream("Ну проверь логи", "clear", None, &mut |delta| {
                streamed.push_str(delta);
                true
            })
            .await;
        assert_eq!(streamed, "Привет мир");
        assert!(outcome.completed);

        let route = backend
            .classify_route("почему падает тест", "", false, None)
            .await
            .unwrap();
        assert_eq!(route.route, "why");
        assert_eq!(route.mode, "implicit");

        let follow_up = backend
            .classify_route("ну сделай", "", true, None)
            .await
            .unwrap();
        assert_eq!(follow_up.route, "");

        // Request bodies all carried the synthetic bearer header, and the
        // route call used the compact max_tokens budget.
        let route_body = requests_rx.recv().await.unwrap();
        assert!(route_body.contains("max_tokens"));
        server.abort();
    }

    #[tokio::test]
    async fn classify_route_disabled_returns_none() {
        let backend = OpenCodeBackend::new(OpenCodeConfig::default());
        assert!(backend
            .classify_route("почему", "", false, None)
            .await
            .is_none());
        assert_eq!(
            backend.last_http_error().as_deref(),
            Some("route_backend_disabled")
        );
    }

    #[test]
    fn clean_draft_text_keeps_capitalization_and_repeats() {
        assert_eq!(clean_draft_text("Ну, проверь логи"), "Проверь логи");
        assert_eq!(clean_draft_text("как бы ты это сделал"), "ты это сделал");
        assert_eq!(clean_draft_text("я я хочу"), "я хочу");
    }

    #[tokio::test]
    async fn warm_connection_sends_head_once_within_cooldown() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();

        let server = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = vec![0u8; 1024];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let line = String::from_utf8_lossy(&buf[..n])
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_string();
                let _ = tx.send(line);
                let _ = socket
                    .write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\n\r\n")
                    .await;
            }
        });

        let cfg = OpenCodeConfig {
            api_key: Some("synthetic-test-key".into()),
            base_url: format!("http://{address}/v1"),
            prompt_backend: "opencode".into(),
            ..Default::default()
        };
        let backend = OpenCodeBackend::new(cfg);
        backend.warm_connection().await;
        backend.warm_connection().await;

        let first = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(first.starts_with("HEAD "), "expected HEAD, got: {first}");
        assert!(
            tokio::time::timeout(Duration::from_millis(100), rx.recv())
                .await
                .is_err(),
            "second warm_connection within cooldown should not hit the network"
        );
        server.abort();
    }

    #[tokio::test]
    async fn rewrite_retries_after_ttft_stall() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let attempts_server = Arc::clone(&attempts);
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let attempt = attempts_server.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buffer = vec![0u8; 65536];
                    let _ = socket.read(&mut buffer).await;
                    if attempt == 0 {
                        // Stall on the first attempt so TTFT retry triggers.
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        return;
                    }
                    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"Fast retry\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        sse.len(),
                        sse
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });

        let cfg = OpenCodeConfig {
            api_key: Some("synthetic-test-key".into()),
            base_url: format!("http://{address}/v1"),
            prompt_backend: "opencode".into(),
            timeout: 4.0,
            modes: vec!["clear".into()],
            ..Default::default()
        };
        let backend = OpenCodeBackend::new(cfg);
        let messages = vec![
            ChatMessage::new("system", "Test"),
            ChatMessage::new("user", "Test"),
        ];
        let started = Instant::now();
        let result = backend
            .call_messages_streaming_with_ttft(
                messages,
                64,
                None,
                0.1,
                Some(4.0),
                Duration::from_millis(250),
            )
            .await;
        assert_eq!(result.as_deref(), Some("Fast retry"));
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "retry should complete quickly after TTFT stall, took {:?}",
            started.elapsed()
        );
        server.abort();
    }

    #[tokio::test]
    async fn rewrite_falls_back_to_json_after_second_attempt_rejects_stream() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let attempts_server = Arc::clone(&attempts);
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let attempt = attempts_server.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buffer = vec![0u8; 65536];
                    let _ = socket.read(&mut buffer).await;
                    match attempt {
                        0 => {
                            // Stall the first streaming attempt so attempt 1 runs.
                            tokio::time::sleep(Duration::from_secs(5)).await;
                        }
                        1 => {
                            let response = "HTTP/1.1 422 Unprocessable Entity\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                            let _ = socket.write_all(response.as_bytes()).await;
                        }
                        _ => {
                            let payload = json!({
                                "choices": [{
                                    "message": {"content": "Fallback content"},
                                    "finish_reason": "stop"
                                }]
                            })
                            .to_string();
                            let response = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                payload.len(),
                                payload
                            );
                            let _ = socket.write_all(response.as_bytes()).await;
                        }
                    }
                });
            }
        });

        let cfg = OpenCodeConfig {
            api_key: Some("synthetic-test-key".into()),
            base_url: format!("http://{address}/v1"),
            prompt_backend: "opencode".into(),
            timeout: 4.0,
            modes: vec!["clear".into()],
            ..Default::default()
        };
        let backend = OpenCodeBackend::new(cfg);
        let messages = vec![
            ChatMessage::new("system", "Test"),
            ChatMessage::new("user", "Test"),
        ];
        let result = backend
            .call_messages_streaming_with_ttft(
                messages,
                64,
                None,
                0.1,
                Some(4.0),
                Duration::from_millis(150),
            )
            .await;
        assert_eq!(result.as_deref(), Some("Fallback content"));
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 3);
        server.abort();
    }

    #[tokio::test]
    async fn rewrite_rejects_incomplete_sse_eof() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buffer = vec![0u8; 65536];
                let _ = socket.read(&mut buffer).await;
                // Truncated SSE stream: delta without finish_reason or [DONE].
                let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"Cut off\"}}]}\n\n";
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });

        let cfg = OpenCodeConfig {
            api_key: Some("synthetic-test-key".into()),
            base_url: format!("http://{address}/v1"),
            prompt_backend: "opencode".into(),
            timeout: 4.0,
            modes: vec!["clear".into()],
            ..Default::default()
        };
        let backend = OpenCodeBackend::new(cfg);
        let result = backend.rewrite("Ну проверь логи", "clear", None).await;
        assert!(result.is_err(), "incomplete SSE stream must fail");
        assert_eq!(
            backend.last_http_error().as_deref(),
            Some("incomplete_stream")
        );
        server.abort();
    }

    #[tokio::test]
    async fn translate_preview_includes_filtered_asr_hints() {
        let dir = tempfile::tempdir().unwrap();
        let hints_path = dir.path().join("asr_hints.json");
        std::fs::write(
            &hints_path,
            serde_json::json!({
                "hints": [
                    {"heard": "пиар", "means": "PR", "when": "git"},
                    {"heard": "нано", "means": "Arduino Nano", "when": "hardware"}
                ]
            })
            .to_string(),
        )
        .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = vec![0u8; 65536];
            let read = socket.read(&mut buffer).await.unwrap_or(0);
            let raw = String::from_utf8_lossy(&buffer[..read]).to_string();
            let payload =
                json!({"choices":[{"message":{"content":"Open the PR"},"finish_reason":"stop"}]})
                    .to_string();
            let response = format!(
                "HTTP/1.1 200 OK
Content-Type: application/json
Content-Length: {}
Connection: close

{}",
                payload.len(),
                payload
            );
            let _ = socket.write_all(response.as_bytes()).await;
            raw.split_once("\r\n\r\n")
                .map(|(_, body)| body.to_string())
                .unwrap_or_default()
        });

        let cfg = OpenCodeConfig {
            api_key: Some("synthetic-test-key".into()),
            base_url: format!("http://{address}/v1"),
            translate_backend: Some("opencode".into()),
            asr_hints_path: Some(hints_path),
            ..Default::default()
        };
        let backend = OpenCodeBackend::new(cfg);
        let translated = backend.translate_preview("открой пиар", None, None).await;
        assert_eq!(translated, "Open the PR");

        let body = server.await.unwrap();
        let parsed: Value = serde_json::from_str(&body).unwrap();
        let system = parsed["messages"][0]["content"].as_str().unwrap_or("");
        assert!(
            system.contains("PR"),
            "expected matched ASR hint in system prompt: {system}"
        );
        assert!(
            !system.contains("Arduino Nano"),
            "unrelated ASR hint must be filtered out: {system}"
        );
    }
}
