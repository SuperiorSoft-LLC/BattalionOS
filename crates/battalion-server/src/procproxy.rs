// SPDX-License-Identifier: MPL-2.0
//! SRV-WORKER-1: an app page in a browser reaches its own process part through the gateway.
//!
//! An app's process part listens on loopback (`os_app_status().url`, `http://127.0.0.1:<port>`). On a server that address is
//! inside the server, and a browser cannot reach it. So the gateway answers `os_app_status` with a proxied url on the app's OWN
//! page origin instead, and forwards what arrives there (HTTP and WebSocket) to that loopback address:
//!
//! - **`subdomain`** pages: `http(s)://<app>--<uid>.<host>/_bos/proc/<token>`;
//! - **`sandbox`** pages: `http(s)://<host>/apps/<uid>/<app>/_bos/proc/<token>`.
//!
//! The token is the credential: random, made for one (browser session, person, app) by an `os_app_status` call that session made
//! (signed in, CSRF-checked, as every `/v1` call), and refused when that session has ended or is locked, when it is used on any
//! other app's or person's host or path, or when the person can no longer see the app. Nothing listens on a new port; the
//! upstream is only ever the loopback url the OS itself handed out. The page needs no change: it uses the url it is given.
//!
//! What is forwarded: the request line with the prefix taken off, the headers but `Host` (the upstream's), `Origin` (the page
//! origin the OS named for the app, `BATTALION_UI_ORIGIN`, so an app that lets only its page in still does), `Connection` (`close`
//! for HTTP, so every request comes through here and is checked; kept for a WebSocket upgrade) and, in `sandbox` mode, `Cookie`
//! (a WebSocket from the opaque page carries the shell's cookies; they are never the app's). A `Location` naming the upstream is
//! turned into the proxied url. In `sandbox` mode the answer carries `Access-Control-Allow-Origin: *` (the page's origin is
//! `null`; no cookie is involved, the token in the path is what lets it in) and a CORS preflight is answered here.
//!
//! The desktop's own window is unchanged: it answers `os_app_status` itself and its pages reach loopback directly. The desktop's
//! "Browser access" gateway is this gateway, so a browser served by the desktop works the same as one served by bos-server.

use crate::apps::{self, Mode, Site, SANDBOX_PREFIX, SEP};
use crate::gateway::{host_allowed, Shared};
use crate::http::{Reply, Request};
use crate::settings::WebSettings;
use battalion_host::shell::ShellCtx;
use base64::Engine;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Mutex;
use std::time::Duration;

/// The path segment the proxied urls start with (on an app host) or carry after `/apps/<uid>/<app>` (a sandbox page).
pub const SEGMENT: &str = "/_bos/proc/";

/// One token: who made it (their session's hash; `None` with login off), for which person and app, and where it leads.
#[derive(Clone, Debug)]
struct Entry {
    session: Option<String>,
    uid: String,
    app: String,
    /// `127.0.0.1:<port>` (or another loopback authority): the process part's address, from the OS's own status.
    upstream: String,
    /// The process part's url as the OS handed it out (a `Location` naming it is rewritten).
    upstream_url: String,
    /// The page origin the OS named for the app (`BATTALION_UI_ORIGIN`): what `Origin` becomes upstream.
    ui_origin: Option<String>,
}

/// The tokens in use. One per (session, person, app): a second `os_app_status` gets the same token, with the address updated
/// (the process may have restarted on another port). Entries of sessions that ended are dropped when the next token is made.
#[derive(Default)]
pub(crate) struct Tokens {
    map: Mutex<HashMap<String, Entry>>,
}

impl Tokens {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Entry>> {
        self.map.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn get(&self, token: &str) -> Option<Entry> {
        self.lock().get(token).cloned()
    }

    fn remove(&self, token: &str) {
        self.lock().remove(token);
    }

    /// An app was removed: every token that leads to it goes, for every session and person.
    pub(crate) fn drop_app(&self, app: &str) {
        self.lock().retain(|_, x| x.app != app);
    }

