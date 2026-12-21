//! Glasshouse compatibility HTTP/1.1 loopback listener.
//!
//! Preserves the exact local contract consumed by `useHandyPrompt.ts`:
//! `t3code://app` origin handling, session-token-prefixed bodies, one-use
//! digest-bound tickets, chunked plaintext streaming, and the `204`/`409`
//! live-preview distinction. Handy's Control API bearer is never exposed here:
//! Glasshouse authenticates with the per-boot session token or bearer token
//! stored for the editor itself.

use super::opencode::{StreamOutcome, TranslateOutcome};
use super::prompts;
use super::route::RouteResult;
use super::{EditorService, PreviewOutcome};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::channel;
use tokio::sync::watch;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tokio::time::{timeout, timeout_at, Duration};

const MAX_HEADERS: usize = 16 * 1024;
const MAX_READ_BODY: usize = 128 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_CONNECTIONS: usize = 64;
const STREAM_CHANNEL_CAPACITY: usize = 32;

pub struct GlasshouseServer {
    address: SocketAddr,
    shutdown: watch::Sender<bool>,
    task: Mutex<Option<JoinHandle<()>>>,
    connections: Arc<Mutex<Vec<JoinHandle<()>>>>,
    service: Arc<EditorService>,
}

impl GlasshouseServer {
    pub async fn start(service: Arc<EditorService>, port: u16) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
        let address = listener.local_addr()?;
        if address.port() == 0 {
            return Err(io::Error::new(
                io::ErrorKind::AddrNotAvailable,
                "listener bound to port 0",
            ));
        }
        service.set_bound_port(address.port());
        service.ensure_session_file(true);
        let (shutdown, mut shutdown_rx) = watch::channel(false);
        let service_clone = Arc::clone(&service);
        let connections = Arc::new(Mutex::new(Vec::new()));
        let connections_for_loop = Arc::clone(&connections);
        let task = tokio::spawn(async move {
            let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((socket, _)) => {
                                let Ok(permit) = Arc::clone(&permits).acquire_owned().await else {
                                    break;
                                };
                                let service = Arc::clone(&service_clone);
                                let handle = tokio::spawn(async move {
                                    let _permit = permit;
                                    let _ = handle_connection(service, socket).await;
                                });
                                connections_for_loop
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                                    .push(handle);
                            }
                            Err(_) => break,
                        }
                    }
                }
            }
        });
        Ok(Self {
            address,
            shutdown,
            task: Mutex::new(Some(task)),
            connections,
            service,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }

    pub fn port(&self) -> u16 {
        self.address.port()
    }

    pub fn service(&self) -> &Arc<EditorService> {
        &self.service
    }

    pub async fn shutdown(&self) {
        let _ = self.shutdown.send(true);
        let task = self
            .task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(task) = task {
            task.abort();
            let _ = task.await;
        }
        let handles = {
            let mut connections = self
                .connections
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *connections)
        };
        for handle in handles {
            handle.abort();
            let _ = handle.await;
        }
        self.service.clear_session_file();
    }
}

impl Drop for GlasshouseServer {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
        if let Some(task) = self
            .task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            task.abort();
        }
        let handles = {
            let mut connections = self
                .connections
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *connections)
        };
        for handle in handles {
            handle.abort();
        }
    }
}

struct HttpRequest {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
    content_length: i64,
}

impl HttpRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }

    fn path(&self) -> &str {
        self.target
            .split_once('?')
            .map(|(path, _)| path)
            .unwrap_or(&self.target)
    }
}

async fn read_request(stream: &mut TcpStream) -> io::Result<Option<HttpRequest>> {
    let mut data = Vec::new();
    let mut buffer = [0u8; 4096];
    let head = timeout(IO_TIMEOUT, async {
        loop {
            let count = stream.read(&mut buffer).await?;
            if count == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "incomplete HTTP headers",
                ));
            }
            data.extend_from_slice(&buffer[..count]);
            if let Some(offset) = data.windows(4).position(|window| window == b"\r\n\r\n") {
                return Ok(offset + 4);
            }
            if data.len() >= MAX_HEADERS {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "headers too large",
                ));
            }
        }
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "headers timed out"))??;

    let mut headers_array = [httparse::EMPTY_HEADER; 64];
    let mut parsed = httparse::Request::new(&mut headers_array);
    parsed
        .parse(&data[..head])
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    let method = parsed.method.unwrap_or_default().to_string();
    let target = parsed
        .path
        .filter(|path| path.starts_with('/') && !path.starts_with("//"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "expected origin-form target"))?
        .to_string();
    let mut headers = HashMap::new();
    for header in parsed.headers.iter() {
        let name = header.name.to_ascii_lowercase();
        let value = String::from_utf8_lossy(header.value)
            .trim_matches([' ', '\t'])
            .to_string();
        headers.insert(name, value);
    }
    let content_length = headers
        .get("content-length")
        .map(|value| value.trim().parse::<i64>().unwrap_or(-1))
        .unwrap_or(0);
    let mut body = Vec::new();
    let already = &data[head..];
    if content_length > MAX_READ_BODY as i64 {
        // Large declared bodies are rejected by endpoint size checks; do not
        // block reading them here.
    } else if content_length > 0 {
        let length = content_length as usize;
        body.extend_from_slice(&already[..already.len().min(length)]);
        let mut remaining = length.saturating_sub(body.len());
        // One total deadline covers the whole body, not each individual read.
        let deadline = tokio::time::Instant::now() + IO_TIMEOUT;
        while remaining > 0 {
            let count = timeout_at(deadline, stream.read(&mut buffer))
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "body timed out"))??;
            if count == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "incomplete HTTP body",
                ));
            }
            let take = count.min(remaining);
            body.extend_from_slice(&buffer[..take]);
            remaining -= take;
        }
    }
    Ok(Some(HttpRequest {
        method,
        target,
        headers,
        body,
        content_length,
    }))
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        422 => "Unprocessable Entity",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    }
}

async fn write_response_bytes(stream: &mut TcpStream, bytes: &[u8]) -> io::Result<()> {
    timeout(IO_TIMEOUT, stream.write_all(bytes)).await??;
    let _ = stream.flush().await;
    Ok(())
}

async fn reply_json(
    stream: &mut TcpStream,
    status: u16,
    body: &Value,
    cors_origin: Option<&str>,
) -> io::Result<()> {
    let payload = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let mut head = format!("HTTP/1.1 {status} {}\r\n", reason_phrase(status));
    if let Some(origin) = cors_origin {
        head.push_str(&format!("Access-Control-Allow-Origin: {origin}\r\n"));
    }
    head.push_str("Cache-Control: no-store\r\n");
    head.push_str("Content-Type: application/json; charset=utf-8\r\n");
    head.push_str(&format!("Content-Length: {}\r\n", payload.len()));
    head.push_str("Connection: close\r\n\r\n");
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(&payload);
    write_response_bytes(stream, &bytes).await
}

async fn send_empty(stream: &mut TcpStream, status: u16) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status} {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        reason_phrase(status)
    );
    write_response_bytes(stream, head.as_bytes()).await
}

async fn send_text(stream: &mut TcpStream, text: &str, origin: &str) -> io::Result<()> {
    let body = text.as_bytes();
    let head = format!(
        "HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: {origin}\r\nCache-Control: no-store\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(body);
    write_response_bytes(stream, &bytes).await
}

async fn send_chunked_headers(stream: &mut TcpStream, origin: &str) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: {origin}\r\nCache-Control: no-store\r\nContent-Type: text/plain; charset=utf-8\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
    );
    write_response_bytes(stream, head.as_bytes()).await
}

async fn write_chunk(stream: &mut TcpStream, data: &str) -> io::Result<bool> {
    if data.is_empty() {
        return Ok(true);
    }
    let bytes = data.as_bytes();
    let mut frame = format!("{:x}\r\n", bytes.len()).into_bytes();
    frame.extend_from_slice(bytes);
    frame.extend_from_slice(b"\r\n");
    match write_response_bytes(stream, &frame).await {
        Ok(()) => Ok(true),
        Err(_) => Ok(false),
    }
}

async fn finish_chunked(stream: &mut TcpStream) -> io::Result<()> {
    write_response_bytes(stream, b"0\r\n\r\n").await
}

async fn send_stream_delta(
    sender: &tokio::sync::mpsc::Sender<String>,
    delta: String,
    cancel: &super::cache::CancellationToken,
) -> bool {
    if cancel.is_set() {
        return false;
    }
    tokio::select! {
        result = sender.send(delta) => result.is_ok(),
        _ = wait_for_cancel(cancel) => false,
    }
}

