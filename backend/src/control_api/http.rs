use serde_json::{json, Value};
use std::{collections::HashMap, io};
use subtle::ConstantTimeEq;
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
};

const MAX_HEADERS: usize = 16 * 1024;
const MAX_BODY: usize = 1024 * 1024;

/// Dedicated SSE writer headers. Finite REST/MCP responses keep `Content-Length`.
pub(super) const EVENT_STREAM_HEADERS: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\nX-Accel-Buffering: no\r\n\r\n";

pub(super) struct Request {
    pub method: String,
    pub target: String,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

#[derive(Debug)]
pub(super) struct ApiError(pub u16, pub String);

impl ApiError {
    pub fn bad(message: impl Into<String>) -> Self {
        Self(400, message.into())
    }

    pub fn internal(error: impl std::fmt::Display) -> Self {
        log::warn!("Control API operation failed: {error}");
        Self(500, "Internal server error".into())
    }
}

pub(super) struct Response {
    pub status: u16,
    pub body: Option<Value>,
}

impl Response {
    pub fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            body: Some(body),
        }
    }

    pub fn empty(status: u16) -> Self {
        Self { status, body: None }
    }

    pub async fn write(self, stream: &mut (impl AsyncWrite + Unpin)) -> io::Result<()> {
        let body = self.body.map(|body| body.to_string()).unwrap_or_default();
        let reason = match self.status {
            200 => "OK",
            202 => "Accepted",
            400 => "Bad Request",
            401 => "Unauthorized",
            403 => "Forbidden",
            404 => "Not Found",
            405 => "Method Not Allowed",
            408 => "Request Timeout",
            409 => "Conflict",
            412 => "Precondition Failed",
            413 => "Content Too Large",
            431 => "Request Header Fields Too Large",
            502 => "Bad Gateway",
            503 => "Service Unavailable",
            504 => "Gateway Timeout",
            _ => "Internal Server Error",
        };
        let extra = match self.status {
            401 => "WWW-Authenticate: Bearer\r\n",
            405 => "Allow: POST\r\n",
            _ => "",
        };
        let content_type = if body.is_empty() {
            ""
        } else {
            "Content-Type: application/json\r\n"
        };
        let head = format!(
            "HTTP/1.1 {} {reason}\r\nConnection: close\r\nCache-Control: no-store\r\n{extra}{content_type}Content-Length: {}\r\n\r\n",
            self.status, body.len()
        );
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await
    }
}

impl From<ApiError> for Response {
    fn from(ApiError(status, message): ApiError) -> Self {
        Self::json(status, json!({"error": message}))
    }
}

impl Request {
    pub async fn read(
        stream: &mut (impl AsyncRead + Unpin),
        token: &str,
        authority: &str,
    ) -> Result<Self, ApiError> {
        let mut data = Vec::new();
        let mut buffer = [0; 4096];
        let ParsedHead {
            mut request,
            offset,
            length,
        } = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let count = stream
                    .read(&mut buffer)
                    .await
                    .map_err(|_| ApiError::bad("Read failed"))?;
                if count == 0 {
                    return Err(ApiError::bad("Incomplete HTTP headers"));
                }
                data.extend_from_slice(&buffer[..count]);
                if let Some(parsed) = parse_head(&data)? {
                    return Ok(parsed);
                }
                if data.len() >= MAX_HEADERS {
                    return Err(ApiError(431, "Headers too large".into()));
                }
            }
        })
        .await
        .map_err(|_| ApiError(408, "Request headers timed out".into()))??;

        if !authorized(
            request.headers.get("authorization").map(String::as_str),
            token,
        ) {
            return Err(ApiError(401, "Bearer token required".into()));
        }
        let port = authority
            .strip_prefix("127.0.0.1:")
            .ok_or_else(|| ApiError(500, "Invalid listener authority".into()))?;
        let local_host = format!("localhost:{port}");
        let host = request.headers.get("host").map(String::as_str);
        if !matches!(host, Some(host) if host == authority || host.eq_ignore_ascii_case(&local_host))
        {
            return Err(ApiError(403, "Invalid Host".into()));
        }
        if request.headers.get("origin").is_some_and(|origin| {
            origin != &format!("http://{authority}") && origin != &format!("http://{local_host}")
        }) {
            return Err(ApiError(403, "Invalid Origin".into()));
        }
        let mut body = (&data[offset..]).chain(stream);
        let Some(length) = length else {
            request.body = read_chunked(&mut BufReader::new(body)).await?;
            return Ok(request);
        };
        if length > MAX_BODY {
            return Err(ApiError(413, "Body too large".into()));
        }
        request.body = vec![0; length];
        body.read_exact(&mut request.body)
            .await
            .map_err(|_| ApiError::bad("Incomplete HTTP body"))?;
        Ok(request)
    }
}

