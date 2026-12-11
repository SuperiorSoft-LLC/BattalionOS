// SPDX-License-Identifier: MPL-2.0
//! WEB-2: the gateway. It holds NO command logic: a request is decoded, handed to [`ShellApi::call`] (the same table the desktop's
//! Tauri commands call), and the answer encoded. Routes:
//!
//! - `GET /v1/health` -> `{ok: true, value: {status: "ok", seq}}`.
//! - `POST /v1/call` `{cmd, args}` -> `{ok: true, value}` or `{ok: false, code, error}` (the status from [`crate::http::status_of`]).
//! - `GET /v1/ws[?since=<seq>]` -> a WebSocket ([`crate::ws`]): calls `{id, cmd, args}` -> `{id, ok, value}` / `{id, ok: false, code,
//!   error}`, events `{event, seq, payload}`.
//! - `GET` / `HEAD` anything else -> a static file under `web.root` (the shell bundle, WEB-4).
//!
//! Who calls: with login off (the only way a start may listen past loopback is login on, [`crate::settings::check_listen`]) every
//! call runs as the session principal, `auto`-signed at start like the desktop, on label `main`. With login on, `/v1/call` and
//! `/v1/ws` answer `sign_in` until web sign-in exists (WEB-3): there is no way yet to tell who a browser is.
//!
//! Every request, static files included, must name an allowed `Host` (the loopback names or `web.allowedHosts`: a DNS-rebinding
//! page names its own) and, if it carries an `Origin`, the same one (a page of another site is refused; a WebSocket has no CORS).

use crate::http::{self, Body, ReadError, Reply, Request};
use crate::settings::{check_listen, WebSettings};
use battalion_host::shell::{access, ShellApi, ShellCtx, ShellError};
use battalion_host::Transport;
use serde_json::{json, Value};
use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// What every connection shares.
pub(crate) struct Shared {
    pub shell: Arc<ShellApi>,
    pub settings: WebSettings,
    pub login_on: bool,
    /// `web.root` resolved (absolute), when set.
    pub root: Option<PathBuf>,
    active: AtomicUsize,
}

/// A running gateway. Dropping it stops accepting (open WebSockets end with their peer).
pub struct Gateway {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Gateway {
    /// Listen on `settings.listen` and serve `shell`. Refused (`InvalidInput`) when the address is not loopback and login is off.
    /// `home`: what a relative `web.root` is under.
    pub fn start(shell: Arc<ShellApi>, settings: WebSettings, login_on: bool) -> io::Result<Gateway> {
        let want = check_listen(&settings.listen, login_on).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let listener = TcpListener::bind(want)?;
        let addr = listener.local_addr()?;
        let root = (!settings.root.trim().is_empty()).then(|| {
            let r = PathBuf::from(settings.root.trim());
            let r = if r.is_absolute() { r } else { shell.core.paths.root().join(r) };
            r.canonicalize().unwrap_or(r)
        });
        let shared = Arc::new(Shared { shell, settings, login_on, root, active: AtomicUsize::new(0) });
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        let thread = std::thread::Builder::new().name("bos-gateway".into()).spawn(move || accept(listener, shared, st))?;
        Ok(Gateway { addr, stop, thread: Some(thread) })
    }

