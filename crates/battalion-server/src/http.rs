// SPDX-License-Identifier: MPL-2.0
//! WEB-2: the gateway's small HTTP/1.1: one request per connection (`Connection: close`), a head and a body with hard caps (the
//! `web.*` settings), no chunked bodies. Kept small on purpose: the gateway serves a handful of routes, and a request it does not
//! understand is refused, never guessed at.

use crate::settings::WebSettings;
use serde_json::{json, Value};
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

/// One request.
#[derive(Debug)]
pub struct Request {
    pub method: String,
    /// The path, without the query.
    pub path: String,
    pub query: String,
    /// Header names in lower case.
    pub headers: Vec<(String, String)>,
    /// Bytes read past the head (the start of the body).
    pub rest: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// Query parameter `key` (no percent decoding: the gateway's parameters are numbers).
    pub fn query(&self, key: &str) -> Option<&str> {
        self.query.split('&').filter_map(|kv| kv.split_once('=')).find(|(k, _)| *k == key).map(|(_, v)| v)
    }
}

/// Why a request was not read: an answer to give, or nothing to answer (the peer went away).
pub enum ReadError {
    Answer(Reply),
    Gone,
}

/// SEC-REVIEW-2: reads `stream` until `end`, however little comes at a time (a socket's own limit starts again with every byte). The
/// socket has its limit back when this is dropped.
struct Within<'a> {
    stream: &'a mut TcpStream,
    limit: Duration,
    end: Instant,
}

impl<'a> Within<'a> {
    fn new(stream: &'a mut TcpStream, ms: u64) -> Within<'a> {
        let limit = Duration::from_millis(ms.max(1));
        Within { stream, limit, end: Instant::now() + limit }
    }
}

impl Read for Within<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left.max(Duration::from_millis(1))))?;
        self.stream.read(buf)
    }
}

impl Drop for Within<'_> {
    fn drop(&mut self) {
        let _ = self.stream.set_read_timeout(Some(self.limit));
    }
}

/// Read one request head from `stream`.
pub fn read_head(stream: &mut TcpStream, s: &WebSettings) -> Result<Request, ReadError> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = vec![0u8; s.max_header_bytes.max(1)];
    // The whole head within web.readTimeoutMs.
    let mut within = Within::new(stream, s.read_timeout_ms);
    loop {
        let n = match within.read(&mut chunk) {
            Ok(0) => return Err(ReadError::Gone),
            Ok(n) => n,
            Err(_) => return Err(ReadError::Gone),
        };
        buf.extend_from_slice(&chunk[..n]);
        let mut headers = vec![httparse::EMPTY_HEADER; s.max_headers.max(1)];
        let mut req = httparse::Request::new(&mut headers);
        match req.parse(&buf) {
            Ok(httparse::Status::Complete(len)) => {
                let target = req.path.unwrap_or("/");
                let (path, query) = target.split_once('?').unwrap_or((target, ""));
                let headers = req
                    .headers
                    .iter()
                    .map(|h| (h.name.to_ascii_lowercase(), String::from_utf8_lossy(h.value).trim().to_string()))
                    .collect();
                return Ok(Request { method: req.method.unwrap_or("").to_string(), path: path.to_string(), query: query.to_string(), headers, rest: buf[len..].to_vec() });
            }
            Ok(httparse::Status::Partial) if buf.len() < s.max_header_bytes => continue,
            Ok(httparse::Status::Partial) => return Err(ReadError::Answer(Reply::error("too_large", "the request head is too large"))),
            Err(httparse::Error::TooManyHeaders) => return Err(ReadError::Answer(Reply::error("too_large", "the request has too many headers"))),
            Err(_) => return Err(ReadError::Answer(Reply::error("bad_request", "the request does not read as HTTP/1.1"))),
        }
    }
}

/// Read the body of `req` (a `Content-Length` one, at most `web.maxBodyBytes`).
pub fn read_body(stream: &mut TcpStream, req: &Request, s: &WebSettings) -> Result<Vec<u8>, ReadError> {
    body_of(stream, req, s.max_body_bytes)
}

/// SEC-REVIEW-2: [`read_body`] for a caller nobody has signed in yet: small (`web.unsignedMaxBodyBytes`), and all of it within
/// `web.readTimeoutMs`.
pub fn read_unsigned_body(stream: &mut TcpStream, req: &Request, s: &WebSettings) -> Result<Vec<u8>, ReadError> {
    body_of(&mut Within::new(stream, s.read_timeout_ms), req, s.unsigned_max_body_bytes.min(s.max_body_bytes))
}

fn body_of(stream: &mut impl Read, req: &Request, max: usize) -> Result<Vec<u8>, ReadError> {
    if req.header("transfer-encoding").is_some() {
        return Err(ReadError::Answer(Reply::error("length_required", "send the body with a Content-Length, not chunked")));
    }
    let len: usize = req.header("content-length").ok_or_else(|| ReadError::Answer(Reply::error("length_required", "a Content-Length is needed")))?.parse().map_err(|_| ReadError::Answer(Reply::error("bad_request", "the Content-Length is not a number")))?;
    if len > max {
        return Err(ReadError::Answer(Reply::error("too_large", format!("That is too large to send: at most {max} bytes."))));
    }
    let mut body = req.rest.clone();
    body.truncate(len);
    if body.len() < len {
        let mut more = vec![0u8; len - body.len()];
        stream.read_exact(&mut more).map_err(|_| ReadError::Gone)?;
        body.extend_from_slice(&more);
    }
    Ok(body)
}

pub const CACHE_CONTROL: &str = "Cache-Control";