struct ParsedHead {
    request: Request,
    offset: usize,
    // A missing length here denotes chunked framing.
    length: Option<usize>,
}

fn parse_head(data: &[u8]) -> Result<Option<ParsedHead>, ApiError> {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut parsed = httparse::Request::new(&mut headers);
    let offset = match parsed.parse(data) {
        Ok(httparse::Status::Partial) => return Ok(None),
        Ok(httparse::Status::Complete(offset)) => offset,
        Err(httparse::Error::TooManyHeaders) => {
            return Err(ApiError(431, "Too many headers".into()))
        }
        Err(_) => return Err(ApiError::bad("Malformed HTTP headers")),
    };
    if offset > MAX_HEADERS {
        return Err(ApiError(431, "Headers too large".into()));
    }
    let target = parsed
        .path
        .filter(|path| path.starts_with('/') && !path.starts_with("//"))
        .ok_or_else(|| ApiError::bad("Expected an origin-form request target"))?;
    let mut request = Request {
        method: parsed.method.unwrap_or_default().to_owned(),
        target: target.to_owned(),
        headers: HashMap::new(),
        body: Vec::new(),
    };
    for header in parsed.headers {
        let name = header.name.to_ascii_lowercase();
        let value = std::str::from_utf8(header.value)
            .map_err(|_| ApiError::bad("Invalid HTTP header value"))?;
        if request
            .headers
            .insert(name, value.trim_matches([' ', '\t']).into())
            .is_some()
        {
            return Err(ApiError::bad("Duplicate HTTP header"));
        }
    }
    if let Some(encoding) = request.headers.get("transfer-encoding") {
        if !encoding.eq_ignore_ascii_case("chunked")
            || request.headers.contains_key("content-length")
        {
            return Err(ApiError::bad("Invalid Transfer-Encoding"));
        }
        return Ok(Some(ParsedHead {
            request,
            offset,
            length: None,
        }));
    }
    let length = request
        .headers
        .get("content-length")
        .map(|value| {
            if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(ApiError::bad("Invalid Content-Length"));
            }
            value
                .parse()
                .map_err(|_| ApiError::bad("Invalid Content-Length"))
        })
        .transpose()?
        .unwrap_or(0);
    Ok(Some(ParsedHead {
        request,
        offset,
        length: Some(length),
    }))
}

async fn read_chunked(reader: &mut (impl AsyncBufRead + Unpin)) -> Result<Vec<u8>, ApiError> {
    let invalid = || ApiError::bad("Invalid chunked HTTP body");
    let mut body = Vec::new();
    let mut metadata_budget = MAX_HEADERS;
    let mut line = Vec::new();
    loop {
        let line_bytes = read_chunk_line(reader, &mut line, metadata_budget).await?;
        metadata_budget -= line_bytes;
        let size = match httparse::parse_chunk_size(&line) {
            Ok(httparse::Status::Complete((end, size))) if end == line.len() => size,
            _ => return Err(invalid()),
        };
        if size == 0 {
            // Consume bounded trailer fields. They never supply routing or auth data.
            while line != b"\r\n" {
                metadata_budget -= read_chunk_line(reader, &mut line, metadata_budget).await?;
            }
            return Ok(body);
        }
        if size > (MAX_BODY - body.len()) as u64 {
            return Err(ApiError(413, "Body too large".into()));
        }
        let start = body.len();
        body.resize(start + size as usize, 0);
        reader
            .read_exact(&mut body[start..])
            .await
            .map_err(|_| invalid())?;
        let mut end = [0; 2];
        reader.read_exact(&mut end).await.map_err(|_| invalid())?;
        if end != *b"\r\n" {
            return Err(invalid());
        }
    }
}