async fn wait_for_cancel(cancel: &super::cache::CancellationToken) {
    while !cancel.is_set() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn ct_equal(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    bool::from(left.ct_eq(right))
}

fn authorized(request: &HttpRequest, service: &EditorService) -> bool {
    if request
        .header("origin")
        .is_some_and(|origin| !origin.is_empty())
    {
        return false;
    }
    if service.bearer_token.is_empty() {
        return false;
    }
    let Some(header) = request.header("authorization") else {
        return false;
    };
    let expected = format!("Bearer {}", service.bearer_token);
    ct_equal(header.as_bytes(), expected.as_bytes())
}

fn origin_host_ok(request: &HttpRequest, service: &EditorService) -> bool {
    let host = request.header("host").unwrap_or("");
    if host != service.expected_host() {
        return false;
    }
    match request.header("origin") {
        None => true,
        Some(origin) => *origin == service.origin,
    }
}

fn split_first_newline(raw: &str) -> Option<(&str, &str)> {
    raw.split_once('\n')
}

async fn handle_connection(service: Arc<EditorService>, mut stream: TcpStream) -> io::Result<()> {
    let _ = stream.set_nodelay(true);
    let received = Instant::now();
    let request = match read_request(&mut stream).await {
        Ok(Some(request)) => request,
        Ok(None) => return Ok(()),
        Err(_) => {
            let _ = reply_json(&mut stream, 400, &json!({}), None).await;
            return Ok(());
        }
    };

    let path = request.path().to_string();
    match request.method.as_str() {
        "GET" => handle_get(&service, &mut stream, &request, &path).await,
        "POST" => handle_post(&service, &mut stream, request, &path, received).await,
        _ => reply_json(&mut stream, 400, &json!({}), None).await,
    }
}

async fn handle_get(
    service: &Arc<EditorService>,
    stream: &mut TcpStream,
    request: &HttpRequest,
    path: &str,
) -> io::Result<()> {
    if !authorized(request, service) {
        return reply_json(stream, 401, &json!({}), None).await;
    }
    if path == "/status" {
        return reply_json(stream, 200, &service.status(), None).await;
    }
    let models: Vec<Value> = service
        .models()
        .into_iter()
        .map(|model| json!({"id": model, "object": "model", "owned_by": "local"}))
        .collect();
    reply_json(
        stream,
        200,
        &json!({"object": "list", "data": models}),
        None,
    )
    .await
}

async fn handle_post(
    service: &Arc<EditorService>,
    stream: &mut TcpStream,
    request: HttpRequest,
    path: &str,
    received: Instant,
) -> io::Result<()> {
    // Session-token-prefixed Glasshouse endpoints (no bearer auth, origin checked).
    if matches!(
        path,
        "/voice/original"
            | "/voice/original_meta"
            | "/voice/context"
            | "/voice/translate"
            | "/voice/prompt"
    ) || path == "/voice/route"
        || path.starts_with("/voice/route?")
    {
        return handle_session_endpoint(service, stream, request, path, received).await;
    }

    if path == "/voice/register" {
        if !authorized(&request, service) {
            return reply_json(stream, 401, &json!({}), None).await;
        }
        let raw_text = if request.content_length > 0
            && request.content_length <= 8000
            && request.body.len() == request.content_length as usize
        {
            String::from_utf8_lossy(&request.body).to_string()
        } else {
            String::new()
        };
        service.handle_voice_register(&raw_text, received).await;
        return reply_json(stream, 200, &json!({}), None).await;
    }

    if path == "/v1/live/translate-preview" {
        if !authorized(&request, service) {
            return reply_json(stream, 401, &json!({}), None).await;
        }
        if request.header("host") != Some(service.expected_host().as_str()) {
            return reply_json(stream, 403, &json!({}), None).await;
        }
        let size = request.content_length;
        if !(size > 0 && size <= 16384) {
            return reply_json(stream, 400, &json!({}), None).await;
        }
        let Ok(Value::Object(payload)) = serde_json::from_slice::<Value>(&request.body) else {
            return reply_json(stream, 400, &json!({}), None).await;
        };
        let Some(raw_text) = payload.get("text").and_then(Value::as_str) else {
            return reply_json(stream, 400, &json!({}), None).await;
        };
        let raw_ctx = match payload.get("context_en") {
            None => Some(""),
            Some(Value::Null) => None,
            Some(Value::String(value)) => Some(value.as_str()),
            Some(_) => return reply_json(stream, 400, &json!({}), None).await,
        };
        if raw_text.contains("<|") || raw_ctx.unwrap_or("").contains("<|") {
            return reply_json(stream, 400, &json!({}), None).await;
        }
        return match service.handle_live_preview(raw_text, raw_ctx).await {
            PreviewOutcome::Empty204 => send_empty(stream, 204).await,
            PreviewOutcome::Busy409 => reply_json(stream, 409, &json!({}), None).await,
            PreviewOutcome::Json(value) => reply_json(stream, 200, &value, None).await,
        };
    }

    if path == "/memory/event" {
        if !authorized(&request, service) {
            return reply_json(stream, 401, &json!({}), None).await;
        }
        let size = request.content_length;
        if !(size > 0 && size <= 16384) {
            return reply_json(stream, 400, &json!({}), None).await;
        }
        let Ok(Value::Object(object)) = serde_json::from_slice::<Value>(&request.body) else {
            return reply_json(stream, 400, &json!({}), None).await;
        };
        let event = Value::Object(object);
        if event.as_object().is_some_and(|object| {
            object.len() == 1 && object.get("clear").and_then(Value::as_bool) == Some(true)
        }) {
            let result = service.memory.exchange(Some(&event));
            return reply_json(
                stream,
                200,
                &json!({"event": result.unwrap_or(Value::Null)}),
                None,
            )
            .await;
        }
        let Some(object) = event.as_object() else {
            return reply_json(stream, 400, &json!({}), None).await;
        };
        let digest = object.get("digest").and_then(Value::as_str).unwrap_or("");
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return reply_json(stream, 400, &json!({}), None).await;
        }
        if object.contains_key("hits") {
            let profile_ok = matches!(
                object.get("profile").and_then(Value::as_str),
                Some("general" | "code")
            );
            let hits_ok = match object.get("hits") {
                Some(Value::Array(pairs)) => pairs.iter().all(|pair| {
                    matches!(pair, Value::Array(items) if items.len() == 2 && items.iter().all(|item| item.as_str().is_some()))
                }),
                _ => false,
            };
            if !profile_ok || !hits_ok {
                return reply_json(stream, 400, &json!({}), None).await;
            }
        }
        let result = service.memory.exchange(Some(&event));
        return reply_json(
            stream,
            200,
            &json!({"event": result.unwrap_or(Value::Null)}),
            None,
        )
        .await;
    }

    if path == "/v1/chat/completions" {
        if !authorized(&request, service) {
            return reply_json(stream, 401, &json!({}), None).await;
        }
        let size = request.content_length;
        if !(size > 0 && size <= 65536) {
            return reply_json(stream, 400, &json!({}), None).await;
        }
        let Ok(Value::Object(payload)) = serde_json::from_slice::<Value>(&request.body) else {
            return reply_json(stream, 400, &json!({}), None).await;
        };
        let Some(model) = payload.get("model").and_then(Value::as_str) else {
            return reply_json(stream, 400, &json!({}), None).await;
        };
        if !service.models().iter().any(|candidate| candidate == model) {
            return reply_json(stream, 400, &json!({}), None).await;
        }
        let Some(message) = payload
            .get("messages")
            .and_then(Value::as_array)
            .and_then(|messages| messages.last())
            .and_then(Value::as_object)
        else {
            return reply_json(stream, 400, &json!({}), None).await;
        };
        if message.get("role").and_then(Value::as_str) != Some("user") {
            return reply_json(stream, 400, &json!({}), None).await;
        }
        let Some(content) = message.get("content").and_then(Value::as_str) else {
            return reply_json(stream, 400, &json!({}), None).await;
        };
        return match service
            .handle_chat_completion(received, model, content)
            .await
        {
            Ok(response) => reply_json(stream, 200, &response, None).await,
            Err(()) => reply_json(stream, 503, &json!({}), None).await,
        };
    }

    // Unknown POST: mirror the catch-all auth + 400 behavior.
    if !authorized(&request, service) {
        return reply_json(stream, 401, &json!({}), None).await;
    }
    reply_json(stream, 400, &json!({}), None).await
}