    /// The address it listens on (the port chosen when `web.listen` named port 0).
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Serve until the process ends.
    pub fn wait(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the accept loop so it sees the flag.
        let _ = TcpStream::connect(self.addr);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn accept(listener: TcpListener, shared: Arc<Shared>, stop: Arc<AtomicBool>) {
    for conn in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let Ok(stream) = conn else {
            // A failed accept (out of descriptors): wait one poll before the next, never spin.
            std::thread::sleep(Duration::from_millis(shared.settings.poll_ms));
            continue;
        };
        let shared = shared.clone();
        let _ = std::thread::Builder::new().name("bos-gateway-conn".into()).spawn(move || connection(stream, shared));
    }
}

/// Counts a connection while it lives.
struct Slot<'a>(&'a AtomicUsize);
impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn connection(mut stream: TcpStream, shared: Arc<Shared>) {
    let s = &shared.settings;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(s.read_timeout_ms)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(s.write_timeout_ms)));
    let _ = stream.set_nodelay(true);
    let n = shared.active.fetch_add(1, Ordering::SeqCst) + 1;
    let _slot = Slot(&shared.active);
    let req = match http::read_head(&mut stream, s) {
        Ok(r) => r,
        Err(ReadError::Answer(r)) => return finish(&mut stream, r, false),
        Err(ReadError::Gone) => return,
    };
    if n > s.max_connections {
        return finish(&mut stream, Reply::error("busy", "the server serves as many connections as it may (web.maxConnections)"), false);
    }
    let head_only = req.method == "HEAD";
    if let Err(r) = check_caller(&req, s) {
        return finish(&mut stream, r, head_only);
    }
    let peer_local = stream.peer_addr().map(|a| a.ip().is_loopback()).unwrap_or(false);
    let transport = if peer_local { Transport::Local } else { Transport::Remote };
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1/health") => finish(&mut stream, Reply::json(http::OK, &json!({"ok": true, "value": {"status": "ok", "seq": shared.shell.events().seq()}})), false),
        ("POST", "/v1/call") => {
            let r = call_route(&mut stream, &req, &shared, transport);
            finish(&mut stream, r, false)
        }
        ("GET", "/v1/ws") => {
            if shared.login_on {
                return finish(&mut stream, sign_in_needed(), false);
            }
            crate::ws::upgrade(stream, req, shared.clone(), transport)
        }
        (_, p) if p == "/v1" || p.starts_with("/v1/") => {
            let known = matches!(p, "/v1/health" | "/v1/call" | "/v1/ws");
            let r = if known { Reply::error("method_not_allowed", format!("{} is not served on {p}", req.method)) } else { Reply::error("not_found", format!("{p} is not a route")) };
            finish(&mut stream, r, head_only)
        }
        ("GET" | "HEAD", p) => {
            let r = static_file(&shared, p);
            finish(&mut stream, r, head_only)
        }
        _ => finish(&mut stream, Reply::error("method_not_allowed", format!("{} is not served", req.method)), false),
    }
}

fn finish(stream: &mut TcpStream, r: Reply, head_only: bool) {
    let _ = r.write(stream, head_only);
}

fn sign_in_needed() -> Reply {
    Reply::error("sign_in", "login is on, and web sign-in is not available on this server yet")
}

/// The `Host` must be one this server answers to (a DNS-rebinding page names its own); an `Origin`, if sent, must be this same
/// host (a page of another site may not call the shell, and a WebSocket upgrade has no CORS to stop it).
fn check_caller(req: &Request, s: &WebSettings) -> Result<(), Reply> {
    let host = req.header("host").ok_or_else(|| Reply::error("host", "the request names no Host"))?;
    if !host_allowed(host, s) {
        return Err(Reply::error("host", format!("this server does not answer to '{host}'")));
    }
    if let Some(origin) = req.header("origin") {
        let same = origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://")).is_some_and(|o| o.eq_ignore_ascii_case(host));
        if !same {
            return Err(Reply::error("origin", "a page of another origin may not call this server"));
        }
    }
    Ok(())
}

/// Is `host` (`name[:port]`) a loopback name or one of `web.allowedHosts`?
pub(crate) fn host_allowed(host: &str, s: &WebSettings) -> bool {
    let name = if host.starts_with('[') { host.split_inclusive(']').next().unwrap_or(host) } else { host.rsplit_once(':').map(|(n, _)| n).unwrap_or(host) };
    let name = name.to_ascii_lowercase();
    matches!(name.as_str(), "localhost" | "127.0.0.1" | "[::1]") || s.allowed_hosts.iter().any(|h| h.eq_ignore_ascii_case(&name))
}

/// The caller of a gateway call: the session principal on label `main` (see the module doc), over `transport`.
pub(crate) fn ctx(shared: &Shared, transport: Transport) -> ShellCtx {
    ShellCtx { principal: shared.shell.core.principal(), label: access::MAIN.to_string(), transport }
}

/// Run one call through the shell table. A body that panics answers `failed`, never its panic text.
pub(crate) fn run_call(shared: &Shared, transport: Transport, cmd: &str, args: Value) -> Result<Value, ShellError> {
    let c = ctx(shared, transport);
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| shared.shell.call(&c, cmd, args))).unwrap_or_else(|_| Err(ShellError::new("failed", format!("'{cmd}' failed inside the OS"))))
}