    /// The token of `e`'s (session, person, app), made when there is none; `live` says which sessions are still open.
    fn mint(&self, e: Entry, bytes: usize, live: impl Fn(&str) -> bool) -> Option<String> {
        let mut m = self.lock();
        m.retain(|_, x| x.session.as_deref().is_none_or(&live));
        if let Some((t, x)) = m.iter_mut().find(|(_, x)| x.session == e.session && x.uid == e.uid && x.app == e.app) {
            *x = e;
            return Some(t.clone());
        }
        let mut raw = vec![0u8; bytes.max(16)]; // not-a-limit: the floor of a token's randomness (128 bits)
        getrandom::getrandom(&mut raw).ok()?;
        let t = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&raw);
        m.insert(t.clone(), e);
        Some(t)
    }
}

/// The authority of a loopback `http://` url (`127.0.0.1:41234`), or None for anything else (the proxy never leaves the machine).
fn loopback_authority(url: &str) -> Option<String> {
    let rest = url.strip_prefix("http://")?;
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    let (name, port) = apps::split_host(auth);
    let loopback = matches!(name.as_str(), "127.0.0.1" | "localhost" | "[::1]");
    (loopback && port.len() > 1).then(|| auth.to_string())
}

/// SRV-WORKER-1: the gateway's `os_app_status`: the shell's answer, with a loopback `url` replaced by the proxied url on the app's
/// own page origin (module doc). Left as it is when there is no url, or when this shell has no page origin for the app (an IP
/// address in `subdomain` mode).
pub(crate) fn status(shared: &Shared, ctx: &ShellCtx, site: &Site, session: Option<&str>, mut v: Value) -> Value {
    let (Some(url), Some(id)) = (v.get("url").and_then(Value::as_str), v.get("id").and_then(Value::as_str)) else { return v };
    let Some(upstream) = loopback_authority(url) else { return v };
    let uid = ctx.principal.uid.as_str().to_string();
    let Ok((base, _)) = apps::app_base_url(shared, site, &uid, id) else { return v };
    let e = Entry { session: session.map(String::from), uid, app: id.to_string(), upstream, upstream_url: url.trim_end_matches('/').to_string(), ui_origin: shared.shell.core.sup.page_origin(id) };
    let now = shared.sessions.now();
    let Some(token) = shared.proc_tokens.mint(e, shared.settings.token_bytes, |h| shared.sessions.peek_hash(h, now).is_some()) else { return v };
    v["url"] = Value::String(format!("{base}{SEGMENT}{token}"));
    v
}

/// What the proxy did with a request.
pub(crate) enum Outcome {
    /// Answer this (a refusal, or a CORS preflight).
    Reply(Reply),
    /// The exchange was forwarded and is over (the stream is done).
    Relayed,
}

/// (token, rest of the path, the `(uid, app)` a sandbox path names).
type Parsed<'a> = (&'a str, &'a str, Option<(&'a str, &'a str)>);

/// The token and the rest of the path of a proxied request, and the (person, app) its host or path names: `(token, rest, scope)`,
/// where scope is `Some((uid, app))` for a sandbox path and None for an app host (whose label is checked against the token's).
fn parse(path: &str) -> Option<Parsed<'_>> {
    let (scope, after) = if let Some(rest) = path.strip_prefix(SANDBOX_PREFIX) {
        let mut parts = rest.splitn(3, '/');
        let (uid, app, tail) = (parts.next()?, parts.next()?, parts.next()?);
        (Some((uid, app)), tail.strip_prefix(&SEGMENT[1..])?)
    } else {
        (None, path.strip_prefix(SEGMENT)?)
    };
    let (token, rest) = match after.find('/') {
        Some(i) => (&after[..i], &after[i..]),
        None => (after, "/"),
    };
    (!token.is_empty()).then_some((token, rest, scope))
}

