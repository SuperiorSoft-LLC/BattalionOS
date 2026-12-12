// SPDX-License-Identifier: MPL-2.0
//! PCREPO-1: the HTTPS server. Plain threads (one per connection, at most `pcRepo.maxConnections`), rustls on top of a
//! std `TcpListener`, and a small HTTP/1.1 reader: the routes are a handful of GETs and one small POST.
//!
//! Order on every connection: peer filter (before TLS), connection cap, TLS 1.3 handshake, then per request: bearer
//! check (except `POST /v1/pair`), per-device rate limit, route. Every error answer is `{"error": "..."}` with fixed
//! text; no path, io error or stack text goes out.

use super::{now_ms, peers, repo, Shared};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

const MAX_PAIR_BODY: usize = 4 << 10;
const MINUTE_MS: u64 = 60_000;

pub(super) struct Running {
    pub addr: SocketAddr,
    stop: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
}

/// LAN off: loopback only. LAN on: every IPv4 interface, filtered by peer address.
pub fn bind_addr(lan: bool, port: u16) -> SocketAddr {
    if lan { SocketAddr::from(([0, 0, 0, 0], port)) } else { SocketAddr::from(([127, 0, 0, 1], port)) }
}

pub(super) fn start(shared: Arc<Shared>, lan: bool, port: u16) -> io::Result<Running> {
    let listener = TcpListener::bind(bind_addr(lan, port))?;
    let addr = listener.local_addr()?;
    let stop = Arc::new(AtomicBool::new(false));
    let ranges = peers::ranges(&shared.settings.allow_peers);
    let s2 = stop.clone();
    let accept = std::thread::Builder::new().name("pc-repo-accept".into()).spawn(move || {
        for stream in listener.incoming() {
            if s2.load(Ordering::SeqCst) {
                break;
            }
            let Ok(stream) = stream else { continue };
            let Ok(peer) = stream.peer_addr() else { continue };
            if !peers::allowed(peer.ip(), &ranges) {
                let _ = stream.shutdown(Shutdown::Both);
                continue;
            }
            if shared.active.load(Ordering::SeqCst) >= shared.settings.max_connections {
                let _ = stream.shutdown(Shutdown::Both);
                continue;
            }
            shared.active.fetch_add(1, Ordering::SeqCst);
            let sh = shared.clone();
            let spawned = std::thread::Builder::new().name("pc-repo-conn".into()).spawn(move || {
                connection(&sh, stream);
                sh.active.fetch_sub(1, Ordering::SeqCst);
            });
            if spawned.is_err() {
                shared.active.fetch_sub(1, Ordering::SeqCst);
            }
        }
    })?;
    Ok(Running { addr, stop, accept: Some(accept) })
}

impl Running {
    /// Stops listening and closes every open connection.
    pub fn stop(mut self, shared: &Shared) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the accept loop (loopback reaches a 0.0.0.0 bind too).
        let _ = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], self.addr.port())), Duration::from_secs(2));
        if let Some(h) = self.accept.take() {
            let _ = h.join();
        }
        shared.close_connections(|_| true);
    }
}

pub(super) struct Request {
    pub(super) method: String,
    pub(super) path: String,
    /// The text after `?` (COLL-SYNC-4: `cursor`, `limit`, `after`), without the `#` part.
    pub(super) query: String,
    headers: Vec<(String, String)>,
    pub(super) body: Vec<u8>,
    keep_alive: bool,
}

impl Request {
    pub(super) fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

pub(super) enum Body {
    Bytes(Vec<u8>),
    File(std::fs::File, u64),
}

pub(super) struct Response {
    pub(super) status: u16,
    pub(super) content_type: &'static str,
    pub(super) etag: Option<String>,
    pub(super) body: Body,
}

pub(super) fn json(status: u16, v: serde_json::Value) -> Response {
    Response { status, content_type: "application/json", etag: None, body: Body::Bytes((v.to_string() + "\n").into_bytes()) }
}

pub(super) fn error(status: u16, msg: &str) -> Response {
    json(status, serde_json::json!({"error": msg}))
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        _ => "Internal Server Error",
    }
}