/// A call frame's `{cmd, args}`, or why it is not one.
pub(crate) fn parse_call(v: &Value) -> Result<(String, Value), ShellError> {
    let cmd = v.get("cmd").and_then(Value::as_str).filter(|c| !c.is_empty()).ok_or_else(|| ShellError::new("bad_request", "a call names its command: {\"cmd\": \"os_...\", \"args\": {...}}"))?;
    Ok((cmd.to_string(), v.get("args").cloned().unwrap_or(Value::Null)))
}

/// The `/v1` answer of a call result (without the WebSocket's `id`).
pub(crate) fn answer(r: Result<Value, ShellError>) -> Value {
    match r {
        Ok(value) => json!({"ok": true, "value": value}),
        Err(e) => json!({"ok": false, "code": e.code, "error": e.message}),
    }
}

fn call_route(stream: &mut TcpStream, req: &Request, shared: &Shared, transport: Transport) -> Reply {
    if shared.login_on {
        return sign_in_needed();
    }
    // A JSON content type: a cross-site form post cannot send one without a CORS preflight (the Origin check stops it anyway).
    if !req.header("content-type").is_some_and(|c| c.to_ascii_lowercase().starts_with("application/json")) {
        return Reply::error("unsupported_media_type", "send the call as application/json");
    }
    let body = match http::read_body(stream, req, &shared.settings) {
        Ok(b) => b,
        Err(ReadError::Answer(r)) => return r,
        Err(ReadError::Gone) => return Reply::error("bad_request", "the body ended early"),
    };
    let v: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return Reply::error("bad_request", "the body is not JSON"),
    };
    let (cmd, args) = match parse_call(&v) {
        Ok(c) => c,
        Err(e) => return Reply::error(&e.code, e.message),
    };
    let out = run_call(shared, transport, &cmd, args);
    let status = match &out {
        Ok(_) => http::OK,
        Err(e) => http::status_of(&e.code),
    };
    Reply::json(status, &answer(out))
}

/// A file under `web.root`: `/` is `index.html`; a segment that is empty, `.`, `..`, or holds `\`, `:` or a NUL is refused, and the
/// resolved file must still be under the root (a link out of it is refused).
fn static_file(shared: &Shared, path: &str) -> Reply {
    let not_found = || Reply::error("not_found", "no such file");
    let Some(root) = &shared.root else { return not_found() };
    let Some(decoded) = percent_decode(path) else { return Reply::error("bad_request", "the path does not decode") };
    let rel = decoded.trim_start_matches('/');
    let rel = if rel.is_empty() || rel.ends_with('/') { format!("{rel}index.html") } else { rel.to_string() };
    if rel.split('/').any(|seg| seg.is_empty() || seg == "." || seg == ".." || seg.contains(['\\', ':', '\0'])) {
        return not_found();
    }
    let Ok(file) = root.join(&rel).canonicalize() else { return not_found() };
    if !file.starts_with(root) || !file.is_file() {
        return not_found();
    }
    match std::fs::File::open(&file).and_then(|f| f.metadata().map(|m| (f, m.len()))) {
        Ok((f, len)) => Reply { status: http::OK, content_type: http::content_type(&file), body: Body::File(f, len) },
        Err(_) => not_found(),
    }
}

/// `%XX` decoding of a path; `None` when a sequence is broken or the bytes are not UTF-8.
fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?); // not-a-limit: hexadecimal
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_names_and_the_allowed_hosts_are_answered() {
        let mut s = WebSettings::default();
        for ok in ["127.0.0.1:8080", "localhost", "LOCALHOST:1", "[::1]:8080", "[::1]"] {
            assert!(host_allowed(ok, &s), "{ok}");
        }
        for no in ["evil.example", "evil.example:8080", "127.0.0.1.evil.example", "10.0.0.1:8080"] {
            assert!(!host_allowed(no, &s), "{no}");
        }
        s.allowed_hosts = vec!["os.example".into()];
        assert!(host_allowed("os.example:443", &s));
    }

    #[test]
    fn percent_decoding_refuses_broken_sequences() {
        assert_eq!(percent_decode("/a%20b").as_deref(), Some("/a b"));
        assert_eq!(percent_decode("/%2e%2e/x").as_deref(), Some("/../x"));
        assert_eq!(percent_decode("/%zz"), None);
        assert_eq!(percent_decode("/%2"), None);
    }
}
