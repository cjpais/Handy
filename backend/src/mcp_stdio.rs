//! Native `handy mcp-stdio` bridge.
//!
//! Reads newline-delimited JSON-RPC from stdin, forwards each message to
//! Handy's loopback Control API (`POST /mcp`) with the bearer token from
//! `control_api.json`, and writes responses back to stdout as single lines.
//! Diagnostics only ever go to stderr so stdout stays valid MCP framing.

use serde::Deserialize;
use serde_json::{json, Value};
use std::fmt;
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

const APP_IDENTIFIER: &str = "com.pais.handy";
const DISCOVERY_FILE: &str = "control_api.json";
const IO_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const LOG_MESSAGE_CHARS: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Discovery {
    mcp_url: String,
    token: String,
}

/// Run the stdio bridge until stdin reaches EOF. Returns the process exit code.
pub fn run() -> i32 {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let mut bridge = Bridge::new(discovery_path());

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                eprintln!("handy mcp-stdio: failed to read stdin: {error}");
                return 1;
            }
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(response) = bridge.handle_line(line) {
            if writeln!(stdout, "{response}")
                .and_then(|_| stdout.flush())
                .is_err()
            {
                // The client closed the pipe; nothing left to serve.
                return 0;
            }
        }
    }
    0
}

fn discovery_path() -> PathBuf {
    if let Some(path) = std::env::var_os("HANDY_CONTROL_API_DISCOVERY") {
        if !path.is_empty() {
            return PathBuf::from(path);
        }
    }

    // Portable installs keep user data in `<exe_dir>/Data`, matching
    // `portable.rs` (`app_data_dir` prefers that directory when present).
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            let portable_data = exe_dir.join("Data");
            if portable_data.is_dir() {
                return portable_data.join(DISCOVERY_FILE);
            }
        }
    }

    let data_dir = if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|home| {
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
        })
    } else if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|path| !path.as_os_str().is_empty())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|home| PathBuf::from(home).join(".local").join("share"))
            })
    };

    match data_dir {
        Some(dir) => dir.join(APP_IDENTIFIER).join(DISCOVERY_FILE),
        None => PathBuf::from(APP_IDENTIFIER).join(DISCOVERY_FILE),
    }
}

fn load_discovery(path: &Path) -> Result<Discovery, String> {
    let bytes = fs::read(path).map_err(|error| {
        format!(
            "Handy Control API discovery unavailable at {} ({error}). Is Handy running?",
            path.display()
        )
    })?;
    let discovery: Discovery = serde_json::from_slice(&bytes).map_err(|error| {
        format!(
            "Handy Control API discovery at {} is invalid: {error}",
            path.display()
        )
    })?;
    if !discovery.mcp_url.starts_with("http://") {
        return Err(format!(
            "Handy Control API discovery has an unsupported mcp_url: {}",
            discovery.mcp_url
        ));
    }
    if discovery.token.is_empty() || discovery.token.bytes().any(|byte| byte.is_ascii_control()) {
        return Err("Handy Control API discovery has an invalid token".into());
    }
    Ok(discovery)
}

struct Bridge {
    discovery_path: PathBuf,
    discovery: Option<Discovery>,
}

impl Bridge {
    fn new(discovery_path: PathBuf) -> Self {
        Self {
            discovery_path,
            discovery: None,
        }
    }