fn connection(shared: &Arc<Shared>, stream: TcpStream) {
    let timeout = Some(Duration::from_millis(shared.settings.io_timeout_ms.max(1)));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
    let _ = stream.set_nodelay(true);
    let Ok(clone) = stream.try_clone() else { return };
    let id = shared.register(clone);
    let cfg = shared.tls.lock().unwrap().clone();
    if let Ok(conn) = rustls::ServerConnection::new(cfg) {
        let mut tls = rustls::StreamOwned::new(conn, stream);
        let mut pending = Vec::new();
        while let Ok(Some(req)) = read_request(&mut tls, &mut pending, shared.settings.max_header_bytes, shared.settings.max_body_bytes) {
            let keep = req.keep_alive;
            let resp = route(shared, id, &req);
            if write_response(&mut tls, resp, keep).is_err() || !keep {
                break;
            }
        }
        tls.conn.send_close_notify();
        let _ = tls.flush();
        let _ = tls.sock.shutdown(Shutdown::Both);
    }
    shared.unregister(id);
}

/// One request, or `None` when the peer closed between requests. A body may be `max_body` bytes on a `/v1/collections` route
/// (COLL-SYNC-4: a push of records) and 4 KiB everywhere else.
fn read_request(r: &mut impl Read, pending: &mut Vec<u8>, max_header: usize, max_body: usize) -> io::Result<Option<Request>> {
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(i) = pending.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if pending.len() > max_header {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "headers too large"));
        }
        let n = r.read(&mut chunk)?;
        if n == 0 {
            return if pending.is_empty() { Ok(None) } else { Err(io::ErrorKind::UnexpectedEof.into()) };
        }
        pending.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&pending[..end]).to_string();
    pending.drain(..end + 4);
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    let (method, target, version) = (first.next().unwrap_or("").to_string(), first.next().unwrap_or("").to_string(), first.next().unwrap_or(""));
    let headers: Vec<(String, String)> = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect();
    let find = |n: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| v.clone());
    let len: usize = match find("content-length") {
        Some(v) => v.parse().map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad length"))?,
        None => 0,
    };
    let path = target.split(['?', '#']).next().unwrap_or("").to_string();
    let cap = if path.starts_with(super::collections::PREFIX) { max_body.max(MAX_PAIR_BODY) } else { MAX_PAIR_BODY };
    if len > cap || find("transfer-encoding").is_some() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "body too large"));
    }
    while pending.len() < len {
        let n = r.read(&mut chunk)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        pending.extend_from_slice(&chunk[..n]);
    }
    let body: Vec<u8> = pending.drain(..len).collect();
    let conn = find("connection").unwrap_or_default().to_ascii_lowercase();
    let keep_alive = if version == "HTTP/1.0" { conn == "keep-alive" } else { conn != "close" };
    let query = target.split('#').next().unwrap_or("").split_once('?').map(|(_, q)| q.to_string()).unwrap_or_default();
    Ok(Some(Request { method, path, query, headers, body, keep_alive }))
}