/// Whether the request takes a gzip body (`Accept-Encoding`; `gzip;q=0` is a no).
pub fn takes_gzip(req: &Request) -> bool {
    req.header("accept-encoding").is_some_and(|v| {
        v.split(',').any(|e| {
            let mut parts = e.split(';').map(str::trim);
            parts.next().is_some_and(|n| n.eq_ignore_ascii_case("gzip")) && !parts.any(|q| q.strip_prefix("q=").and_then(|q| q.parse::<f32>().ok()) == Some(0.0))
        })
    })
}

/// One answer.
pub struct Reply {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Body,
    /// More headers (WEB-3: `Set-Cookie`, `Location`, `Retry-After`).
    pub headers: Vec<(&'static str, String)>,
}

pub enum Body {
    Bytes(Vec<u8>),
    File(std::fs::File, u64),
    /// UNIFY-5: a body read as it is sent (a file of a remote root), with its length.
    Stream(Box<dyn io::Read + Send>, u64),
}

impl Reply {
    pub fn json(status: u16, v: &Value) -> Reply {
        Reply { status, content_type: "application/json", body: Body::Bytes(v.to_string().into_bytes()), headers: Vec::new() }
    }

    /// WEB-3: send the browser to `location` (a redirect sign-in).
    pub fn redirect(location: &str) -> Reply {
        Reply { status: FOUND, content_type: "text/plain; charset=utf-8", body: Body::Bytes(Vec::new()), headers: vec![("Location", location.to_string())] }
    }

    /// The same answer with one more header. A value holding a line break is dropped (no header injection).
    pub fn with_header(mut self, name: &'static str, value: String) -> Reply {
        if !value.contains(['\r', '\n']) {
            self.headers.push((name, value));
        }
        self
    }

    /// The `/v1` error shape `{ok: false, code, error}`, with the status [`status_of`] gives the code.
    pub fn error(code: &str, message: impl Into<String>) -> Reply {
        Reply::json(status_of(code), &json!({"ok": false, "code": code, "error": message.into()}))
    }

    /// Write the answer and end the exchange. `head_only`: a HEAD request (the headers, no body).
    pub fn write(self, stream: &mut impl Write, head_only: bool) -> io::Result<()> {
        let len = match &self.body {
            Body::Bytes(b) => b.len() as u64,
            Body::File(_, n) | Body::Stream(_, n) => *n,
        };
        let extra: String = self.headers.iter().map(|(n, v)| format!("{n}: {v}\r\n")).collect();
        // Nothing is kept by the browser unless the answer says so itself (BUG-HUNT-2: the shell's hashed files).
        let keep = if self.headers.iter().any(|(n, _)| *n == CACHE_CONTROL) { "" } else { "Cache-Control: no-store\r\n" };
        let head = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {len}\r\n{keep}X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n{extra}Connection: close\r\n\r\n",
            self.status,
            reason(self.status),
            self.content_type
        );
        stream.write_all(head.as_bytes())?;
        if !head_only {
            match self.body {
                Body::Bytes(b) => stream.write_all(&b)?,
                Body::File(mut f, _) => {
                    io::copy(&mut f, stream)?;
                }
                Body::Stream(r, n) => {
                    io::copy(&mut io::Read::take(r, n), stream)?;
                }
            }
        }
        stream.flush()
    }
}

/// TUNNEL-APPS-1: after an answer that may have left some of the request unread (a POST refused by its headers): say no more is
/// coming, then read what the browser still sends until it closes, for at most `limit`. Closing with bytes unread resets the
/// connection, and a reset can take the answer with it before the browser has read it.
pub fn drain(stream: &mut TcpStream, limit: std::time::Duration) {
    if stream.shutdown(std::net::Shutdown::Write).is_err() || stream.set_read_timeout(Some(limit)).is_err() {
        return;
    }
    let end = std::time::Instant::now() + limit;
    let mut buf = [0u8; 16 * 1024]; // not-a-limit: a read buffer
    while std::time::Instant::now() < end && stream.read(&mut buf).is_ok_and(|n| n > 0) {}
}

// status:begin
/// The status of an answer that is not an error.
pub const OK: u16 = 200;
/// An answer with no body (SRV-WORKER-1: a sandbox page's CORS preflight to its process part).
pub const NO_CONTENT: u16 = 204;
/// A redirect (WEB-3's redirect sign-in).
pub const FOUND: u16 = 302;
// status:end

/// The HTTP status of a `/v1` error code: the request's fault (4xx), the state of things (409), or the OS's (500). The shell's
/// own codes (`unknown_command`, `bad_args`, `denied`, `locked`, a body's `[code]`) and the gateway's share this one table.
pub fn status_of(code: &str) -> u16 {
    // status:begin
    match code {
        "bad_args" | "bad_request" | "bad_frame" | "bad_path" => 400,
        "sign_in" | "sign_in_failed" => 401,
        "denied" | "origin" | "host" | "csrf" | "leaves_root" | "private" => 403,
        "unknown_command" | "not_found" => 404,
        "method_not_allowed" => 405,
        "length_required" => 411,
        "too_large" => 413,
        "unsupported_media_type" => 415,
        "rate_limited" => 429,
        "failed" | "io" => 500,
        "busy" => 503,
        "app_timeout" => 504,
        _ => 409, // locked, not_available, ...: the state of things, not the request
    }
    // status:end
}

fn reason(status: u16) -> &'static str {
    // status:begin
    match status {
        101 => "Switching Protocols",
        200 => "OK",
        204 => "No Content",
        302 => "Found",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Internal Server Error",
    }
    // status:end
}

/// The content type of a static file, by its extension.
pub fn content_type(path: &std::path::Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("wasm") => "application/wasm",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