    fn handle_line(&mut self, line: &str) -> Option<String> {
        let parsed = serde_json::from_str::<Value>(line).ok();
        // Only JSON-RPC objects without an "id" member are notifications.
        // Anything else (including unparseable input) expects a response so
        // the client does not hang waiting for one.
        let expects_response = match &parsed {
            Some(Value::Object(object)) => object.contains_key("id"),
            _ => true,
        };
        let id = parsed
            .as_ref()
            .and_then(|value| value.get("id"))
            .cloned()
            .unwrap_or(Value::Null);

        if self.discovery.is_none() {
            match load_discovery(&self.discovery_path) {
                Ok(discovery) => self.discovery = Some(discovery),
                Err(message) => return self.failure(expects_response, &id, message),
            }
        }

        let mut retried = false;
        loop {
            let current = self
                .discovery
                .as_ref()
                .expect("discovery is loaded before forwarding")
                .clone();
            match post_json(&current.mcp_url, &current.token, line.as_bytes()) {
                Ok(response) if matches!(response.status, 401 | 403) => {
                    // Auth failures can mean Handy restarted with a new port or
                    // token. Retry once only when the discovery file changed.
                    if !retried && self.rediscover() {
                        retried = true;
                        continue;
                    }
                    return self.respond(expects_response, &id, response);
                }
                Ok(response) => return self.respond(expects_response, &id, response),
                Err(error) if error.is_connect() && !retried => {
                    // Retry only when the TCP connection never came up, so no
                    // request bytes were written. Timeouts, resets, or EOF
                    // after the request was sent must not replay side effects.
                    retried = true;
                    match load_discovery(&self.discovery_path) {
                        Ok(discovery) => self.discovery = Some(discovery),
                        Err(message) => {
                            eprintln!("handy mcp-stdio: rediscovery failed: {message}");
                        }
                    }
                    continue;
                }
                Err(error) => {
                    let message = match error {
                        HttpError::Connect(detail) => {
                            format!("Handy Control API unreachable ({detail}). Is Handy running?")
                        }
                        HttpError::AfterSend(detail) | HttpError::Protocol(detail) => {
                            format!("Handy Control API error: {detail}")
                        }
                    };
                    return self.failure(expects_response, &id, message);
                }
            }
        }
    }

    fn rediscover(&mut self) -> bool {
        match load_discovery(&self.discovery_path) {
            Ok(discovery) => {
                let changed = self.discovery.as_ref() != Some(&discovery);
                self.discovery = Some(discovery);
                changed
            }
            Err(message) => {
                eprintln!("handy mcp-stdio: failed to reload control API discovery: {message}");
                false
            }
        }
    }

    fn respond(
        &self,
        expects_response: bool,
        id: &Value,
        response: HttpResponse,
    ) -> Option<String> {
        let body = String::from_utf8_lossy(&response.body).trim().to_string();

        if !expects_response {
            // Notifications never produce stdout output, even on HTTP errors.
            if !matches!(response.status, 202 | 204) && !body.is_empty() {
                eprintln!(
                    "handy mcp-stdio: notification rejected with HTTP {}: {}",
                    response.status,
                    truncate(&body)
                );
            }
            return None;
        }

        if matches!(response.status, 202 | 204) || body.is_empty() {
            return self.failure(
                true,
                id,
                format!(
                    "Handy Control API returned an empty response (HTTP {})",
                    response.status
                ),
            );
        }

        if (200..300).contains(&response.status) {
            return match serde_json::from_str::<Value>(&body) {
                Ok(value) => {
                    // Guarantee single-line framing even if the server ever
                    // pretty-prints its JSON.
                    let line = if body.contains('\n') || body.contains('\r') {
                        value.to_string()
                    } else {
                        body
                    };
                    Some(line)
                }
                Err(_) => self.failure(
                    true,
                    id,
                    format!(
                        "Handy HTTP {} returned a non-JSON response: {}",
                        response.status,
                        truncate(&body)
                    ),
                ),
            };
        }

        let message = if body.is_empty() {
            format!("Handy HTTP {}", response.status)
        } else {
            format!("Handy HTTP {}: {}", response.status, truncate(&body))
        };
        self.failure(true, id, message)
    }

    fn failure(&self, expects_response: bool, id: &Value, message: String) -> Option<String> {
        if !expects_response {
            eprintln!("handy mcp-stdio: {message}");
            return None;
        }
        Some(
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32000, "message": message },
            })
            .to_string(),
        )
    }
}

fn truncate(text: &str) -> String {
    if text.chars().count() <= LOG_MESSAGE_CHARS {
        return text.to_string();
    }
    let mut truncated: String = text.chars().take(LOG_MESSAGE_CHARS).collect();
    truncated.push_str("...");
    truncated
}

#[derive(Debug)]
struct HttpResponse {
    status: u16,
    body: Vec<u8>,
}

#[derive(Debug)]
enum HttpError {
    /// Failed to resolve or establish the TCP connection before any request
    /// bytes were written.
    Connect(String),
    /// Request bytes were written, then the exchange failed (write/read
    /// timeout, reset, EOF, or partial headers). Must never be retried.
    AfterSend(String),
    /// A response was received but was malformed or could not be read.
    Protocol(String),
}