async fn read_chunk_line(
    reader: &mut (impl AsyncBufRead + Unpin),
    line: &mut Vec<u8>,
    limit: usize,
) -> Result<usize, ApiError> {
    line.clear();
    let count = reader
        .take(limit as u64)
        .read_until(b'\n', line)
        .await
        .map_err(|_| ApiError::bad("Incomplete chunked HTTP body"))?;
    if !line.ends_with(b"\r\n") {
        return Err(ApiError::bad("Invalid chunked HTTP line"));
    }
    Ok(count)
}

fn authorized(header: Option<&str>, token: &str) -> bool {
    header
        .and_then(|value| value.split_once(' '))
        .is_some_and(|(scheme, candidate)| {
            scheme.eq_ignore_ascii_case("Bearer")
                && bool::from(
                    candidate
                        .trim_start_matches(' ')
                        .as_bytes()
                        .ct_eq(token.as_bytes()),
                )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_request_and_rejects_auth_and_origin_before_body() {
        let raw = "PATCH /v1/settings HTTP/1.1\r\nHost: 127.0.0.1:18423\r\nauthorization: bearer abc\r\nContent-Length: 2\r\n\r\n{}";
        let request = Request::read(&mut raw.as_bytes(), "abc", "127.0.0.1:18423")
            .await
            .unwrap();
        assert_eq!(request.method, "PATCH");
        assert_eq!(request.target, "/v1/settings");
        assert_eq!(request.body, b"{}");
        let raw = raw.replace(
            "Content-Length:",
            "Origin: https://example.com\r\nContent-Length:",
        );
        assert_eq!(
            Request::read(&mut raw.as_bytes(), "xyz", "127.0.0.1:18423")
                .await
                .err()
                .unwrap()
                .0,
            401
        );
        assert_eq!(
            Request::read(&mut raw.as_bytes(), "abc", "127.0.0.1:18423")
                .await
                .err()
                .unwrap()
                .0,
            403
        );
    }

    #[test]
    fn authenticates_only_matching_bearer_tokens() {
        assert!(authorized(Some("Bearer abcd"), "abcd"));
        for header in [
            None,
            Some("Basic abcd"),
            Some("Bearer abc"),
            Some("Bearer zbcd"),
            Some("Bearer abcz"),
        ] {
            assert!(!authorized(header, "abcd"));
        }
    }

    #[test]
    fn rejects_ambiguous_or_malformed_framing() {
        assert!(parse_head(b"GET / HTTP/1.1\r\n").unwrap().is_none());
        for headers in [
            "Content-Length: 3\r\nContent-Length: 2",
            "Content-Length: +2",
            "Transfer-Encoding: chunked\r\nContent-Length: 2",
            "Broken header",
        ] {
            let raw = format!("POST /mcp HTTP/1.1\r\n{headers}\r\n\r\n");
            assert!(parse_head(raw.as_bytes()).is_err());
        }
    }

    #[tokio::test]
    async fn reads_chunked_bodies_and_rejects_bad_or_oversized_chunks() {
        let head = "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:18423\r\nAuthorization: Bearer abc\r\nTransfer-Encoding: chunked\r\n\r\n";
        let raw = format!("{head}1\r\n{{\r\n1\r\n}}\r\n0\r\nExtra: value\r\n\r\n");
        let request = Request::read(&mut raw.as_bytes(), "abc", "127.0.0.1:18423")
            .await
            .unwrap();
        assert_eq!(request.body, b"{}");
        for (body, status) in [("1\r\nx\n\n", 400), ("100001\r\n", 413)] {
            let raw = format!("{head}{body}");
            assert_eq!(
                Request::read(&mut raw.as_bytes(), "abc", "127.0.0.1:18423")
                    .await
                    .err()
                    .unwrap()
                    .0,
                status
            );
        }
    }

    #[tokio::test]
    async fn writes_byte_length_and_bearer_challenge() {
        let mut bytes = Vec::new();
        Response::json(401, json!("é"))
            .write(&mut bytes)
            .await
            .unwrap();
        let wire = String::from_utf8(bytes).unwrap();
        assert!(wire.starts_with("HTTP/1.1 401 Unauthorized\r\n"));
        assert!(wire.contains("WWW-Authenticate: Bearer\r\n"));
        assert!(wire.ends_with("Content-Length: 4\r\n\r\n\"é\""));
    }
}