async fn handle_session_endpoint(
    service: &Arc<EditorService>,
    stream: &mut TcpStream,
    request: HttpRequest,
    path: &str,
    received: Instant,
) -> io::Result<()> {
    let origin = service.origin.as_str();
    let cors = Some(origin);

    if path == "/voice/route" || path.starts_with("/voice/route?") {
        if !origin_host_ok(&request, service) || request.content_length != 128 {
            return reply_json(stream, 403, &json!({}), cors).await;
        }
        if request.body.len() != 128 {
            return reply_json(stream, 400, &json!({}), cors).await;
        }
        let ticket = &request.body[..64];
        let digest = &request.body[64..];
        if !digest
            .iter()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return reply_json(stream, 400, &json!({}), cors).await;
        }
        let Ok(digest_hex) = std::str::from_utf8(digest) else {
            return reply_json(stream, 400, &json!({}), cors).await;
        };
        let outcome = service.handoff.take_with_ticket_full(ticket, digest_hex);
        if !outcome.nonce_matched || outcome.text.as_deref().is_none_or(str::is_empty) {
            return reply_json(stream, 403, &json!({}), cors).await;
        }
        let text = outcome.text.clone().unwrap_or_default();
        let original = outcome.original.clone();
        let is_follow_up = request.header("x-handy-follow-up") == Some("1")
            || request.target.contains("follow_up=1");
        let accept_json = request.header("accept") == Some("application/json");

        async fn send_route(
            service: &Arc<EditorService>,
            stream: &mut TcpStream,
            text: &str,
            result: Option<RouteResult>,
            is_follow_up: bool,
            accept_json: bool,
            cors: Option<&str>,
        ) -> io::Result<()> {
            let mut normalized = match result {
                Some(result) => result,
                None => RouteResult::none(),
            };
            if is_follow_up && normalized.mode != "explicit" {
                normalized = RouteResult::none();
            }
            let origin = cors.unwrap_or("");
            if accept_json {
                let timings = service.stage_timings_for(text);
                let body = json!({
                    "route": normalized.route,
                    "mode": normalized.mode,
                    "confidence": normalized.confidence,
                    "timings": timings,
                });
                reply_json(stream, 200, &body, cors).await
            } else {
                send_text(stream, &normalized.route, origin).await
            }
        }

        if is_follow_up {
            let quick = super::route::quick_detailed(&text, &original);
            if let Some(quick) = quick.filter(|result| result.mode == "explicit") {
                return send_route(service, stream, &text, Some(quick), true, accept_json, cors)
                    .await;
            }
            return send_route(service, stream, &text, None, true, accept_json, cors).await;
        }

        if let Some(pre) = service
            .handoff
            .read_preroute_async(digest_hex, outcome.event.as_ref(), outcome.value.clone())
            .await
        {
            return send_route(service, stream, &text, Some(pre), false, accept_json, cors).await;
        }
        let started = Instant::now();
        let quick = super::route::quick_detailed(&text, &original);
        let ([remote_text, remote_original], _) = service.redact_remote_fields([&text, &original]);
        let result = match quick {
            Some(quick) => quick,
            None => match service
                .backend
                .classify_route(&remote_text, &remote_original, false, None)
                .await
            {
                Some(result) => result,
                None => service
                    .local_backend
                    .classify_route(&text, &original, false, None)
                    .await
                    .unwrap_or_else(RouteResult::none),
            },
        };
        service
            .stages
            .record(&text, &[("routingMs", super::context::elapsed_ms(started))]);
        return send_route(
            service,
            stream,
            &text,
            Some(result),
            false,
            accept_json,
            cors,
        )
        .await;
    }

    // All other session endpoints require origin, host, size, and token.
    let max_size: i64 = if path == "/voice/prompt" { 8192 } else { 65536 };
    if !origin_host_ok(&request, service)
        || !(request.content_length > 66 && request.content_length <= max_size)
    {
        return reply_json(stream, 403, &json!({}), cors).await;
    }
    if request.body.len() != request.content_length as usize {
        return reply_json(stream, 400, &json!({}), cors).await;
    }
    let raw = String::from_utf8_lossy(&request.body).to_string();

    if path == "/voice/prompt" {
        let mut parts = raw.splitn(3, '\n');
        let (Some(token), Some(mode), Some(text)) = (parts.next(), parts.next(), parts.next())
        else {
            return reply_json(stream, 403, &json!({}), cors).await;
        };
        if !ct_equal(token.as_bytes(), service.session_token.as_bytes())
            || !prompts::is_prompt_mode(mode)
        {
            return reply_json(stream, 403, &json!({}), cors).await;
        }
        let text = text.trim().to_string();
        if text.is_empty() || text.chars().count() > 2500 || text.contains("<|") {
            return reply_json(stream, 400, &json!({}), cors).await;
        }
        if prompts::is_draft_mode(mode) {
            if mode == "revise" && !prompts::valid_revision(&text) {
                return reply_json(stream, 400, &json!({}), cors).await;
            }
            return match service
                .draft_prompt(mode, &text, super::cache::CancellationToken::new())
                .await
            {
                Ok(amended) => send_text(stream, &amended, origin).await,
                Err(_) => reply_json(stream, 422, &json!({}), cors).await,
            };
        }
        service.preview.begin_final_work();
        service.cancel_preroute();
        if let Some(cached) = service.prompt_cache_get(mode, &text) {
            let _ = send_text(stream, &cached, origin).await;
            if mode == "clear" {
                service.schedule_bg_prompt(&text, "expert");
            }
            return Ok(());
        }
        let use_opencode = service.backend.is_enabled(mode);
        let wait_timeout = if use_opencode {
            Duration::from_secs(8)
        } else {
            Duration::from_millis(350)
        };
        if let Some(cached) = service.wait_bg_prompt(mode, &text, wait_timeout).await {
            let _ = send_text(stream, &cached, origin).await;
            if mode == "clear" {
                service.schedule_bg_prompt(&text, "expert");
            }
            return Ok(());
        }
        service.cancel_bg_prompt(None);
        if send_chunked_headers(stream, origin).await.is_err() {
            return Ok(());
        }
        let cancel = super::cache::CancellationToken::new();
        let (sender, mut receiver) = channel::<String>(STREAM_CHANNEL_CAPACITY);
        let (producer_tx, mut producer_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let worker_cancel = cancel.clone();
        let worker_service = Arc::clone(service);
        let worker_mode = mode.to_string();
        let worker_text = text.to_string();
        let worker = tokio::spawn(async move {
            let delta_cancel = worker_cancel.clone();
            let mut on_delta = |delta: &str| {
                if delta.is_empty() {
                    return !delta_cancel.is_set();
                }
                if delta_cancel.is_set() {
                    return false;
                }
                producer_tx.send(delta.to_string()).is_ok()
            };
            worker_service
                .prompt_stream(&worker_mode, &worker_text, worker_cancel, &mut on_delta)
                .await
        });
        let forward_cancel = cancel.clone();
        let forwarder = tokio::spawn(async move {
            while let Some(delta) = producer_rx.recv().await {
                if !send_stream_delta(&sender, delta, &forward_cancel).await {
                    break;
                }
            }
        });
        let mut chunks = Vec::new();
        let mut disconnected = false;
        while let Some(delta) = receiver.recv().await {
            if delta.is_empty() {
                continue;
            }
            if !write_chunk(stream, &delta).await.unwrap_or(false) {
                cancel.cancel();
                disconnected = true;
                break;
            }
            chunks.push(delta);
        }
        if disconnected {
            receiver.close();
            worker.abort();
            forwarder.abort();
            return Ok(());
        }
        let outcome = match worker.await {
            Ok(outcome) => outcome,
            Err(_) => StreamOutcome::default(),
        };
        let _ = forwarder.await;
        let _ = finish_chunked(stream).await;
        if outcome.completed && !cancel.is_set() {
            let full = prompts::clean_output(&chunks.join(""));
            if !full.is_empty() {
                service.prompt_cache_put(mode, &text, &full);
                if mode == "clear" {
                    service.schedule_bg_prompt(&text, "expert");
                }
            }
        }
        return Ok(());
    }

    let Some((token, rest)) = split_first_newline(&raw) else {
        return reply_json(stream, 403, &json!({}), cors).await;
    };
    if !ct_equal(token.as_bytes(), service.session_token.as_bytes()) {
        return reply_json(stream, 403, &json!({}), cors).await;
    }

    if path == "/voice/context" {
        let terms = service.context_terms_async(rest).await;
        return match terms {
            Some(terms) => reply_json(stream, 200, &json!({"terms": terms}), cors).await,
            None => reply_json(stream, 403, &json!({}), cors).await,
        };
    }

    if path == "/voice/original" || path == "/voice/original_meta" {
        let text = rest.trim();
        if path == "/voice/original" {
            let original = service.original_for(text);
            return send_text(stream, &original, origin).await;
        }
        let meta = service.original_meta(text);
        return reply_json(stream, 200, &meta, cors).await;
    }

    if path == "/voice/translate" {
        let text = rest.trim().to_string();
        if text.is_empty() {
            return reply_json(stream, 400, &json!({}), cors).await;
        }
        let started = Instant::now();
        if let Some(cached) = service.translate_cache_get(&text) {
            service.stages.record(
                &text,
                &[("translationMs", super::context::elapsed_ms(started))],
            );
            return send_text(stream, &cached, origin).await;
        }
        let cancel = super::cache::CancellationToken::new();
        let (sender, mut receiver) = channel::<String>(STREAM_CHANNEL_CAPACITY);
        let (producer_tx, mut producer_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let worker_cancel = cancel.clone();
        let worker_service = Arc::clone(service);
        let worker_text = text.clone();
        let worker = tokio::spawn(async move {
            let delta_cancel = worker_cancel.clone();
            let mut on_delta = |delta: &str| {
                if delta.is_empty() {
                    return !delta_cancel.is_set();
                }
                if delta_cancel.is_set() {
                    return false;
                }
                producer_tx.send(delta.to_string()).is_ok()
            };
            worker_service
                .translate_stream_redacted(&worker_text, worker_cancel, &mut on_delta)
                .await
        });
        let forward_cancel = cancel.clone();
        let forwarder = tokio::spawn(async move {
            while let Some(delta) = producer_rx.recv().await {
                if !send_stream_delta(&sender, delta, &forward_cancel).await {
                    break;
                }
            }
        });
        let mut chunks = Vec::new();
        let mut headers_sent = false;
        let mut disconnected = false;
        while let Some(delta) = receiver.recv().await {
            if delta.is_empty() {
                continue;
            }
            if !headers_sent {
                if send_chunked_headers(stream, origin).await.is_err() {
                    cancel.cancel();
                    disconnected = true;
                    break;
                }
                headers_sent = true;
            }
            if !write_chunk(stream, &delta).await.unwrap_or(false) {
                cancel.cancel();
                disconnected = true;
                break;
            }
            chunks.push(delta);
        }
        if disconnected {
            receiver.close();
            worker.abort();
            forwarder.abort();
            return Ok(());
        }
        let outcome: TranslateOutcome = match worker.await {
            Ok(outcome) => outcome,
            Err(_) => TranslateOutcome::default(),
        };
        let _ = forwarder.await;
        if !headers_sent {
            if cancel.is_set() {
                return Ok(());
            }
            let reason = service.backend_error_reason();
            return reply_json(stream, 502, &json!({"error": reason}), cors).await;
        }
        let _ = finish_chunked(stream).await;
        if outcome.completed && !cancel.is_set() {
            let full = chunks.join("").trim().to_string();
            if !full.is_empty() {
                service.stages.record(
                    &text,
                    &[("translationMs", super::context::elapsed_ms(started))],
                );
                service.translate_cache_put(&text, &full);
            }
        }
        return Ok(());
    }

    // Unreachable due to the path prefilter.
    let _ = received;
    reply_json(stream, 403, &json!({}), cors).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::expand_tilde;
    use crate::{EditorConfig, EditorPaths};
    use handy_secrets::SecretStore;
    use serde_json::json;
    use std::sync::Arc;

    fn test_config(overrides: Value) -> EditorConfig {
        let mut config = EditorConfig {
            port: 0,
            model: "Qwen3-4B-Instruct-2507-4bit".into(),
            token: Some("d".repeat(64)),
            prompt_backend: Some("local".into()),
            post_process_backend: Some("local".into()),
            post_process_mode: Some("clear".into()),
            route_backend: Some("local".into()),
            persist_cache: Some(false),
            preroute_without_ticket: Some(false),
            preroute_only_t3: Some(false),
            lazy_local_model: Some(true),
            ..Default::default()
        };
        if let Value::Object(object) = overrides {
            for (key, value) in object {
                match key.as_str() {
                    "post_process_mode" => {
                        config.post_process_mode = value.as_str().map(str::to_string)
                    }
                    "live_preview_translate_enabled" => {
                        config.live_preview_translate_enabled = value.as_bool()
                    }
                    "live_preview_allow_cold_load" => {
                        config.live_preview_allow_cold_load = value.as_bool()
                    }
                    "post_process_backend" => {
                        config.post_process_backend = value.as_str().map(str::to_string)
                    }
                    "prompt_backend" => config.prompt_backend = value.as_str().map(str::to_string),
                    "route_backend" => config.route_backend = value.as_str().map(str::to_string),
                    "ticket_dir" => config.ticket_dir = value.as_str().map(str::to_string),
                    "origin" => config.origin = value.as_str().map(str::to_string),
                    "projects_dir" => config.projects_dir = value.as_str().map(str::to_string),
                    "bg_prompt_enabled" => config.bg_prompt_enabled = value.as_bool(),
                    "opencode_api_key" => {
                        config.opencode_api_key = value.as_str().map(str::to_string)
                    }
                    "opencode_modes" => {
                        config.opencode_modes = value.as_array().map(|items| {
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                    }
                    "opencode_timeout" => config.opencode_timeout = value.as_f64(),
                    "opencode_base_url" => {
                        config.opencode_base_url = value.as_str().map(str::to_string)
                    }
                    "translate_model" => {
                        config.translate_model = value.as_str().map(str::to_string)
                    }
                    "opencode_model" => config.opencode_model = value.as_str().map(str::to_string),
                    "post_process_app_modes" => {
                        if let Value::Object(map) = value {
                            for (key, value) in map {
                                if let Some(value) = value.as_str() {
                                    config.post_process_app_modes.insert(key, value.to_string());
                                }
                            }
                        }
                    }
                    "direct_slash_commands" => config.direct_slash_commands = value.as_bool(),
                    "lazy_local_model" => config.lazy_local_model = value.as_bool(),
                    "persist_cache" => config.persist_cache = value.as_bool(),
                    "notify_original_on_translate" => {
                        config.notify_original_on_translate = value.as_bool()
                    }
                    _ => {}
                }
            }
        }
        config
    }

    struct TestServer {
        server: GlasshouseServer,
        service: Arc<EditorService>,
        _tmp: tempfile::TempDir,
    }

    async fn start_test_server(overrides: Value) -> TestServer {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let base = root.join("LocalEditor");
        let hooks = root.join("hooks");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::create_dir_all(&hooks).unwrap();
        let config = test_config(overrides);
        let service = Arc::new(EditorService::new(
            config,
            EditorPaths::new(base, hooks),
            SecretStore::memory(),
        ));
        let server = GlasshouseServer::start(Arc::clone(&service), 0)
            .await
            .expect("bind ephemeral port");
        TestServer {
            server,
            service,
            _tmp: tmp,
        }
    }

    async fn raw_request(
        server: &GlasshouseServer,
        method: &str,
        target: &str,
        body: &[u8],
        headers: &[(&str, &str)],
    ) -> (u16, HashMap<String, String>, Vec<u8>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = TcpStream::connect(server.local_addr()).await.unwrap();
        let mut request = format!("{method} {target} HTTP/1.1\r\n");
        let mut has_host = false;
        for (name, value) in headers {
            if name.eq_ignore_ascii_case("host") {
                has_host = true;
            }
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        if !has_host {
            request.push_str(&format!("Host: 127.0.0.1:{}\r\n", server.port()));
        }
        if !headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        {
            request.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        request.push_str("Connection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        stream.write_all(body).await.unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let text = String::from_utf8_lossy(&raw).to_string();
        let (head, rest) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        let mut lines = head.lines();
        let status = lines
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok())
            .unwrap_or(0);
        let mut parsed_headers = HashMap::new();
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                parsed_headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
            }
        }
        let body_bytes = if parsed_headers
            .get("transfer-encoding")
            .is_some_and(|value| value.contains("chunked"))
        {
            decode_chunked(rest.as_bytes())
        } else {
            rest.as_bytes().to_vec()
        };
        (status, parsed_headers, body_bytes)
    }

    fn first_secret_placeholder(text: &str) -> Option<String> {
        secret_placeholders(text).into_iter().next()
    }

    fn secret_placeholders(text: &str) -> Vec<String> {
        let mut placeholders = Vec::new();
        let mut rest = text;
        while let Some(start) = rest.find("__SECRET") {
            let candidate = &rest[start..];
            let bytes = candidate.as_bytes();
            let mut end = "__SECRET".len();
            while end < bytes.len() && bytes[end] == b'_' {
                end += 1;
            }
            let digits_start = end;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if end > digits_start && candidate[end..].starts_with("__") {
                placeholders.push(candidate[..end + 2].to_string());
                rest = &candidate[end + 2..];
            } else {
                let mut chars = candidate.chars();
                chars.next();
                rest = chars.as_str();
            }
        }
        placeholders
    }

    fn decode_chunked(mut data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let Some(position) = data.windows(2).position(|w| w == b"\r\n") else {
                break;
            };
            let size_line = String::from_utf8_lossy(&data[..position]);
            let Ok(size) = usize::from_str_radix(size_line.trim(), 16) else {
                break;
            };
            data = &data[position + 2..];
            if size == 0 {
                break;
            }
            if data.len() < size + 2 {
                break;
            }
            out.extend_from_slice(&data[..size]);
            data = &data[size + 2..];
        }
        out
    }

    fn auth_headers(service: &EditorService) -> Vec<(String, String)> {
        vec![(
            "Authorization".into(),
            format!("Bearer {}", service.bearer_token),
        )]
    }

    async fn request_with_auth(
        server: &GlasshouseServer,
        service: &EditorService,
        method: &str,
        target: &str,
        body: &[u8],
    ) -> (u16, HashMap<String, String>, Vec<u8>) {
        let headers = auth_headers(service);
        let borrowed: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        raw_request(server, method, target, body, &borrowed).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn status_auth_origin_and_models_contract() {
        let test = start_test_server(json!({})).await;
        let server = &test.server;
        let service = &test.service;

        let (status, headers, _) = raw_request(server, "GET", "/status", b"", &[]).await;
        assert_eq!(status, 401);
        assert_eq!(
            headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );

        let (status, _, _) = raw_request(
            server,
            "GET",
            "/status",
            b"",
            &[
                ("Authorization", &format!("Bearer {}", service.bearer_token)),
                ("Origin", "https://evil.example"),
            ],
        )
        .await;
        assert_eq!(status, 401);

        let (status, _, body) = request_with_auth(server, service, "GET", "/status", b"").await;
        assert_eq!(status, 200);
        let status_json: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(status_json["prompt_backend"], "local");
        assert_eq!(status_json["post_process_backend"], "local");
        assert_eq!(status_json["ticket_enabled"], false);

        let (status, _, body) = request_with_auth(server, service, "GET", "/v1/models", b"").await;
        assert_eq!(status, 200);
        let models: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(models["object"], "list");
        assert!(models["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|model| model["id"] == "Qwen3-4B-Instruct-2507-4bit"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn session_token_is_distinct_from_control_bearer_and_written_0600() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let ticket_dir = root.join("dist");
        std::fs::create_dir_all(&ticket_dir).unwrap();
        let base = root.join("LocalEditor");
        let hooks = root.join("hooks");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::create_dir_all(&hooks).unwrap();
        let config = test_config(json!({
            "ticket_dir": ticket_dir.to_string_lossy(),
            "origin": "t3code://app"
        }));
        let service = Arc::new(EditorService::new(
            config,
            EditorPaths::new(base, hooks),
            SecretStore::memory(),
        ));
        assert_eq!(service.session_token.len(), 64);
        assert_ne!(service.session_token, service.bearer_token);
        let session_file = ticket_dir.join("handy-session.json");
        assert!(
            !session_file.exists(),
            "session file is published only after a successful bind"
        );
        let server = GlasshouseServer::start(Arc::clone(&service), 0)
            .await
            .unwrap();
        assert!(session_file.exists());
        let content: Value =
            serde_json::from_str(&std::fs::read_to_string(&session_file).unwrap()).unwrap();
        assert_eq!(content["token"], service.session_token);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&session_file)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        // The editor bearer token must not unlock Glasshouse session endpoints.
        let wrong_body = format!("{}\nabc", service.bearer_token);
        let (status, _, _) = raw_request(
            &server,
            "POST",
            "/voice/context",
            wrong_body.as_bytes(),
            &[("Origin", "t3code://app")],
        )
        .await;
        assert_eq!(status, 403);
        server.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn context_original_meta_and_origin_validation() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let projects = root.join("projects");
        let project = projects.join("car");
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::write(
            project.join(".git/HEAD"),
            "ref: refs/heads/feat/ContextCheck\n",
        )
        .unwrap();
        let base = root.join("LocalEditor");
        let hooks = root.join("hooks");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::write(
            base.join("asr_hints.json"),
            json!({"hints": [{"heard": "пиар", "means": "PR", "when": "git"}]}).to_string(),
        )
        .unwrap();
        std::fs::write(
            base.join("originals.json"),
            json!({"check the logs": "Проверь логи"}).to_string(),
        )
        .unwrap();
        let config = test_config(json!({
            "origin": "t3code://app",
            "projects_dir": projects.to_string_lossy(),
            "persist_cache": true,
            "post_process_mode": "en_prompt",
            "post_process_backend": "local"
        }));
        let service = Arc::new(EditorService::new(
            config,
            EditorPaths::new(base, hooks),
            SecretStore::memory(),
        ));
        let server = GlasshouseServer::start(Arc::clone(&service), 0)
            .await
            .unwrap();

        let ctx_body = format!("{}\n{}", service.session_token, project.display());
        let (status, headers, body) = raw_request(
            &server,
            "POST",
            "/voice/context",
            ctx_body.as_bytes(),
            &[("Origin", "t3code://app")],
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(
            headers
                .get("access-control-allow-origin")
                .map(String::as_str),
            Some("t3code://app")
        );
        let terms: Value = serde_json::from_slice(&body).unwrap();
        assert!(terms["terms"].is_array());

        let (status, _, _) = raw_request(
            &server,
            "POST",
            "/voice/context",
            ctx_body.as_bytes(),
            &[("Origin", "https://evil.example")],
        )
        .await;
        assert_eq!(status, 403);

        let (status, _, _) = raw_request(
            &server,
            "POST",
            "/voice/context",
            ctx_body.as_bytes(),
            &[("Host", "evil.example:61966"), ("Origin", "t3code://app")],
        )
        .await;
        assert_eq!(status, 403);

        let outside_body = format!("{}\n{}", service.session_token, root.display());
        let (status, _, _) = raw_request(
            &server,
            "POST",
            "/voice/context",
            outside_body.as_bytes(),
            &[("Origin", "t3code://app")],
        )
        .await;
        assert_eq!(status, 403);

        let original_body = format!("{}\nCheck the logs", service.session_token);
        let (status, _, body) = raw_request(
            &server,
            "POST",
            "/voice/original",
            original_body.as_bytes(),
            &[("Origin", "t3code://app")],
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(String::from_utf8_lossy(&body), "Проверь логи");

        let meta_body = format!("{}\nCheck the logs", service.session_token);
        let (status, _, body) = raw_request(
            &server,
            "POST",
            "/voice/original_meta",
            meta_body.as_bytes(),
            &[("Origin", "t3code://app")],
        )
        .await;
        assert_eq!(status, 200);
        let meta: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(meta["original"], "Проверь логи");
        assert!(meta["hints"].is_array());

        server.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ticket_route_follow_up_and_one_use_validation() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let ticket_dir = root.join("dist");
        std::fs::create_dir_all(&ticket_dir).unwrap();
        let base = root.join("LocalEditor");
        let hooks = root.join("hooks");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::create_dir_all(&hooks).unwrap();
        let config = test_config(json!({
            "ticket_dir": ticket_dir.to_string_lossy(),
            "origin": "t3code://app"
        }));
        let service = Arc::new(EditorService::new(
            config,
            EditorPaths::new(base, hooks),
            SecretStore::memory(),
        ));
        let server = GlasshouseServer::start(Arc::clone(&service), 0)
            .await
            .unwrap();

        let utterance = "сделай poteto mode проверь сборку";
        let (status, _, _) = request_with_auth(
            &server,
            &service,
            "POST",
            "/voice/register",
            utterance.as_bytes(),
        )
        .await;
        assert_eq!(status, 200);
        let ticket_file = ticket_dir.join("handy-ticket.json");
        assert!(ticket_file.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&ticket_file)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        let ticket: Value =
            serde_json::from_str(&std::fs::read_to_string(&ticket_file).unwrap()).unwrap();
        let nonce = ticket["nonce"].as_str().unwrap().to_string();
        let digest = crate::route::sha256_hex(utterance);
        let body = format!("{nonce}{digest}");

        let headers = [("Origin", "t3code://app"), ("Accept", "application/json")];
        let (status, _, response_body) =
            raw_request(&server, "POST", "/voice/route", body.as_bytes(), &headers).await;
        assert_eq!(status, 200);
        let route_json: Value = serde_json::from_slice(&response_body).unwrap();
        assert_eq!(route_json["route"], "poteto-mode");
        assert_eq!(route_json["mode"], "explicit");
        assert_eq!(route_json["confidence"], 1.0);
        assert!(route_json["timings"].is_object());
        assert!(!ticket_file.exists());

        // Replaying the same one-use ticket fails.
        let (status, _, _) =
            raw_request(&server, "POST", "/voice/route", body.as_bytes(), &headers).await;
        assert_eq!(status, 403);

        // follow_up=1 drops non-explicit routes; explicit still passes.
        let (status, _, _) = request_with_auth(
            &server,
            &service,
            "POST",
            "/voice/register",
            "ревью PR".as_bytes(),
        )
        .await;
        assert_eq!(status, 200);
        let ticket: Value = serde_json::from_str(
            &std::fs::read_to_string(ticket_dir.join("handy-ticket.json")).unwrap(),
        )
        .unwrap();
        let nonce = ticket["nonce"].as_str().unwrap();
        let digest = crate::route::sha256_hex("ревью PR");
        let route_body = format!("{nonce}{digest}");
        let (status, _, response_body) = raw_request(
            &server,
            "POST",
            "/voice/route?follow_up=1",
            route_body.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 200);
        let route_json: Value = serde_json::from_slice(&response_body).unwrap();
        assert_eq!(route_json["route"], "");
        assert_eq!(route_json["mode"], "none");
        assert_eq!(route_json["confidence"], 0.0);

        // Explicit mode survives follow_up=1.
        let (status, _, _) = request_with_auth(
            &server,
            &service,
            "POST",
            "/voice/register",
            "сделай poteto mode".as_bytes(),
        )
        .await;
        assert_eq!(status, 200);
        let ticket: Value = serde_json::from_str(
            &std::fs::read_to_string(ticket_dir.join("handy-ticket.json")).unwrap(),
        )
        .unwrap();
        let nonce = ticket["nonce"].as_str().unwrap();
        let digest = crate::route::sha256_hex("сделай poteto mode");
        let route_body = format!("{nonce}{digest}");
        let (status, _, response_body) = raw_request(
            &server,
            "POST",
            "/voice/route?follow_up=1",
            route_body.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 200);
        let route_json: Value = serde_json::from_slice(&response_body).unwrap();
        assert_eq!(route_json["route"], "poteto-mode");
        assert_eq!(route_json["mode"], "explicit");

        // Wrong digest / wrong body size fail.
        let (status, _, _) = raw_request(&server, "POST", "/voice/route", b"short", &headers).await;
        assert_eq!(status, 403);
        server.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn preview_204_409_and_passthrough_contract() {
        let test = start_test_server(json!({
            "post_process_mode": "clear"
        }))
        .await;
        let server = &test.server;
        let service = &test.service;
        let body = json!({"text": "проверь логи"}).to_string();
        let (status, headers, response) = request_with_auth(
            server,
            service,
            "POST",
            "/v1/live/translate-preview",
            body.as_bytes(),
        )
        .await;
        assert_eq!(status, 204);
        assert_eq!(
            headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        assert!(response.is_empty());

        // Auth validation: missing bearer, origin present, wrong bearer.
        let (status, _, _) = raw_request(
            server,
            "POST",
            "/v1/live/translate-preview",
            body.as_bytes(),
            &[],
        )
        .await;
        assert_eq!(status, 401);
        let wrong = raw_request(
            server,
            "POST",
            "/v1/live/translate-preview",
            body.as_bytes(),
            &[
                ("Authorization", "Bearer wrong"),
                ("Host", &format!("127.0.0.1:{}", server.port())),
            ],
        )
        .await;
        assert_eq!(wrong.0, 401);
        let with_origin = raw_request(
            server,
            "POST",
            "/v1/live/translate-preview",
            body.as_bytes(),
            &[
                ("Authorization", &format!("Bearer {}", service.bearer_token)),
                ("Origin", "https://evil.example"),
            ],
        )
        .await;
        assert_eq!(with_origin.0, 401);
        let host_bad = raw_request(
            server,
            "POST",
            "/v1/live/translate-preview",
            body.as_bytes(),
            &[
                ("Authorization", &format!("Bearer {}", service.bearer_token)),
                ("Host", "evil.example:61966"),
            ],
        )
        .await;
        assert_eq!(host_bad.0, 403);
        let oversized = json!({"text": "a".repeat(17000)}).to_string();
        let (status, _, _) = request_with_auth(
            server,
            service,
            "POST",
            "/v1/live/translate-preview",
            oversized.as_bytes(),
        )
        .await;
        assert_eq!(status, 400);
        let empty =
            request_with_auth(server, service, "POST", "/v1/live/translate-preview", b"").await;
        assert_eq!(empty.0, 400);

        // Override enables ASCII passthrough.
        let mut updated = service.config();
        updated.live_preview_translate_enabled = Some(true);
        service.update_config(updated);
        let ascii = json!({"text": "  git status --short  "}).to_string();
        let (status, _, response) = request_with_auth(
            server,
            service,
            "POST",
            "/v1/live/translate-preview",
            ascii.as_bytes(),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(
            serde_json::from_slice::<Value>(&response).unwrap(),
            json!({"translation": "git status --short", "backend": "passthrough"})
        );
        server.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn preview_cold_load_204_and_busy_409() {
        let cold = start_test_server(json!({
            "post_process_mode": "en_prompt",
            "post_process_backend": "local",
            "lazy_local_model": true
        }))
        .await;
        let body = json!({"text": "проверь тесты"}).to_string();
        let (status, _, response) = request_with_auth(
            &cold.server,
            &cold.service,
            "POST",
            "/v1/live/translate-preview",
            body.as_bytes(),
        )
        .await;
        assert_eq!(status, 204);
        assert!(response.is_empty());
        cold.server.shutdown().await;

        let busy = start_test_server(json!({
            "post_process_mode": "en_prompt",
            "post_process_backend": "local",
            "lazy_local_model": true
        }))
        .await;
        busy.service.set_local_model_loaded(true);
        let permit = busy
            .service
            .try_acquire_model_permit()
            .expect("model is free");
        let (status, headers, response) = request_with_auth(
            &busy.server,
            &busy.service,
            "POST",
            "/v1/live/translate-preview",
            body.as_bytes(),
        )
        .await;
        drop(permit);
        assert_eq!(status, 409);
        assert_eq!(
            headers.get("cache-control").map(String::as_str),
            Some("no-store")
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&response).unwrap(),
            json!({})
        );
        busy.server.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prompt_is_chunked_plaintext_and_validates_revision() {
        let test = start_test_server(json!({})).await;
        let server = &test.server;
        let service = &test.service;
        let origin = service.origin.clone();
        let headers = [("Origin", origin.as_str())];
        let body = format!("{}\nclear\nНу, проверь логи", service.session_token);
        let (status, response_headers, response) =
            raw_request(server, "POST", "/voice/prompt", body.as_bytes(), &headers).await;
        assert_eq!(status, 200);
        assert_eq!(
            response_headers
                .get("transfer-encoding")
                .map(String::as_str),
            Some("chunked")
        );
        assert_eq!(
            response_headers.get("content-type").map(String::as_str),
            Some("text/plain; charset=utf-8")
        );
        assert_eq!(String::from_utf8_lossy(&response), "Проверь логи");

        // Invalid revise JSON -> 400; bad token/mode -> 403.
        let invalid = format!("{}\nrevise\n{{\"draft\":\"only\"}}", service.session_token);
        let (status, _, _) = raw_request(
            server,
            "POST",
            "/voice/prompt",
            invalid.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 400);
        let bad_token = format!("{}\nclear\nhello", "0".repeat(64));
        let (status, _, _) = raw_request(
            server,
            "POST",
            "/voice/prompt",
            bad_token.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 403);
        let bad_mode = format!("{}\nunknown\nhello", service.session_token);
        let (status, _, _) = raw_request(
            server,
            "POST",
            "/voice/prompt",
            bad_mode.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 403);
        server.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn chat_completions_unwraps_context_and_registers_ticket() {
        let test = start_test_server(json!({
            "post_process_mode": "clear",
            "post_process_backend": "local",
            "bg_prompt_enabled": false
        }))
        .await;
        let server = &test.server;
        let service = &test.service;
        let contextual = "<context>\n{\"app\":\"Editor\",\"window\":\"main.rs\"}\n</context>\n\n<transcription>\nПривет мир.\n</transcription>";
        let payload = json!({
            "model": "Qwen3-4B-Instruct-2507-4bit",
            "messages": [
                {"role": "system", "content": "Clean up dictation punctuation."},
                {"role": "user", "content": contextual}
            ]
        })
        .to_string();
        let (status, _, response) = request_with_auth(
            server,
            service,
            "POST",
            "/v1/chat/completions",
            payload.as_bytes(),
        )
        .await;
        assert_eq!(status, 200);
        let reply: Value = serde_json::from_slice(&response).unwrap();
        assert_eq!(reply["choices"][0]["message"]["content"], "Привет мир.");
        let content = reply["choices"][0]["message"]["content"].as_str().unwrap();
        assert!(!content.contains("<context>"));
        assert!(!content.contains("<transcription>"));

        let filler = "<context>\n{\"app\":\"Editor\",\"window\":\"main.rs\"}\n</context>\n\n<transcription>\nНу, проверь логи в main.rs.\n</transcription>";
        let payload2 = json!({
            "model": "Qwen3-4B-Instruct-2507-4bit",
            "messages": [{"role": "user", "content": filler}]
        })
        .to_string();
        let (status, _, response) = request_with_auth(
            server,
            service,
            "POST",
            "/v1/chat/completions",
            payload2.as_bytes(),
        )
        .await;
        assert_eq!(status, 200);
        let reply: Value = serde_json::from_slice(&response).unwrap();
        assert_eq!(
            reply["choices"][0]["message"]["content"],
            "Проверь логи в main.rs."
        );
        server.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn translate_without_backend_returns_502_with_cors() {
        let test = start_test_server(json!({})).await;
        let server = &test.server;
        let service = &test.service;
        let origin = service.origin.clone();
        let body = format!("{}\nCheck stream", service.session_token);
        let (status, headers, response) = raw_request(
            server,
            "POST",
            "/voice/translate",
            body.as_bytes(),
            &[("Origin", origin.as_str())],
        )
        .await;
        assert_eq!(status, 502);
        assert_eq!(
            headers
                .get("access-control-allow-origin")
                .map(String::as_str),
            Some(origin.as_str())
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&response).unwrap(),
            json!({"error": "upstream_unavailable"})
        );
        server.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn memory_event_round_trip_and_validation() {
        let test = start_test_server(json!({})).await;
        let server = &test.server;
        let service = &test.service;
        let event = json!({
            "digest": "a".repeat(64),
            "profile": "code",
            "hits": [["гитхаб", "GitHub"]]
        })
        .to_string();
        let (status, _, response) =
            request_with_auth(server, service, "POST", "/memory/event", event.as_bytes()).await;
        assert_eq!(status, 200);
        assert_eq!(
            serde_json::from_slice::<Value>(&response).unwrap(),
            json!({"event": null})
        );
        let lookup = json!({"digest": "a".repeat(64)}).to_string();
        let (status, _, response) =
            request_with_auth(server, service, "POST", "/memory/event", lookup.as_bytes()).await;
        assert_eq!(status, 200);
        let value: Value = serde_json::from_slice(&response).unwrap();
        assert_eq!(value["event"][0], "code");
        assert_eq!(value["event"][1][0][0], "гитхаб");
        let invalid = json!({"digest": "a".repeat(64), "profile": "code", "hits": [1]}).to_string();
        let (status, _, _) =
            request_with_auth(server, service, "POST", "/memory/event", invalid.as_bytes()).await;
        assert_eq!(status, 400);
        server.shutdown().await;
    }

    #[test]
    fn expand_tilde_is_available_for_tests() {
        let _ = expand_tilde("~/x");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn revise_redacts_decoded_fields_and_allows_secret_removal() {
        use tokio::io::AsyncWriteExt;
        use tokio::net::TcpListener;

        let token = "abcdefghijklmnopqrstuvwxyz12";
        let draft = format!("Authorization: Bearer\t{token}");
        let revision = json!({"draft": draft, "correction": "Remove the authorization header"});
        let serialized = revision.to_string();
        let ([serialized_redacted], _) = handy_secrets::redact_secret_fields([serialized.as_str()]);
        assert!(
            serialized_redacted.contains(token),
            "JSON escaping must hide this bearer token from a serialized-string redactor"
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (requests_tx, mut requests_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let replies = std::sync::Arc::new(std::sync::Mutex::new(vec![
            "Authorization removed".to_string(),
            String::new(),
        ]));
        let mock_replies = std::sync::Arc::clone(&replies);
        let mock = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let Ok(Some(request)) = read_request(&mut socket).await else {
                    continue;
                };
                let body = String::from_utf8_lossy(&request.body).to_string();
                let mut content = mock_replies.lock().unwrap().remove(0);
                if content == "KEEP_PLACEHOLDER" {
                    let placeholder = first_secret_placeholder(&body)
                        .expect("redacted revise request should carry a placeholder");
                    content = format!("Keep {placeholder} in staging");
                } else if content == "MALFORMED_PLACEHOLDER" {
                    let placeholder = first_secret_placeholder(&body)
                        .expect("redacted revise request should carry a placeholder");
                    let truncated = placeholder
                        .strip_suffix('_')
                        .expect("placeholder ends with underscore");
                    content = format!("Keep {truncated} in staging");
                } else if content == "KEEP_BOUNDARY" {
                    let placeholder = first_secret_placeholder(&body)
                        .expect("redacted revise request should carry a placeholder");
                    content = format!("APP__SECRET{placeholder}");
                } else if content == "ADJACENT_MALFORMED" {
                    let placeholders = secret_placeholders(&body);
                    assert!(
                        placeholders.len() >= 2,
                        "adjacent placeholder case needs two issued tokens"
                    );
                    content = format!("{}{}", placeholders[0], &placeholders[1][1..]);
                } else if content == "ADJACENT_TRUNCATED" {
                    let placeholders = secret_placeholders(&body);
                    assert!(
                        placeholders.len() >= 2,
                        "adjacent truncated case needs two issued tokens"
                    );
                    let truncated = placeholders[1]
                        .strip_suffix('_')
                        .expect("placeholder ends with underscore");
                    content = format!("{}{}", placeholders[0], &truncated[1..]);
                } else if content == "KEEP_IDENTIFIER" {
                    let placeholder = first_secret_placeholder(&body)
                        .expect("redacted revise request should carry a placeholder");
                    content = format!("Use {placeholder} with APP_SECRET_0__");
                } else if content == "KEEP_OVERLAP_LITERAL" {
                    let placeholders = secret_placeholders(&body);
                    assert!(
                        placeholders.len() >= 2,
                        "overlap literal case needs two issued tokens"
                    );
                    content = format!(
                        "{} APP__SECRET{}SECRET_0__",
                        placeholders[0], placeholders[1]
                    );
                } else if content == "KEEP_START_IDENTIFIER" {
                    let placeholder = first_secret_placeholder(&body)
                        .expect("redacted revise request should carry a placeholder");
                    content = format!("_SECRET_0_LABEL uses {placeholder}");
                } else if content == "SEPARATED_MALFORMED" {
                    let placeholders = secret_placeholders(&body);
                    assert!(
                        placeholders.len() >= 2,
                        "separated damage case needs two issued tokens"
                    );
                    content = format!("Use {} and {}", placeholders[0], &placeholders[1][1..]);
                } else if content == "BETWEEN_MALFORMED" {
                    let placeholders = secret_placeholders(&body);
                    assert!(
                        placeholders.len() >= 2,
                        "between damage case needs two issued tokens"
                    );
                    let truncated = placeholders[1]
                        .strip_suffix('_')
                        .expect("placeholder ends with underscore");
                    content = format!("{}{}{}", placeholders[0], &truncated[1..], placeholders[0]);
                } else if content == "KEEP_UNICODE" {
                    let placeholder = first_secret_placeholder(&body)
                        .expect("redacted revise request should carry a placeholder");
                    content = format!("Use КЛЮЧ_SECRET_0__ with {placeholder}");
                } else if content == "KEEP_DECOMPOSED" {
                    let placeholder = first_secret_placeholder(&body)
                        .expect("redacted revise request should carry a placeholder");
                    content = format!("Use Cafe\u{0301}_SECRET_0__ with {placeholder}");
                } else if content == "SUPERSCRIPT_MALFORMED" {
                    let placeholders = secret_placeholders(&body);
                    assert!(
                        placeholders.len() >= 2,
                        "superscript damage case needs two issued tokens"
                    );
                    content = format!("Use {} and {}².", placeholders[0], &placeholders[1][1..]);
                } else if content == "EMOJI_MALFORMED" {
                    let placeholders = secret_placeholders(&body);
                    assert!(
                        placeholders.len() >= 2,
                        "emoji damage case needs two issued tokens"
                    );
                    content = format!("Use {} and ⚠️{}.", placeholders[0], &placeholders[1][1..]);
                } else if content == "KEEP_UNDERSCORE_IDENTIFIER" {
                    let placeholder = first_secret_placeholder(&body)
                        .expect("redacted revise request should carry a placeholder");
                    content = format!("Use {placeholder} with _1_SECRET_0__.");
                }
                let _ = requests_tx.send(body);
                let payload =
                    json!({"choices":[{"message":{"content": content},"finish_reason":"stop"}]})
                        .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });

        let test = start_test_server(json!({
            "prompt_backend": "opencode",
            "opencode_api_key": "synthetic-test-key",
            "opencode_base_url": format!("http://{address}/v1"),
        }))
        .await;
        test.service.apply_host_policy(false, true);
        let origin = test.service.origin.clone();
        let headers = [("Origin", origin.as_str())];

        let removed = format!("{}\nrevise\n{}", test.service.session_token, serialized);
        let (status, _, response) = raw_request(
            &test.server,
            "POST",
            "/voice/prompt",
            removed.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(String::from_utf8_lossy(&response), "Authorization removed");
        let first_request = requests_rx.recv().await.unwrap();
        assert!(!first_request.contains(token));
        let placeholder = first_request
            .split("__SECRET_")
            .nth(1)
            .and_then(|rest| rest.split("__").next())
            .map(|index| format!("__SECRET_{index}__"))
            .expect("redacted revise request should carry a placeholder");
        replies.lock().unwrap()[0] = format!("Keep {placeholder} for now");

        let kept = format!("{}\nrevise\n{}", test.service.session_token, serialized);
        let (status, _, response) = raw_request(
            &test.server,
            "POST",
            "/voice/prompt",
            kept.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(
            String::from_utf8_lossy(&response),
            format!("Keep Bearer\t{token} for now")
        );
        let second_request = requests_rx.recv().await.unwrap();
        assert!(!second_request.contains(token));

        test.service.apply_host_policy(false, false);
        replies
            .lock()
            .unwrap()
            .push("Use APP__SECRET_KEY in config".to_string());
        let literal = json!({
            "draft": "Use APP__SECRET_KEY in config",
            "correction": "Keep the identifier"
        })
        .to_string();
        let literal_body = format!("{}\nrevise\n{}", test.service.session_token, literal);
        let (status, _, response) = raw_request(
            &test.server,
            "POST",
            "/voice/prompt",
            literal_body.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(
            String::from_utf8_lossy(&response),
            "Use APP__SECRET_KEY in config"
        );
        let literal_request = requests_rx.recv().await.unwrap();
        assert!(literal_request.contains("APP__SECRET_KEY"));

        test.service.apply_host_policy(false, true);
        let embedded = "sk-abcdefghij__SECRET_KEY12xxxx";
        let embedded_revision = json!({
            "draft": format!("Use {embedded} in staging"),
            "correction": "Keep the staging key"
        })
        .to_string();
        replies.lock().unwrap().push("KEEP_PLACEHOLDER".to_string());
        let embedded_body = format!(
            "{}\nrevise\n{}",
            test.service.session_token, embedded_revision
        );
        let (status, _, response) = raw_request(
            &test.server,
            "POST",
            "/voice/prompt",
            embedded_body.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(
            String::from_utf8_lossy(&response),
            format!("Keep {embedded} in staging")
        );
        let embedded_request = requests_rx.recv().await.unwrap();
        assert!(!embedded_request.contains(embedded));

        replies
            .lock()
            .unwrap()
            .push("MALFORMED_PLACEHOLDER".to_string());
        let (status, _, _) = raw_request(
            &test.server,
            "POST",
            "/voice/prompt",
            embedded_body.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 422);
        let malformed_request = requests_rx.recv().await.unwrap();
        assert!(!malformed_request.contains(embedded));

        let boundary_key = "AKIAIOSFODNN7EXAMPLE";
        let boundary_revision = json!({
            "draft": format!("APP__SECRET{boundary_key}"),
            "correction": "Keep the staging key"
        })
        .to_string();
        replies.lock().unwrap().push("KEEP_BOUNDARY".to_string());
        let boundary_body = format!(
            "{}\nrevise\n{}",
            test.service.session_token, boundary_revision
        );
        let (status, _, response) = raw_request(
            &test.server,
            "POST",
            "/voice/prompt",
            boundary_body.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(
            String::from_utf8_lossy(&response),
            format!("APP__SECRET{boundary_key}")
        );
        let boundary_request = requests_rx.recv().await.unwrap();
        assert!(!boundary_request.contains(boundary_key));

        let first_key = "sk-aaaaaaaaaaaaaaaaaaaa";
        let second_key = "sk-bbbbbbbbbbbbbbbbbbbb";
        let adjacent_revision = json!({
            "draft": format!("Use {first_key} and {second_key}"),
            "correction": "Keep both staging keys"
        })
        .to_string();
        replies
            .lock()
            .unwrap()
            .push("ADJACENT_MALFORMED".to_string());
        let adjacent_body = format!(
            "{}\nrevise\n{}",
            test.service.session_token, adjacent_revision
        );
        let (status, _, _) = raw_request(
            &test.server,
            "POST",
            "/voice/prompt",
            adjacent_body.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 422);
        let adjacent_request = requests_rx.recv().await.unwrap();
        assert!(!adjacent_request.contains(first_key));
        assert!(!adjacent_request.contains(second_key));

        let identifier_key = "sk-cccccccccccccccccccc";
        let identifier_revision = json!({
            "draft": format!("Use {identifier_key} with APP_SECRET_0__"),
            "correction": "Keep the identifier"
        })
        .to_string();
        replies.lock().unwrap().push("KEEP_IDENTIFIER".to_string());
        let identifier_body = format!(
            "{}\nrevise\n{}",
            test.service.session_token, identifier_revision
        );
        let (status, _, response) = raw_request(
            &test.server,
            "POST",
            "/voice/prompt",
            identifier_body.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(
            String::from_utf8_lossy(&response),
            format!("Use {identifier_key} with APP_SECRET_0__")
        );
        let identifier_request = requests_rx.recv().await.unwrap();
        assert!(!identifier_request.contains(identifier_key));

        let overlap_first = "sk-dddddddddddddddddddd";
        let overlap_second = "AKIAIOSFODNN7EXAMPLE";
        let overlap_draft = format!("{overlap_first} APP__SECRET{overlap_second}SECRET_0__");
        let overlap_revision = json!({
            "draft": overlap_draft,
            "correction": "Keep both keys and the trailing literal"
        })
        .to_string();
        replies
            .lock()
            .unwrap()
            .push("KEEP_OVERLAP_LITERAL".to_string());
        let overlap_body = format!(
            "{}\nrevise\n{}",
            test.service.session_token, overlap_revision
        );
        let (status, _, response) = raw_request(
            &test.server,
            "POST",
            "/voice/prompt",
            overlap_body.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(String::from_utf8_lossy(&response), overlap_draft);
        let overlap_request = requests_rx.recv().await.unwrap();
        assert!(!overlap_request.contains(overlap_first));
        assert!(!overlap_request.contains(overlap_second));

        replies
            .lock()
            .unwrap()
            .push("ADJACENT_TRUNCATED".to_string());
        let (status, _, _) = raw_request(
            &test.server,
            "POST",
            "/voice/prompt",
            adjacent_body.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 422);
        let truncated_request = requests_rx.recv().await.unwrap();
        assert!(!truncated_request.contains(first_key));
        assert!(!truncated_request.contains(second_key));

        let start_key = "sk-eeeeeeeeeeeeeeeeeeee";
        let start_revision = json!({
            "draft": format!("_SECRET_0_LABEL uses {start_key}"),
            "correction": "Keep the leading identifier"
        })
        .to_string();
        replies
            .lock()
            .unwrap()
            .push("KEEP_START_IDENTIFIER".to_string());
        let start_body = format!("{}\nrevise\n{}", test.service.session_token, start_revision);
        let (status, _, response) = raw_request(
            &test.server,
            "POST",
            "/voice/prompt",
            start_body.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(
            String::from_utf8_lossy(&response),
            format!("_SECRET_0_LABEL uses {start_key}")
        );
        let start_request = requests_rx.recv().await.unwrap();
        assert!(!start_request.contains(start_key));

        replies
            .lock()
            .unwrap()
            .push("SEPARATED_MALFORMED".to_string());
        let (status, _, _) = raw_request(
            &test.server,
            "POST",
            "/voice/prompt",
            adjacent_body.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 422);
        let separated_request = requests_rx.recv().await.unwrap();
        assert!(!separated_request.contains(first_key));
        assert!(!separated_request.contains(second_key));

        replies
            .lock()
            .unwrap()
            .push("BETWEEN_MALFORMED".to_string());
        let (status, _, _) = raw_request(
            &test.server,
            "POST",
            "/voice/prompt",
            adjacent_body.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 422);
        let between_request = requests_rx.recv().await.unwrap();
        assert!(!between_request.contains(first_key));
        assert!(!between_request.contains(second_key));

        let unicode_key = "sk-ffffffffffffffffffff";
        let unicode_revision = json!({
            "draft": format!("Use КЛЮЧ_SECRET_0__ with {unicode_key}"),
            "correction": "Keep the Unicode identifier"
        })
        .to_string();
        replies.lock().unwrap().push("KEEP_UNICODE".to_string());
        let unicode_body = format!(
            "{}\nrevise\n{}",
            test.service.session_token, unicode_revision
        );
        let (status, _, response) = raw_request(
            &test.server,
            "POST",
            "/voice/prompt",
            unicode_body.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(
            String::from_utf8_lossy(&response),
            format!("Use КЛЮЧ_SECRET_0__ with {unicode_key}")
        );
        let unicode_request = requests_rx.recv().await.unwrap();
        assert!(!unicode_request.contains(unicode_key));

        let decomposed_key = "sk-gggggggggggggggggggg";
        let decomposed_identifier = "Cafe\u{0301}_SECRET_0__";
        let decomposed_revision = json!({
            "draft": format!("Use {decomposed_identifier} with {decomposed_key}"),
            "correction": "Keep the decomposed identifier"
        })
        .to_string();
        replies.lock().unwrap().push("KEEP_DECOMPOSED".to_string());
        let decomposed_body = format!(
            "{}\nrevise\n{}",
            test.service.session_token, decomposed_revision
        );
        let (status, _, response) = raw_request(
            &test.server,
            "POST",
            "/voice/prompt",
            decomposed_body.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(
            String::from_utf8_lossy(&response),
            format!("Use {decomposed_identifier} with {decomposed_key}")
        );
        let decomposed_request = requests_rx.recv().await.unwrap();
        assert!(!decomposed_request.contains(decomposed_key));

        replies
            .lock()
            .unwrap()
            .push("SUPERSCRIPT_MALFORMED".to_string());
        let (status, _, _) = raw_request(
            &test.server,
            "POST",
            "/voice/prompt",
            adjacent_body.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 422);
        let superscript_request = requests_rx.recv().await.unwrap();
        assert!(!superscript_request.contains(first_key));
        assert!(!superscript_request.contains(second_key));

        replies.lock().unwrap().push("EMOJI_MALFORMED".to_string());
        let (status, _, _) = raw_request(
            &test.server,
            "POST",
            "/voice/prompt",
            adjacent_body.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 422);
        let emoji_request = requests_rx.recv().await.unwrap();
        assert!(!emoji_request.contains(first_key));
        assert!(!emoji_request.contains(second_key));

        let underscore_key = "sk-hhhhhhhhhhhhhhhhhhhh";
        let underscore_revision = json!({
            "draft": format!("Use {underscore_key} with _1_SECRET_0__."),
            "correction": "Keep the underscore-led identifier"
        })
        .to_string();
        replies
            .lock()
            .unwrap()
            .push("KEEP_UNDERSCORE_IDENTIFIER".to_string());
        let underscore_body = format!(
            "{}\nrevise\n{}",
            test.service.session_token, underscore_revision
        );
        let (status, _, response) = raw_request(
            &test.server,
            "POST",
            "/voice/prompt",
            underscore_body.as_bytes(),
            &headers,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(
            String::from_utf8_lossy(&response),
            format!("Use {underscore_key} with _1_SECRET_0__.")
        );
        let underscore_request = requests_rx.recv().await.unwrap();
        assert!(!underscore_request.contains(underscore_key));

        test.server.shutdown().await;
        mock.abort();
    }
}