impl HttpError {
    fn is_connect(&self) -> bool {
        matches!(self, Self::Connect(_))
    }
}

impl fmt::Display for HttpError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connect(detail) | Self::AfterSend(detail) | Self::Protocol(detail) => {
                formatter.write_str(detail)
            }
        }
    }
}

struct Target<'a> {
    authority: &'a str,
    path: &'a str,
}

fn parse_target(url: &str) -> Result<Target<'_>, HttpError> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| HttpError::Protocol(format!("unsupported Control API URL: {url}")))?;
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains('@') || authority.contains(char::is_whitespace) {
        return Err(HttpError::Protocol(format!(
            "invalid Control API URL: {url}"
        )));
    }
    Ok(Target { authority, path })
}

fn connect(authority: &str) -> Result<TcpStream, HttpError> {
    let addresses = authority
        .to_socket_addrs()
        .map_err(|error| HttpError::Connect(format!("failed to resolve {authority}: {error}")))?;
    let mut last_error = None;
    for address in addresses {
        match TcpStream::connect_timeout(&address, IO_TIMEOUT) {
            Ok(stream) => return Ok(stream),
            Err(error) => last_error = Some(error),
        }
    }
    Err(HttpError::Connect(match last_error {
        Some(error) => error.to_string(),
        None => format!("no addresses resolved for {authority}"),
    }))
}

fn post_json(url: &str, token: &str, payload: &[u8]) -> Result<HttpResponse, HttpError> {
    let target = parse_target(url)?;
    let mut stream = connect(target.authority)?;
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

    let head = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        target.path,
        target.authority,
        token,
        payload.len()
    );
    stream
        .write_all(head.as_bytes())
        .and_then(|_| stream.write_all(payload))
        .and_then(|_| stream.flush())
        .map_err(|error| HttpError::AfterSend(format!("failed to send request: {error}")))?;

    read_response(&mut stream)
}

fn read_response(stream: &mut TcpStream) -> Result<HttpResponse, HttpError> {
    let mut data = Vec::new();
    let mut buffer = [0u8; 4096];
    let status;
    let head_len;
    let mut content_length = None;
    let mut chunked = false;

    loop {
        let count = stream
            .read(&mut buffer)
            .map_err(|error| HttpError::AfterSend(format!("failed to read response: {error}")))?;
        if count == 0 {
            return Err(HttpError::AfterSend(
                "connection closed before response headers".into(),
            ));
        }
        data.extend_from_slice(&buffer[..count]);

        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut response = httparse::Response::new(&mut headers);
        match response.parse(&data) {
            Ok(httparse::Status::Complete(offset)) => {
                status = response
                    .code
                    .ok_or_else(|| HttpError::Protocol("missing HTTP status code".into()))?;
                head_len = offset;
                for header in response.headers.iter() {
                    if header.name.eq_ignore_ascii_case("content-length") {
                        let value = std::str::from_utf8(header.value)
                            .map_err(|_| HttpError::Protocol("invalid Content-Length".into()))?
                            .trim();
                        content_length =
                            Some(value.parse::<usize>().map_err(|_| {
                                HttpError::Protocol("invalid Content-Length".into())
                            })?);
                    } else if header.name.eq_ignore_ascii_case("transfer-encoding") {
                        let value = std::str::from_utf8(header.value).unwrap_or("").trim();
                        if value.eq_ignore_ascii_case("chunked") {
                            chunked = true;
                        }
                    }
                }
                break;
            }
            Ok(httparse::Status::Partial) => {
                if data.len() > MAX_HEADER_BYTES {
                    return Err(HttpError::Protocol("response headers too large".into()));
                }
            }
            Err(error) => {
                return Err(HttpError::Protocol(format!(
                    "invalid HTTP response: {error}"
                )));
            }
        }
    }

    let leftover = data[head_len..].to_vec();
    if chunked {
        return Ok(HttpResponse {
            status,
            body: read_chunked_body(stream, leftover)?,
        });
    }
    let mut body = leftover;
    if let Some(length) = content_length {
        if length > MAX_RESPONSE_BYTES {
            return Err(HttpError::Protocol("response body too large".into()));
        }
        if body.len() > length {
            body.truncate(length);
        }
        let mut remaining = vec![0u8; length - body.len()];
        stream
            .read_exact(&mut remaining)
            .map_err(|error| HttpError::AfterSend(format!("incomplete response body: {error}")))?;
        body.extend_from_slice(&remaining);
    } else {
        read_until_eof_bounded(stream, &mut body)?;
    }
    Ok(HttpResponse { status, body })
}