/// A request for a process part (`/_bos/proc/<token>/...` on an app host, `/apps/<uid>/<app>/_bos/proc/<token>/...` in sandbox
/// mode), or None when the path is not one. Checked before the app host and sandbox routes.
pub(crate) fn route(stream: &mut TcpStream, req: &Request, shared: &Shared) -> Option<Outcome> {
    let (token, rest, scope) = parse(&req.path)?;
    let s = &shared.settings;
    let host = req.header("host").unwrap_or("");
    let (name, port) = apps::split_host(host);
    let refused = || Some(Outcome::Reply(Reply::error("not_found", "no process part here")));
    // Where the request arrived: an app host `<app>--<uid>.<base>` (subdomain mode) or the shell's host (sandbox mode).
    let sandbox = match scope {
        Some(_) => {
            if !host_allowed(host, s) {
                return Some(Outcome::Reply(Reply::error("host", format!("this server does not answer to '{host}'"))));
            }
            if apps::mode(s, &name).ok() != Some(Mode::Sandbox) {
                return refused();
            }
            true
        }
        None => {
            let Some((_, base)) = name.split_once('.') else { return refused() };
            if !host_allowed(&format!("{base}{port}"), s) {
                return Some(Outcome::Reply(Reply::error("host", format!("this server does not answer to '{host}'"))));
            }
            if apps::mode(s, base).ok() != Some(Mode::Subdomain) {
                return refused();
            }
            false
        }
    };
    // The page's own origin only: its app host, or (sandbox) `null` / the shell's host.
    if let Some(o) = req.header("origin") {
        let same = (sandbox && o == "null") || o.strip_prefix("http://").or_else(|| o.strip_prefix("https://")).is_some_and(|o| o.eq_ignore_ascii_case(host));
        if !same {
            return Some(Outcome::Reply(Reply::error("origin", "a page of another origin may not call this host")));
        }
    }
    let Some(e) = shared.proc_tokens.get(token) else { return refused() };
    // The token is good on its own app's and person's host or path only.
    let here = match scope {
        Some((uid, app)) => uid == e.uid && app == e.app,
        None => name.split_once('.').is_some_and(|(label, _)| label.eq_ignore_ascii_case(&format!("{}{SEP}{}", e.app, e.uid))),
    };
    if !here {
        return refused();
    }
    // Its session is still open and unlocked, and still that person's (login off: no session, the server is loopback only).
    match &e.session {
        Some(h) => match shared.sessions.peek_hash(h, shared.sessions.now()) {
            Some(row) if row.uid == e.uid && !row.locked => {}
            Some(row) if row.locked => return Some(Outcome::Reply(Reply::error("locked", "the session is locked"))),
            _ => {
                shared.proc_tokens.remove(token);
                return Some(Outcome::Reply(Reply::error("sign_in", "the session ended; sign in again")));
            }
        },
        None if shared.gate() => return refused(),
        None => {}
    }
    if !apps::person_and_app(shared, &e.uid, &e.app) {
        return refused();
    }
    if sandbox && req.method == "OPTIONS" {
        return Some(Outcome::Reply(preflight(req)));
    }
    let mut proxied = String::new();
    if let Some(o) = req.header("origin").filter(|o| *o != "null") {
        proxied.push_str(o);
    } else {
        proxied.push_str(&format!("http://{host}"));
    }
    proxied.push_str(req.path.strip_suffix(rest).unwrap_or(&req.path));
    match relay(stream, req, &e, rest, sandbox, &proxied, s) {
        Ok(()) => Some(Outcome::Relayed),
        Err(RelayError::Connect) => Some(Outcome::Reply(Reply::error("not_available", format!("the process part of '{}' does not answer; is it running?", e.app)))),
        Err(RelayError::Io) => Some(Outcome::Relayed),
    }
}

/// A CORS preflight of a sandbox page (its origin is `null`): the method and headers it asks for.
fn preflight(req: &Request) -> Reply {
    let mut r = Reply { status: crate::http::NO_CONTENT, content_type: "text/plain; charset=utf-8", body: crate::http::Body::Bytes(Vec::new()), headers: Vec::new() };
    r = r.with_header("Access-Control-Allow-Origin", "*".into());
    if let Some(m) = req.header("access-control-request-method") {
        r = r.with_header("Access-Control-Allow-Methods", m.to_string());
    }
    if let Some(h) = req.header("access-control-request-headers") {
        r = r.with_header("Access-Control-Allow-Headers", h.to_string());
    }
    r.with_header("Access-Control-Max-Age", "600".into())
}