fn write_response(w: &mut impl Write, resp: Response, keep: bool) -> io::Result<()> {
    let len = match &resp.body {
        Body::Bytes(b) => b.len() as u64,
        Body::File(_, n) => *n,
    };
    let mut head = format!("HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {len}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: {}\r\n", resp.status, reason(resp.status), resp.content_type, if keep { "keep-alive" } else { "close" });
    if let Some(e) = &resp.etag {
        head.push_str(&format!("ETag: {e}\r\n"));
    }
    head.push_str("\r\n");
    w.write_all(head.as_bytes())?;
    match resp.body {
        Body::Bytes(b) => w.write_all(&b)?,
        Body::File(f, n) => {
            let copied = io::copy(&mut f.take(n), w)?;
            if copied != n {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
    }
    w.flush()
}

const NOT_PAIRED: &str = "this device is not paired with this PC, or it was revoked; pair it again";

fn route(shared: &Arc<Shared>, conn: u64, req: &Request) -> Response {
    let now = now_ms();
    if req.path == "/v1/pair" {
        return if req.method == "POST" { pair(shared, req, now) } else { error(405, "use POST") };
    }
    // Every other route needs a paired device.
    let bearer = req.header("authorization").and_then(|h| h.strip_prefix("Bearer ").or_else(|| h.strip_prefix("bearer "))).unwrap_or("");
    let Some(device) = shared.devices.lock().unwrap().authenticate(bearer, now) else { return error(401, NOT_PAIRED) };
    shared.tag(conn, &device);
    // SYNC-LIVE-1: which phone build is calling, and every collection call in the OS log (the only trace of a sync).
    let client = req.header("x-battalion-client").or_else(|| req.header("user-agent")).unwrap_or("");
    shared.devices.lock().unwrap().note_client(&device, client);
    // PHONE-SYNC-LIVE-1: /v1/hello too, the call a phone makes to learn whether this PC speaks collections before it asks.
    if req.path.starts_with(super::collections::PREFIX) || req.path == "/v1/hello" {
        crate::oslog::line(format!("pcrepo: {} {} from device {device} ({})", req.method, req.path, if client.is_empty() { "no client string" } else { client }));
    }
    if !shared.allow_request(&device, now) {
        return error(429, "too many requests from this device; try again in a minute");
    }
    // PUSH-1: the phone's notices. The one write a device may make is acking its own.
    if req.path == "/v1/notices/ack" {
        return if req.method == "POST" { ack(shared, &device, req) } else { error(405, "use POST") };
    }
    // REMOTE-APPROVE-1: the phone registers its key, and sends its signed answer.
    if req.path == "/v1/approvals/key" {
        return if req.method == "POST" { register_key(shared, &device, req) } else { error(405, "use POST") };
    }
    if req.path == "/v1/approvals/answer" {
        return if req.method == "POST" { approval_answer(shared, &device, req) } else { error(405, "use POST") };
    }
    // COLL-SYNC-4: the collections the person allowed this device (reads and the record writes of a sync).
    if req.path == super::collections::PREFIX || req.path.starts_with(&format!("{}/", super::collections::PREFIX)) {
        let resp = shared.collection_route(&device, req);
        log_collection_call(&shared.paths, &device, req, resp.status);
        return resp;
    }
    if req.method != "GET" {
        return error(405, "read-only: use GET");
    }
    if req.path == "/v1/approvals" {
        let (enabled, list) = shared.approvals_for(&device);
        let has_key = shared.approver(&device).is_some_and(|(_, _, k)| k.is_some());
        return json(200, serde_json::json!({"enabled": enabled, "hasKey": has_key, "approvals": list}));
    }
    if req.path == "/v1/notices" {
        return json(200, serde_json::json!({"notices": shared.pending_notices(&device)}));
    }
    let paths = &shared.paths;
    let armory = crate::armory::Settings::load(paths);
    let key = crate::armory::localrepo::device_key(paths);
    // DEV-INSTALL-1: the shared repo, and the PC's other local repos when "Share my local repos" is on.
    let local_repos = shared.share().local_repos;
    let repos = repo::served(paths, &shared.settings.repo, local_repos);
    match req.path.as_str() {
        // PC-TAILNET-1: `endpoints` = where this PC is reachable now, so a paired phone learns a new address (an overlay that
        // came up after pairing, a new LAN address) whenever it reaches the PC at any one of them.
        "/v1/hello" => {
            let endpoints = shared.listening_port().map(|p| shared.endpoints(p)).unwrap_or_default();
            json(200, serde_json::json!({"name": shared.name(), "pub": key, "repo": shared.settings.repo, "localRepos": local_repos, "serverTime": now, "endpoints": endpoints, "collections": 1}))
        }
        "/v1/catalog.json" => match repo::catalog_of(&repos, key.as_deref(), armory.max_catalog_bytes) {
            Ok(view) => {
                if req.header("if-none-match").is_some_and(|v| v.split(',').any(|t| t.trim() == view.etag)) {
                    return Response { status: 304, content_type: "application/json", etag: Some(view.etag), body: Body::Bytes(Vec::new()) };
                }
                Response { status: 200, content_type: "application/json", etag: Some(view.etag), body: Body::Bytes(view.body) }
            }
            Err(_) => error(500, "the catalog cannot be read"),
        },
        p => {
            let parts: Vec<&str> = p.split('/').collect();
            // PHONE-LOCAL-UPD-2: the OS's own feeds and packages from the local repos (repo.rs, `os_feed` / `os_file`).
            let os = match parts.as_slice() {
                ["", "v1", "os", rest @ ..] => Some((String::new(), rest)),
                ["", "v1", "repos", slug, "os", rest @ ..] if repo::safe_name(slug) => Some((format!("{}{slug}/", repo::REPOS_PREFIX), rest)),
                _ => None,
            };
            if let Some((prefix, rest)) = os {
                return os_route(paths, &shared.settings.repo, &prefix, rest, armory.max_feed_bytes);
            }
            // ["", "v1", "apps", id, file], or DEV-INSTALL-1 ["", "v1", "repos", slug, "apps", id, file]
            let (prefix, id, file) = match parts.as_slice() {
                ["", "v1", "apps", id, file] => (String::new(), *id, *file),
                ["", "v1", "repos", slug, "apps", id, file] if repo::safe_name(slug) => (format!("{}{slug}/", repo::REPOS_PREFIX), *id, *file),
                _ => return error(404, "not found"),
            };
            let Some(dir) = repos.iter().find(|r| r.prefix == prefix).map(|r| r.dir.clone()) else { return error(404, "not found") };
            let Ok(view) = repo::catalog_of(&repos, key.as_deref(), armory.max_catalog_bytes) else { return error(404, "not found") };
            let Some(feeds) = view.feeds.get(&format!("{prefix}{id}")) else { return error(404, "not found") };
            if file.ends_with(".json") {
                if !feeds.contains(file) {
                    return error(404, "not found");
                }
                return match repo::feed(&dir, id, file, armory.max_feed_bytes) {
                    Ok(b) => Response { status: 200, content_type: "application/json", etag: None, body: Body::Bytes(b) },
                    Err(_) => error(404, "not found"),
                };
            }
            if !repo::PACKAGE_EXTS.iter().any(|e| file.ends_with(e)) {
                return error(404, "not found");
            }
            let Some(path) = repo::inside(&dir, id, file) else { return error(404, "not found") };
            match std::fs::File::open(&path).and_then(|f| f.metadata().map(|m| (f, m.len()))) {
                Ok((f, n)) => Response { status: 200, content_type: if file.ends_with(".bosapp") { "application/octet-stream" } else { "text/plain" }, etag: None, body: Body::File(f, n) },
                Err(_) => error(404, "not found"),
            }
        }
    }
}

/// PHONE-LOCAL-UPD-2: `GET /v1/os/<name>.json` (the newest across every local repo of this PC) or an OS package at
/// `/v1/<prefix>os/<path..>`. Anything else under `os/` is 404.
fn os_route(paths: &crate::paths::Paths, primary: &str, prefix: &str, rest: &[&str], max_feed: u64) -> Response {
    let repos = repo::served(paths, primary, true);
    if let [name] = rest {
        if prefix.is_empty() && name.ends_with(".json") {
            return match repo::os_feed(&repos, name, max_feed) {
                Some(b) => Response { status: 200, content_type: "application/json", etag: None, body: Body::Bytes(b) },
                None => error(404, "not found"),
            };
        }
    }
    let Some(dir) = repos.iter().find(|r| r.prefix == prefix).map(|r| r.dir.clone()) else { return error(404, "not found") };
    let Some(path) = repo::os_file(&dir, rest) else { return error(404, "not found") };
    let ct = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("apk")) { "application/vnd.android.package-archive" } else { "application/octet-stream" };
    match std::fs::File::open(&path).and_then(|f| f.metadata().map(|m| (f, m.len()))) {
        Ok((f, n)) => Response { status: 200, content_type: ct, etag: None, body: Body::File(f, n) },
        Err(_) => error(404, "not found"),
    }
}

fn pair(shared: &Arc<Shared>, req: &Request, now: u64) -> Response {
    let v: serde_json::Value = match serde_json::from_slice(&req.body) {
        Ok(v) => v,
        Err(_) => return error(400, "send {\"code\": \"XXXX-XXXX-XXXX-XXXX\", \"deviceName\": \"...\"}"),
    };
    let code = v.get("code").and_then(|c| c.as_str()).unwrap_or("");
    let name = v.get("deviceName").and_then(|c| c.as_str()).unwrap_or("");
    if let Err(e) = shared.codes.lock().unwrap().redeem(code, now) {
        return error(if e == super::pairing::PairError::TooMany { 429 } else { 401 }, e.message());
    }
    let key = v.get("key").and_then(|c| c.as_str()).map(str::to_string);
    let added = shared.devices.lock().unwrap().add(name, now);
    match added {
        Ok((device_id, secret)) => {
            // REMOTE-APPROVE-1: a phone that sends its device key at pairing has it registered at once (a bad key is ignored).
            if let Some(k) = key {
                let _ = shared.register_key(&device_id, &k);
            }
            json(200, serde_json::json!({"deviceId": device_id, "secret": secret}))
        }
        Err(_) => error(500, "the PC could not save the pairing"),
    }
}

/// PUSH-1: `POST /v1/notices/ack {"ids": [..]}`: removes this device's notices with those ids (another device's are untouched).
fn ack(shared: &Arc<Shared>, device: &str, req: &Request) -> Response {
    let ids: Vec<String> = match serde_json::from_slice::<serde_json::Value>(&req.body).ok().and_then(|v| v.get("ids").cloned()).and_then(|i| serde_json::from_value(i).ok()) {
        Some(ids) => ids,
        None => return error(400, "send {\"ids\": [\"...\"]}"),
    };
    match shared.ack_notices(device, &ids) {
        Ok(n) => json(200, serde_json::json!({"acked": n})),
        Err(_) => error(500, "the PC could not save the notices"),
    }
}

/// REMOTE-APPROVE-1: `POST /v1/approvals/key {"key": "<minisign public line>"}`: set once per pairing.
fn register_key(shared: &Arc<Shared>, device: &str, req: &Request) -> Response {
    let key = serde_json::from_slice::<serde_json::Value>(&req.body).ok().and_then(|v| v.get("key").and_then(|k| k.as_str()).map(str::to_string));
    let Some(key) = key else { return error(400, "send {\"key\": \"<public key>\"}") };
    match shared.register_key(device, &key) {
        Ok(()) => json(200, serde_json::json!({"ok": true})),
        Err(super::pairing::KeyError::Invalid) => error(400, "that is not a usable public key"),
        Err(super::pairing::KeyError::Different) => error(409, "another key is registered for this phone; pair it again to change it"),
        Err(super::pairing::KeyError::NoDevice) => error(401, NOT_PAIRED),
    }
}

/// REMOTE-APPROVE-1: `POST /v1/approvals/answer` with a signed answer.
fn approval_answer(shared: &Arc<Shared>, device: &str, req: &Request) -> Response {
    let Ok(a) = serde_json::from_slice::<super::approvals::SignedAnswer>(&req.body) else { return error(400, "send a signed answer {rid, appId, version, sha256, decision, at, nonce, signature}") };
    match shared.remote_answer(device, &a) {
        Ok(ans) => json(200, serde_json::json!({"state": "accepted", "approve": ans.approve})),
        Err(r) => error(r.status(), r.message()),
    }
}

/// A sliding one-minute window of request times.
pub(super) fn window_allows(w: &mut VecDeque<u64>, now: u64, per_minute: u32) -> bool {
    while w.front().is_some_and(|t| *t + MINUTE_MS <= now) {
        w.pop_front();
    }
    if w.len() >= per_minute as usize {
        return false;
    }
    w.push_back(now);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binding_is_loopback_unless_lan_is_opted_in() {
        assert!(bind_addr(false, 18994).ip().is_loopback());
        assert_eq!(bind_addr(false, 0).port(), 0);
        assert!(bind_addr(true, 18994).ip().is_unspecified());
    }

    #[test]
    fn rate_window() {
        let mut w = VecDeque::new();
        assert!(window_allows(&mut w, 0, 2) && window_allows(&mut w, 1, 2));
        assert!(!window_allows(&mut w, 2, 2));
        assert!(window_allows(&mut w, 60_001, 2));
    }

    #[test]
    fn request_parsing() {
        let raw = b"POST /v1/pair?x=1 HTTP/1.1\r\nHost: a\r\nContent-Length: 2\r\n\r\n{}GET /v1/hello HTTP/1.1\r\nConnection: close\r\n\r\n";
        let mut r = &raw[..];
        let mut pending = Vec::new();
        let a = read_request(&mut r, &mut pending, 1024, 1 << 20).unwrap().unwrap();
        assert_eq!((a.method.as_str(), a.path.as_str(), a.body.as_slice(), a.keep_alive), ("POST", "/v1/pair", &b"{}"[..], true));
        let b = read_request(&mut r, &mut pending, 1024, 1 << 20).unwrap().unwrap();
        assert_eq!((b.path.as_str(), b.keep_alive), ("/v1/hello", false));
        assert!(read_request(&mut r, &mut pending, 1024, 1 << 20).unwrap().is_none());
        let big = format!("GET / HTTP/1.1\r\nContent-Length: {}\r\n\r\n", MAX_PAIR_BODY + 1);
        assert!(read_request(&mut big.as_bytes(), &mut Vec::new(), 1024, 1 << 20).is_err());
        // COLL-SYNC-4: a collections route takes a larger body (up to pcRepo.maxBodyBytes), and keeps its query.
        let body = "x".repeat(MAX_PAIR_BODY + 1);
        let push = format!("POST /v1/collections/things/push?a=1 HTTP/1.1\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        let p = read_request(&mut push.as_bytes(), &mut Vec::new(), 1024, 1 << 20).unwrap().unwrap();
        assert_eq!((p.path.as_str(), p.query.as_str(), p.body.len()), ("/v1/collections/things/push", "a=1", MAX_PAIR_BODY + 1));
        assert!(read_request(&mut push.as_bytes(), &mut Vec::new(), 1024, MAX_PAIR_BODY).is_err());
    }
}

/// SYNC-LIVE-1: one line of `logs/sync.log` per data call a phone makes (pull, push, resolve) and per refused call.
fn log_collection_call(paths: &crate::paths::Paths, device: &str, req: &Request, status: u16) {
    use crate::collsync::synclog as log;
    let rest = req.path.strip_prefix(super::collections::PREFIX).unwrap_or("");
    let parts: Vec<&str> = rest.split('/').collect();
    let (slug, op) = match parts.as_slice() {
        ["", slug, op] => (*slug, *op),
        ["", "request"] => ("", "request"),
        _ => return,
    };
    let kind = match (req.method.as_str(), op, status) {
        (_, _, s) if s >= 400 => log::ERROR,
        ("GET", "changes" | "heads", _) => log::PULL,
        ("POST", "push" | "keep", _) => log::PUSH,
        ("POST", "resolve", _) => log::CONFLICT,
        _ => return,
    };
    let keep = crate::collsync::Settings::load(paths).log_lines;
    log::append(paths, keep, device, slug, kind, &format!("{} {op} -> {status}", req.method));
}