fn read_until_eof_bounded(stream: &mut TcpStream, body: &mut Vec<u8>) -> Result<(), HttpError> {
    if body.len() > MAX_RESPONSE_BYTES {
        return Err(HttpError::Protocol("response body too large".into()));
    }
    let mut buffer = [0u8; 4096];
    loop {
        let count = stream.read(&mut buffer).map_err(|error| {
            HttpError::AfterSend(format!("failed to read response body: {error}"))
        })?;
        if count == 0 {
            return Ok(());
        }
        let next = body
            .len()
            .checked_add(count)
            .ok_or_else(|| HttpError::Protocol("response body too large".into()))?;
        if next > MAX_RESPONSE_BYTES {
            return Err(HttpError::Protocol("response body too large".into()));
        }
        body.extend_from_slice(&buffer[..count]);
    }
}

struct BodyCursor<'a> {
    stream: &'a mut TcpStream,
    buf: Vec<u8>,
    pos: usize,
}

impl<'a> BodyCursor<'a> {
    fn new(stream: &'a mut TcpStream, leftover: Vec<u8>) -> Self {
        Self {
            stream,
            buf: leftover,
            pos: 0,
        }
    }

    fn fill(&mut self) -> Result<bool, HttpError> {
        if self.pos < self.buf.len() {
            return Ok(true);
        }
        self.buf.clear();
        self.pos = 0;
        let mut tmp = [0u8; 4096];
        let count = self.stream.read(&mut tmp).map_err(|error| {
            HttpError::AfterSend(format!("failed to read response body: {error}"))
        })?;
        if count == 0 {
            return Ok(false);
        }
        self.buf.extend_from_slice(&tmp[..count]);
        Ok(true)
    }

    fn read_crlf_line(&mut self, max_len: usize) -> Result<Vec<u8>, HttpError> {
        let mut line = Vec::new();
        loop {
            if !self.fill()? {
                return Err(HttpError::AfterSend(
                    "connection closed during chunked body".into(),
                ));
            }
            let byte = self.buf[self.pos];
            self.pos += 1;
            line.push(byte);
            if line.len() > max_len {
                return Err(HttpError::Protocol("chunk header too large".into()));
            }
            if line.ends_with(b"\r\n") {
                line.truncate(line.len() - 2);
                return Ok(line);
            }
        }
    }

    fn read_exact(&mut self, len: usize) -> Result<Vec<u8>, HttpError> {
        let mut out = Vec::new();
        out.try_reserve(len)
            .map_err(|_| HttpError::Protocol("response body too large".into()))?;
        while out.len() < len {
            if !self.fill()? {
                return Err(HttpError::AfterSend(
                    "connection closed during chunked body".into(),
                ));
            }
            let available = self.buf.len() - self.pos;
            let take = (len - out.len()).min(available);
            out.extend_from_slice(&self.buf[self.pos..self.pos + take]);
            self.pos += take;
        }
        Ok(out)
    }
}

fn parse_chunk_size(line: &[u8]) -> Result<usize, HttpError> {
    let invalid = || HttpError::Protocol("invalid chunked response body".into());
    let text = std::str::from_utf8(line).map_err(|_| invalid())?;
    let size_text = text.split(';').next().unwrap_or("").trim();
    if size_text.is_empty() || !size_text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    let size = u64::from_str_radix(size_text, 16).map_err(|_| invalid())?;
    usize::try_from(size).map_err(|_| HttpError::Protocol("chunk size overflow".into()))
}