enum RelayError {
    /// The process part could not be reached (nothing was sent to the browser yet).
    Connect,
    /// The exchange broke after it started.
    Io,
}

fn is_upgrade(req: &Request) -> bool {
    req.header("upgrade").is_some() && req.header("connection").is_some_and(|c| c.to_ascii_lowercase().contains("upgrade"))
}

/// The request head sent upstream (module doc: what is kept, replaced and dropped).
fn upstream_head(req: &Request, e: &Entry, rest: &str, sandbox: bool) -> String {
    let upgrade = is_upgrade(req);
    let target = if req.query.is_empty() { rest.to_string() } else { format!("{rest}?{}", req.query) };
    let mut head = format!("{} {target} HTTP/1.1\r\nHost: {}\r\n", req.method, e.upstream);
    for (n, v) in &req.headers {
        let drop = matches!(n.as_str(), "host" | "origin" | "connection" | "keep-alive" | "proxy-connection") || (sandbox && n == "cookie") || (!upgrade && n == "upgrade");
        if !drop && !v.contains(['\r', '\n']) {
            head.push_str(&format!("{n}: {v}\r\n"));
        }
    }
    if req.header("origin").is_some() {
        if let Some(o) = &e.ui_origin {
            head.push_str(&format!("origin: {o}\r\n"));
        }
    }
    head.push_str(if upgrade { "connection: Upgrade\r\n\r\n" } else { "connection: close\r\n\r\n" });
    head
}

/// The answer's head as the browser gets it: a `Location` naming the upstream points at the proxied url, and in sandbox mode the
/// CORS headers are the proxy's.
fn browser_head(head: &str, e: &Entry, proxied: &str, sandbox: bool) -> String {
    let mut lines = head.split("\r\n").filter(|l| !l.is_empty());
    let mut out = String::from(lines.next().unwrap_or("HTTP/1.1 502 Bad Gateway"));
    out.push_str("\r\n");
    for l in lines {
        let lower = l.to_ascii_lowercase();
        if sandbox && lower.starts_with("access-control-allow-") {
            continue;
        }
        if lower.starts_with("location:") {
            let v = l["location:".len()..].trim();
            if let Some(tail) = v.strip_prefix(&e.upstream_url) {
                out.push_str(&format!("Location: {proxied}{tail}\r\n"));
                continue;
            }
        }
        out.push_str(l);
        out.push_str("\r\n");
    }
    if sandbox {
        out.push_str("Access-Control-Allow-Origin: *\r\n");
    }
    out.push_str("\r\n");
    out
}

fn connect(authority: &str, timeout: Duration) -> io::Result<TcpStream> {
    let addrs: Vec<SocketAddr> = authority.to_socket_addrs()?.filter(|a| a.ip().is_loopback()).collect();
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no loopback address");
    for a in addrs {
        match TcpStream::connect_timeout(&a, timeout) {
            Ok(s) => return Ok(s),
            Err(err) => last = err,
        }
    }
    Err(last)
}