fn read_chunked_body(stream: &mut TcpStream, leftover: Vec<u8>) -> Result<Vec<u8>, HttpError> {
    let mut cursor = BodyCursor::new(stream, leftover);
    let mut body = Vec::new();
    loop {
        let line = cursor.read_crlf_line(1024)?;
        let size = parse_chunk_size(&line)?;
        if size == 0 {
            loop {
                let trailer = cursor.read_crlf_line(MAX_HEADER_BYTES)?;
                if trailer.is_empty() {
                    return Ok(body);
                }
            }
        }
        let next = body
            .len()
            .checked_add(size)
            .ok_or_else(|| HttpError::Protocol("response body too large".into()))?;
        if next > MAX_RESPONSE_BYTES {
            return Err(HttpError::Protocol("response body too large".into()));
        }
        let chunk = cursor.read_exact(size)?;
        let trailer = cursor.read_exact(2)?;
        if trailer.as_slice() != b"\r\n" {
            return Err(HttpError::Protocol("invalid chunked response body".into()));
        }
        body.extend_from_slice(&chunk);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{
        atomic::{AtomicU16, Ordering},
        Arc,
    };
    use std::thread::{self, JoinHandle};
    use std::time::Instant;

    type SeenRequests = Vec<(String, String)>;

    fn write_discovery(path: &Path, port: u16, token: &str) {
        let body = json!({
            "url": format!("http://127.0.0.1:{port}"),
            "mcp_url": format!("http://127.0.0.1:{port}/mcp"),
            "token": token,
            "pid": std::process::id(),
            "version": "test",
        });
        fs::write(path, body.to_string()).unwrap();
    }

    fn closed_port() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        port
    }

    /// Minimal one-thread HTTP server for tests. Handles up to `max_requests`
    /// connections, then lingers briefly so unexpected retries are observed.
    fn spawn_http_server<F>(max_requests: usize, handler: F) -> (u16, JoinHandle<SeenRequests>)
    where
        F: Fn(usize, &str, &str) -> (u16, String) + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let handle = thread::spawn(move || {
            let mut seen = Vec::new();
            let started = Instant::now();
            let mut idle_deadline: Option<Instant> = None;
            loop {
                if seen.len() >= max_requests {
                    let deadline = *idle_deadline
                        .get_or_insert_with(|| Instant::now() + Duration::from_millis(150));
                    if Instant::now() >= deadline {
                        break;
                    }
                } else if started.elapsed() > Duration::from_secs(5) {
                    break;
                }

                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        stream
                            .set_read_timeout(Some(Duration::from_secs(5)))
                            .unwrap();
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let mut request_line = String::new();
                        reader.read_line(&mut request_line).unwrap();
                        assert!(
                            request_line.starts_with("POST /mcp HTTP/1.1"),
                            "unexpected request line: {request_line}"
                        );
                        let mut auth = String::new();
                        let mut content_length = 0usize;
                        loop {
                            let mut header = String::new();
                            if reader.read_line(&mut header).unwrap() == 0 {
                                break;
                            }
                            if header == "\r\n" || header == "\n" {
                                break;
                            }
                            if let Some((name, value)) = header.split_once(':') {
                                let value = value.trim().to_string();
                                match name.trim().to_ascii_lowercase().as_str() {
                                    "authorization" => auth = value,
                                    "content-length" => content_length = value.parse().unwrap(),
                                    _ => {}
                                }
                            }
                        }
                        let mut body = vec![0u8; content_length];
                        reader.read_exact(&mut body).unwrap();
                        let body = String::from_utf8(body).unwrap();
                        let index = seen.len();
                        seen.push((auth.clone(), body.clone()));

                        let (status, response_body) = handler(index, &auth, &body);
                        let response = format!(
                            "HTTP/1.1 {status} Status\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{response_body}",
                            response_body.len()
                        );
                        stream.write_all(response.as_bytes()).unwrap();
                        stream.flush().unwrap();
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            seen
        });
        (port, handle)
    }

    #[test]
    fn forwards_json_rpc_request_to_control_api() {
        let dir = tempfile::tempdir().unwrap();
        let discovery_path = dir.path().join("control_api.json");
        let (port, server) = spawn_http_server(1, |_, _, _| {
            (
                200,
                r#"{"jsonrpc":"2.0","id":7,"result":{"tools":[]}}"#.to_string(),
            )
        });
        write_discovery(&discovery_path, port, "secret-token");
        let mut bridge = Bridge::new(discovery_path);

        let request = r#"{"jsonrpc":"2.0","id":7,"method":"tools/list"}"#;
        let reply = bridge.handle_line(request).unwrap();
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["jsonrpc"], "2.0");
        assert_eq!(reply["id"], 7);
        assert_eq!(reply["result"]["tools"], json!([]));

        let seen = server.join().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0, "Bearer secret-token");
        assert_eq!(seen[0].1, request);
    }

    #[test]
    fn notifications_never_write_stdout_on_202_error_or_disconnect() {
        let dir = tempfile::tempdir().unwrap();
        let discovery_path = dir.path().join("control_api.json");
        let notification = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;

        let (port, server) = spawn_http_server(1, |_, _, _| (202, String::new()));
        write_discovery(&discovery_path, port, "token");
        let mut bridge = Bridge::new(discovery_path.clone());
        assert_eq!(bridge.handle_line(notification), None);
        let seen = server.join().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].1, notification);

        let (port, server) = spawn_http_server(1, |_, _, _| {
            (500, r#"{"error":"Internal server error"}"#.to_string())
        });
        write_discovery(&discovery_path, port, "token");
        let mut bridge = Bridge::new(discovery_path.clone());
        assert_eq!(bridge.handle_line(notification), None);
        assert_eq!(server.join().unwrap().len(), 1);

        write_discovery(&discovery_path, closed_port(), "token");
        let mut bridge = Bridge::new(discovery_path.clone());
        assert_eq!(bridge.handle_line(notification), None);

        let mut bridge = Bridge::new(dir.path().join("missing.json"));
        assert_eq!(bridge.handle_line(notification), None);
    }

    #[test]
    fn request_errors_preserve_json_rpc_id() {
        let dir = tempfile::tempdir().unwrap();
        let discovery_path = dir.path().join("control_api.json");

        let (port, server) = spawn_http_server(1, |_, _, _| {
            (500, r#"{"error":"Internal server error"}"#.to_string())
        });
        write_discovery(&discovery_path, port, "token");
        let mut bridge = Bridge::new(discovery_path.clone());
        let reply = bridge
            .handle_line(r#"{"jsonrpc":"2.0","id":"req-42","method":"tools/list"}"#)
            .unwrap();
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["jsonrpc"], "2.0");
        assert_eq!(reply["id"], "req-42");
        assert_eq!(reply["error"]["code"], -32000);
        assert!(reply["error"]["message"].as_str().unwrap().contains("500"));
        assert_eq!(
            server.join().unwrap().len(),
            1,
            "HTTP 500 must never be replayed"
        );

        write_discovery(&discovery_path, closed_port(), "token");
        let mut bridge = Bridge::new(discovery_path.clone());
        let reply = bridge
            .handle_line(r#"{"jsonrpc":"2.0","id":9,"method":"ping"}"#)
            .unwrap();
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["jsonrpc"], "2.0");
        assert_eq!(reply["id"], 9);
        assert_eq!(reply["error"]["code"], -32000);
        assert!(reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unreachable"));

        let mut bridge = Bridge::new(dir.path().join("missing.json"));
        let reply = bridge
            .handle_line(r#"{"jsonrpc":"2.0","id":"missing","method":"ping"}"#)
            .unwrap();
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["id"], "missing");
        assert_eq!(reply["error"]["code"], -32000);
    }

    #[test]
    fn rediscovers_after_401_and_retries_once() {
        let dir = tempfile::tempdir().unwrap();
        let discovery_path = dir.path().join("control_api.json");
        let update_path = discovery_path.clone();
        let port_slot = Arc::new(AtomicU16::new(0));
        let handler_slot = port_slot.clone();
        let (port, server) = spawn_http_server(2, move |index, _auth, _body| {
            if index == 0 {
                write_discovery(
                    &update_path,
                    handler_slot.load(Ordering::SeqCst),
                    "new-token",
                );
                (401, r#"{"error":"Bearer token required"}"#.to_string())
            } else {
                (
                    200,
                    r#"{"jsonrpc":"2.0","id":"r1","result":{"ok":true}}"#.to_string(),
                )
            }
        });
        port_slot.store(port, Ordering::SeqCst);
        write_discovery(&discovery_path, port, "old-token");
        let mut bridge = Bridge::new(discovery_path);

        let reply = bridge
            .handle_line(r#"{"jsonrpc":"2.0","id":"r1","method":"ping"}"#)
            .unwrap();
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["jsonrpc"], "2.0");
        assert_eq!(reply["id"], "r1");
        assert_eq!(reply["result"], json!({"ok": true}));

        let seen = server.join().unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].0, "Bearer old-token");
        assert_eq!(seen[1].0, "Bearer new-token");
    }

    #[test]
    fn eof_after_request_write_does_not_retry() {
        let dir = tempfile::tempdir().unwrap();
        let discovery_path = dir.path().join("control_api.json");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let server = thread::spawn(move || {
            let mut seen = 0usize;
            let started = Instant::now();
            let mut idle_deadline: Option<Instant> = None;
            loop {
                if seen >= 1 {
                    let deadline = *idle_deadline
                        .get_or_insert_with(|| Instant::now() + Duration::from_millis(200));
                    if Instant::now() >= deadline {
                        break;
                    }
                } else if started.elapsed() > Duration::from_secs(5) {
                    break;
                }
                match listener.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        stream
                            .set_read_timeout(Some(Duration::from_secs(5)))
                            .unwrap();
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let mut request_line = String::new();
                        reader.read_line(&mut request_line).unwrap();
                        let mut content_length = 0usize;
                        loop {
                            let mut header = String::new();
                            if reader.read_line(&mut header).unwrap() == 0 {
                                break;
                            }
                            if header == "\r\n" || header == "\n" {
                                break;
                            }
                            if let Some((name, value)) = header.split_once(':') {
                                if name.trim().eq_ignore_ascii_case("content-length") {
                                    content_length = value.trim().parse().unwrap();
                                }
                            }
                        }
                        let mut body = vec![0u8; content_length];
                        reader.read_exact(&mut body).unwrap();
                        seen += 1;
                        // Close after the request was fully received: the client
                        // must treat this as AfterSend and must not replay.
                        drop(reader);
                        drop(stream);
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            seen
        });
        write_discovery(&discovery_path, port, "token");
        let mut bridge = Bridge::new(discovery_path);
        let reply = bridge
            .handle_line(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call"}"#)
            .unwrap();
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["id"], 3);
        assert_eq!(reply["error"]["code"], -32000);
        assert_eq!(
            server.join().unwrap(),
            1,
            "EOF after request write must not execute a second request"
        );
    }

    #[test]
    fn chunked_response_returns_without_waiting_for_eof() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let mut content_length = 0usize;
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap() == 0 {
                    break;
                }
                if header == "\r\n" || header == "\n" {
                    break;
                }
                if let Some((name, value)) = header.split_once(':') {
                    if name.trim().eq_ignore_ascii_case("content-length") {
                        content_length = value.trim().parse().unwrap();
                    }
                }
            }
            let mut body = vec![0u8; content_length];
            reader.read_exact(&mut body).unwrap();
            let payload = r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#;
            let chunked = format!(
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: application/json\r\n\r\n{:x}\r\n{payload}\r\n0\r\n\r\n",
                payload.len()
            );
            stream.write_all(chunked.as_bytes()).unwrap();
            stream.flush().unwrap();
            // Keep the socket open until the client has finished reading.
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
        });

        let url = format!("http://127.0.0.1:{port}/mcp");
        let started = Instant::now();
        let response = post_json(
            &url,
            "token",
            br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        )
        .expect("chunked response");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "chunked reader waited for socket EOF"
        );
        assert_eq!(response.status, 200);
        assert_eq!(
            String::from_utf8(response.body).unwrap(),
            r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#
        );
        let _ = release_tx.send(());
        server.join().unwrap();
    }

    #[test]
    fn overflowing_chunk_size_is_rejected() {
        assert!(parse_chunk_size(b"10000000000000000").is_err());
        assert!(parse_chunk_size(b"zz").is_err());
        assert_eq!(parse_chunk_size(b"a").unwrap(), 10);
    }
}