/// Read the answer's head (up to the blank line) from `up`: the head and the bytes read past it.
fn read_head(up: &mut TcpStream, max: usize) -> io::Result<(String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096]; // not-a-limit: a read buffer
    loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buf.split_off(i + 4);
            return Ok((String::from_utf8_lossy(&buf).to_string(), rest));
        }
        if buf.len() > max {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "the process part's answer head is too long"));
        }
        let n = up.read(&mut chunk)?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the process part closed before answering"));
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn relay(client: &mut TcpStream, req: &Request, e: &Entry, rest: &str, sandbox: bool, proxied: &str, s: &WebSettings) -> Result<(), RelayError> {
    let mut up = connect(&e.upstream, Duration::from_millis(s.read_timeout_ms)).map_err(|_| RelayError::Connect)?;
    let _ = up.set_nodelay(true);
    let upgrade = is_upgrade(req);
    let io = |_| RelayError::Io;
    up.write_all(upstream_head(req, e, rest, sandbox).as_bytes()).map_err(io)?;
    up.write_all(&req.rest).map_err(io)?;
    // The browser's side: what is still to come of the body, or the socket's frames, goes up as it arrives.
    let mut from_client = client.try_clone().map_err(io)?;
    let mut to_up = up.try_clone().map_err(io)?;
    if upgrade {
        // A socket stays open as long as both ends keep it; its peers keep it alive with their own pings.
        let _ = from_client.set_read_timeout(None);
        let _ = up.set_read_timeout(None);
    } else {
        let _ = up.set_read_timeout(Some(Duration::from_millis(s.read_timeout_ms)));
    }
    let pump = std::thread::Builder::new()
        .name("bos-proc-up".into())
        .spawn(move || {
            let _ = io::copy(&mut from_client, &mut to_up);
            let _ = to_up.shutdown(Shutdown::Write);
        })
        .map_err(io)?;
    let out = (|| -> io::Result<()> {
        let (head, more) = read_head(&mut up, s.max_header_bytes)?;
        client.write_all(browser_head(&head, e, proxied, sandbox).as_bytes())?;
        client.write_all(&more)?;
        io::copy(&mut up, client)?;
        client.flush()
    })();
    let _ = client.shutdown(Shutdown::Both);
    let _ = up.shutdown(Shutdown::Both);
    let _ = pump.join();
    out.map_err(|_| RelayError::Io)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxied_paths_name_a_token_and_the_rest() {
        assert_eq!(parse("/_bos/proc/abc/ws"), Some(("abc", "/ws", None)));
        assert_eq!(parse("/_bos/proc/abc"), Some(("abc", "/", None)));
        assert_eq!(parse("/_bos/proc/abc/"), Some(("abc", "/", None)));
        assert_eq!(parse("/apps/sam/cal/_bos/proc/t1/api/x"), Some(("t1", "/api/x", Some(("sam", "cal")))));
        assert_eq!(parse("/_bos/proc/"), None);
        assert_eq!(parse("/apps/sam/cal/ui/index.html"), None);
        assert_eq!(parse("/index.html"), None);
    }

    #[test]
    fn only_a_loopback_http_url_is_proxied() {
        assert_eq!(loopback_authority("http://127.0.0.1:4100").as_deref(), Some("127.0.0.1:4100"));
        assert_eq!(loopback_authority("http://localhost:9/x").as_deref(), Some("localhost:9"));
        assert_eq!(loopback_authority("http://10.0.0.2:4100"), None);
        assert_eq!(loopback_authority("https://127.0.0.1:4100"), None);
        assert_eq!(loopback_authority("http://127.0.0.1"), None);
    }

    fn entry(session: Option<&str>, app: &str) -> Entry {
        Entry { session: session.map(String::from), uid: "sam".into(), app: app.into(), upstream: "127.0.0.1:1".into(), upstream_url: "http://127.0.0.1:1".into(), ui_origin: Some("http://127.0.0.1:2".into()) }
    }

    #[test]
    fn one_token_per_session_person_and_app_and_ended_sessions_drop() {
        let t = Tokens::default();
        let a = t.mint(entry(Some("s1"), "cal"), 32, |_| true).unwrap();
        assert_eq!(t.mint(entry(Some("s1"), "cal"), 32, |_| true).unwrap(), a);
        let b = t.mint(entry(Some("s2"), "cal"), 32, |_| true).unwrap();
        let c = t.mint(entry(Some("s1"), "other"), 32, |_| true).unwrap();
        assert!(a != b && a != c && b != c);
        // s1 ended: its tokens go when the next one is made.
        t.mint(entry(Some("s2"), "x"), 32, |h| h != "s1").unwrap();
        assert!(t.get(&a).is_none() && t.get(&c).is_none() && t.get(&b).is_some());
    }

    #[test]
    fn the_upstream_head_names_the_upstream_and_the_apps_page_origin() {
        let req = Request {
            method: "GET".into(),
            path: "/_bos/proc/t/ws".into(),
            query: "a=1".into(),
            headers: vec![("host".into(), "cal--sam.localhost:9".into()), ("origin".into(), "http://cal--sam.localhost:9".into()), ("cookie".into(), "bos_session=x".into()), ("upgrade".into(), "websocket".into()), ("connection".into(), "Upgrade".into())],
            rest: Vec::new(),
        };
        let e = entry(None, "cal");
        let h = upstream_head(&req, &e, "/ws", true);
        assert!(h.starts_with("GET /ws?a=1 HTTP/1.1\r\nHost: 127.0.0.1:1\r\n"), "{h}");
        assert!(h.contains("origin: http://127.0.0.1:2\r\n") && h.contains("upgrade: websocket") && h.ends_with("connection: Upgrade\r\n\r\n"), "{h}");
        assert!(!h.contains("cookie") && !h.contains("cal--sam"), "{h}");
        let plain = Request { headers: vec![("host".into(), "h".into()), ("cookie".into(), "c=1".into())], ..req };
        let h = upstream_head(&plain, &e, "/x", false);
        assert!(h.contains("cookie: c=1") && h.ends_with("connection: close\r\n\r\n") && !h.contains("origin:"), "{h}");
    }

    /// After the upgrade, bytes flow both ways until a side closes (an echo upstream stands for the app's socket).
    #[test]
    fn a_socket_is_relayed_both_ways() {
        use std::net::TcpListener;
        let up = TcpListener::bind("127.0.0.1:0").unwrap();
        let up_addr = up.local_addr().unwrap();
        let upstream = std::thread::spawn(move || {
            let (mut s, _) = up.accept().unwrap();
            let (head, more) = read_head(&mut s, 64 * 1024).unwrap();
            assert!(head.starts_with("GET /ws HTTP/1.1") && head.contains("origin: http://127.0.0.1:2"), "{head}");
            s.write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n").unwrap();
            let mut got = more;
            let mut buf = [0u8; 64];
            while got.len() < 4 {
                let n = s.read(&mut buf).unwrap();
                got.extend_from_slice(&buf[..n]);
            }
            s.write_all(&[b"echo:".as_slice(), &got].concat()).unwrap();
        });
        let front = TcpListener::bind("127.0.0.1:0").unwrap();
        let front_addr = front.local_addr().unwrap();
        let mut e = entry(None, "cal");
        e.upstream = up_addr.to_string();
        let proxy = std::thread::spawn(move || {
            let (mut c, _) = front.accept().unwrap();
            let req = Request { method: "GET".into(), path: "/_bos/proc/t/ws".into(), query: String::new(), headers: vec![("origin".into(), "http://cal--sam.localhost".into()), ("upgrade".into(), "websocket".into()), ("connection".into(), "Upgrade".into())], rest: Vec::new() };
            assert!(relay(&mut c, &req, &e, "/ws", false, "http://cal--sam.localhost/_bos/proc/t", &WebSettings::default()).is_ok());
        });
        let mut b = TcpStream::connect(front_addr).unwrap();
        b.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let (head, mut got) = read_head(&mut b, 64 * 1024).unwrap();
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");
        b.write_all(b"ping").unwrap();
        let mut buf = [0u8; 64];
        while got.len() < 9 {
            let n = b.read(&mut buf).unwrap();
            assert!(n > 0, "closed early");
            got.extend_from_slice(&buf[..n]);
        }
        assert_eq!(&got, b"echo:ping");
        upstream.join().unwrap();
        drop(b);
        proxy.join().unwrap();
    }

    #[test]
    fn the_browser_head_rewrites_location_and_owns_cors_in_sandbox_mode() {
        let e = entry(None, "cal");
        let head = "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/board\r\nAccess-Control-Allow-Origin: http://127.0.0.1:2\r\n\r\n";
        let b = browser_head(head, &e, "http://h/apps/sam/cal/_bos/proc/t", true);
        assert!(b.contains("Location: http://h/apps/sam/cal/_bos/proc/t/board\r\n") && b.contains("Access-Control-Allow-Origin: *\r\n") && !b.contains("127.0.0.1:2"), "{b}");
        let b = browser_head(head, &e, "http://cal--sam.localhost/_bos/proc/t", false);
        assert!(b.contains("Access-Control-Allow-Origin: http://127.0.0.1:2") && !b.contains(": *"), "{b}");
    }
}
