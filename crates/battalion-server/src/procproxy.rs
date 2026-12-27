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
//! PROC-CALL-1, how long. The page's request must arrive as any other does (`web.readTimeoutMs` per read, body included). Once it
//! has, the process part may take `web.procCallMs` to answer, and as long again between two parts of a streamed answer: an app's
//! work (a backup, an image check) is not a stalled peer. What keeps that from holding connections for nothing: a browser that goes
//! away ends the call at once, and one person has at most `web.procMaxPerPerson` of them open (sockets included).
//!
//! **Until when.** A call or socket lives no longer than the session it was made for: a sign-out, a session that ended or a removed
//! person closes it on both sides ([`crate::gateway::Conns`]), whatever the app or the page does.
//!
//! **While the session is locked** (SESSION-END-2) an open call or socket stays open, so the app's work goes on, but nothing it
//! answers reaches the browser and no socket frame reaches the app, until the unlock. The body of a request made before the lock still
//! goes up. An app that writes more than the connection's buffers hold waits with it. Locking sends the page to the unlock screen, so
//! its browser drops its calls: one dropped while locked is let finish (its answer is read and goes nowhere), under the same limits.
//! A socket whose page went away ends, as always.
//!
//! The desktop's own window is unchanged: it answers `os_app_status` itself and its pages reach loopback directly. The desktop's
//! "Browser access" gateway is this gateway, so a browser served by the desktop works the same as one served by bos-server.

use crate::apps::{self, Mode, Site, SANDBOX_PREFIX, SEP};
use crate::gateway::{host_allowed, Gate, Shared};
use crate::http::{Reply, Request};
use crate::settings::WebSettings;
use battalion_host::shell::ShellCtx;
use battalion_host::sockwait::{self, timed_out};
use base64::Engine;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The path segment the proxied urls start with (on an app host) or carry after `/apps/<uid>/<app>` (a sandbox page).
pub const SEGMENT: &str = "/_bos/proc/";

/// One token: who made it (their session's hash; `None` with login off), for which person and app, and where it leads.
#[derive(Clone, Debug)]
pub(crate) struct Entry {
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

/// PROC-CALL-1: how many exchanges each person has open through the proxy now. SESSION-END-2: and through paired computers' links
/// ([`crate::tunnel`]), in one count. SEC-REVIEW-2: the gateway counts a person's files and calls, and an address' unfinished requests,
/// each with one of its own.
#[derive(Default)]
pub(crate) struct Open {
    by: Mutex<HashMap<String, usize>>,
}

/// One open exchange of a person; given back when dropped.
pub(crate) struct Held<'a>(&'a Open, String);

impl Open {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, usize>> {
        self.by.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// One more exchange for `uid`, or None when they have `max` open.
    pub(crate) fn take(&self, uid: &str, max: usize) -> Option<Held<'_>> {
        let mut m = self.lock();
        let n = m.entry(uid.to_string()).or_default();
        if *n >= max {
            return None;
        }
        *n += 1;
        Some(Held(self, uid.to_string()))
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let mut m = self.0.lock();
        if let Some(n) = m.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                m.remove(&self.1);
            }
        }
    }
}

/// How many exchanges one person may have open: `web.procMaxPerPerson`, and never more than half the server's connections.
pub(crate) fn per_person(s: &WebSettings) -> usize {
    s.proc_max_per_person.min(s.max_connections / 2).max(1)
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
    let Ok((base, mode)) = apps::app_base_url(shared, site, session, &uid, id) else { return v };
    // REMOTE-APPS-1: through the link the near computer asks who may: here the address says it, for a page that asks without its cookies.
    let near = site.app_key.as_deref().filter(|_| mode == Mode::Subdomain).map(|k| format!("-{}", battalion_host::peertunnel::app_token(k, &uid, id))).unwrap_or_default();
    let e = Entry { session: session.map(String::from), uid, app: id.to_string(), upstream, upstream_url: url.trim_end_matches('/').to_string(), ui_origin: shared.shell.core.sup.page_origin(id) };
    let now = shared.sessions.now();
    let Some(token) = shared.proc_tokens.mint(e, shared.settings.token_bytes, |h| shared.sessions.peek_hash(h, now).is_some()) else { return v };
    v["url"] = Value::String(format!("{base}{SEGMENT}{token}{near}"));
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

/// `<token>-<near half>`, as [`status`] joins them: an app may take only letters, digits, `-` and `_` for a token (Services does), so no
/// other character joins them. The near half ([`battalion_host::peertunnel::app_token`]) is always 64 hex digits, which tells them apart.
pub(crate) fn halves(segment: &str) -> Option<(&str, &str)> {
    let (token, near) = (segment.get(..segment.len().checked_sub(NEAR_LEN + 1)?)?, segment.get(segment.len() - NEAR_LEN..)?);
    let joined = segment.as_bytes()[token.len()] == b'-' && near.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    (joined && !token.is_empty()).then_some((token, near))
}
/// The length of a SHA-256 in hex.
const NEAR_LEN: usize = 64; // not-a-limit: how long that hash is

/// The token and the rest of the path of a proxied request, and the (person, app) its host or path names: `(token, rest, scope)`,
/// where scope is `Some((uid, app))` for a sandbox path and None for an app host (whose label is checked against the token's).
fn parse(path: &str) -> Option<Parsed<'_>> {
    let (scope, after) = if let Some(l) = apps::link_path(path) {
        (Some((l.uid, l.app)), l.file.strip_prefix(&SEGMENT[1..])?)
    } else if let Some(rest) = path.strip_prefix(SANDBOX_PREFIX) {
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
    // The near computer's half, which it checked.
    let token = halves(token).map_or(token, |(t, _)| t);
    (!token.is_empty()).then_some((token, rest, scope))
}

/// A request for a process part (`/_bos/proc/<token>/...` on an app host, `/apps/<uid>/<app>/_bos/proc/<token>/...` in sandbox
/// mode), or None when the path is not one. Checked before the app host and sandbox routes.
pub(crate) fn route(stream: &mut TcpStream, req: &Request, shared: &Shared) -> Option<Outcome> {
    let (token, rest, scope) = parse(&req.path)?;
    let s = &shared.settings;
    let host = req.header("host").unwrap_or("");
    let (name, port) = apps::split_host(host);
    // SESSION-END-2: an app's address through a paired computer's link. It is good on that link only, and for the session it names.
    let link = apps::link_path(&req.path);
    let refused = || Some(Outcome::Reply(refusal(link.is_some(), "not_found", "no process part here".into())));
    if link.is_some() && !crate::tunnel::tunneled(req, shared) {
        return refused();
    }
    let own = crate::apphost::named(req, shared);
    // Where the request arrived: an app host `<app>--<uid>.<base>` (subdomain mode) or the shell's host (sandbox mode).
    let sandbox = match scope {
        Some(_) => {
            let tunneled = crate::tunnel::tunneled(req, shared);
            if !tunneled && !host_allowed(host, s) {
                return Some(Outcome::Reply(Reply::error("host", format!("this server does not answer to '{host}'"))));
            }
            if apps::mode_at(s, &name, tunneled).ok() != Some(Mode::Sandbox) {
                return refused();
            }
            true
        }
        // REMOTE-APPS-1: an app's own address through the link; the near computer checked its half of the cookie.
        None if own.as_ref().is_some_and(|n| n.link) => false,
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
        None => own.as_ref().is_some_and(|n| n.label.eq_ignore_ascii_case(&format!("{}{SEP}{}", e.app, e.uid))),
    };
    if !here || link.as_ref().is_some_and(|l| !l.of_session(e.session.as_deref())) {
        return refused();
    }
    // From here on a sign-out closes this connection.
    let Ok(open) = shared.conns.relay(e.session.as_deref(), &e.uid, stream) else { return Some(Outcome::Relayed) };
    // Its session is still open and unlocked, and still that person's (login off: no session, the server is loopback only).
    match &e.session {
        Some(h) => match shared.sessions.peek_hash(h, shared.sessions.now()) {
            Some(row) if row.uid == e.uid && !row.locked && crate::signin::invited(shared, &row) => {}
            Some(row) if row.locked => return Some(Outcome::Reply(refusal(link.is_some(), "locked", "the session is locked".into()))),
            _ => {
                shared.proc_tokens.remove(token);
                return Some(Outcome::Reply(refusal(link.is_some(), "sign_in", "the session ended; sign in again".into())));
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
    let Some(body) = Pending::of(req) else {
        return Some(Outcome::Reply(Reply::error("bad_request", "the Content-Length is not a number")));
    };
    let Some(_held) = shared.proc_open.take(&e.uid, per_person(s)) else {
        return Some(Outcome::Reply(refusal(sandbox, "busy", "Your apps are doing too much at once. Wait a moment, or close an app, then try again.".into())));
    };
    let mut proxied = String::new();
    if link.is_some() || own.as_ref().is_some_and(|n| n.link) {
        // A path is enough for a `Location`: only the near computer knows the scheme its browser uses.
    } else if let Some(o) = req.header("origin").filter(|o| *o != "null") {
        proxied.push_str(o);
    } else {
        proxied.push_str(&format!("http://{host}"));
    }
    proxied.push_str(req.path.strip_suffix(rest).unwrap_or(&req.path));
    match relay(stream, req, body, &e, rest, sandbox, None, &proxied, s, &open.gate(s)) {
        Ok(()) => Some(Outcome::Relayed),
        Err(RelayError::Connect) => Some(Outcome::Reply(refusal(sandbox, "not_available", format!("the process part of '{}' does not answer; is it running?", e.app)))),
        Err(RelayError::Io) => Some(Outcome::Relayed),
    }
}

/// REMOTE-APPS-1: how an app's program is reached at the app's own address ([`crate::apphost`], [`crate::pass`]).
pub(crate) struct Own {
    /// The policy its pages carry, as the app's files do.
    pub csp: String,
    /// The browser keeps a cookie for a frame of another site here only with `Secure; SameSite=None; Partitioned`.
    pub secure: bool,
}

/// `uid`'s app `app`, when its process part runs.
pub(crate) fn running(shared: &Shared, session: Option<String>, uid: &str, app: &str) -> Option<Entry> {
    let sup = shared.shell.core.sups.for_user(&battalion_host::UserId::new(uid).ok()?);
    let url = sup.status(app).ok()?.url?;
    Some(Entry { session, uid: uid.into(), app: app.into(), upstream: loopback_authority(&url)?, upstream_url: url.trim_end_matches('/').to_string(), ui_origin: sup.page_origin(app) })
}

/// REMOTE-APPS-1: the desktop's page server: hand `req` on `stream` to the program of `app` at `url`. `origin`: the page's.
pub(crate) fn pass_here(stream: &mut TcpStream, req: &Request, app: &str, url: &str, origin: &str, csp: String, s: &WebSettings) -> Option<Reply> {
    let e = Entry { session: None, uid: String::new(), app: app.into(), upstream: loopback_authority(url)?, upstream_url: url.trim_end_matches('/').to_string(), ui_origin: Some(origin.into()) };
    let Some(body) = Pending::of(req) else { return Some(Reply::error("bad_request", "the Content-Length is not a number")) };
    let gate = Gate { poll: Duration::from_millis(s.poll_ms.max(1)), ..Gate::default() };
    match relay(stream, req, body, &e, &req.path, false, Some(&Own { csp, secure: true }), "", s, &gate) {
        Err(RelayError::Connect) => Some(Reply::error("not_available", format!("'{app}' does not answer; is it running?"))),
        _ => None,
    }
}

/// REMOTE-APPS-1: hand `req`, a request at the app's own address, to the app's program; `open`: its place among the session's connections.
pub(crate) fn pass(stream: &mut TcpStream, req: &Request, shared: &Shared, e: &Entry, own: Own, open: &crate::gateway::Registered) -> Outcome {
    let s = &shared.settings;
    let Some(body) = Pending::of(req) else {
        return Outcome::Reply(Reply::error("bad_request", "the Content-Length is not a number"));
    };
    let Some(_held) = shared.proc_open.take(&e.uid, per_person(s)) else {
        return Outcome::Reply(Reply::error("busy", "Your apps are doing too much at once. Wait a moment, or close an app, then try again."));
    };
    match relay(stream, req, body, e, &req.path, false, Some(&own), "", s, &open.gate(s)) {
        Err(RelayError::Connect) => Outcome::Reply(Reply::error("not_available", format!("the process part of '{}' does not answer; is it running?", e.app))),
        _ => Outcome::Relayed,
    }
}

/// A refusal the page may read: in sandbox mode its origin is `null`, so it needs the CORS header the forwarded answers carry.
fn refusal(sandbox: bool, code: &str, message: String) -> Reply {
    let r = Reply::error(code, message);
    if sandbox { r.with_header("Access-Control-Allow-Origin", "*".into()) } else { r }
}

/// What is still to come of a request's body after the bytes in hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    /// A `Content-Length` body: this many bytes in all.
    Length(u64),
    /// A chunked body: over when its last chunk's blank line has come.
    Chunked,
}

impl Pending {
    /// None: the `Content-Length` is not a number.
    fn of(req: &Request) -> Option<Pending> {
        if req.header("transfer-encoding").is_some() {
            return Some(Pending::Chunked);
        }
        req.header("content-length").map_or(Some(0), |v| v.parse().ok()).map(Pending::Length)
    }
}

/// Set when either side of a call is done with it, or (`closed`) its session ended. Each side looks every `poll`: a read that waits
/// on a socket another thread shuts down is woken on Linux, not on Windows.
#[derive(Clone)]
struct Over {
    flag: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    poll: Duration,
}

impl Over {
    fn is(&self) -> bool {
        self.flag.load(Ordering::SeqCst) || self.closed()
    }
    fn closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
    fn set(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }
}

/// The process part's side of a call: each read waits at most `limit` (`TimedOut` past it; `None`, a socket: as long as it takes),
/// and ends when the browser is gone or the session ended.
struct Answer<'a> {
    up: &'a TcpStream,
    over: &'a Over,
    limit: Option<Duration>,
}

impl Read for Answer<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let since = Instant::now();
        loop {
            // Looked at before every read: an app that never stops sending is cut too.
            if self.over.closed() {
                return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "the session ended"));
            }
            match sockwait::read(self.up, buf) {
                Err(e) if timed_out(&e) => {
                    if self.over.is() {
                        return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "the browser went away"));
                    }
                    if self.limit.is_some_and(|l| since.elapsed() >= l) {
                        return Err(e);
                    }
                }
                r => return r,
            }
        }
    }
}

/// The browser's side of an answer: written while the session is not locked ([`Gate`]). Once the browser `left` during a lock, the
/// app's answer to a call goes nowhere, and is read to its end so the app can finish; a socket (`socket`) just ends.
struct Browser<'a> {
    to: &'a mut TcpStream,
    gate: &'a Gate,
    left: &'a AtomicBool,
    socket: bool,
}

impl Write for Browser<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        while !self.gate.open()? {
            if self.left.load(Ordering::SeqCst) {
                return if self.socket { Err(io::ErrorKind::BrokenPipe.into()) } else { Ok(b.len()) };
            }
            std::thread::sleep(self.gate.poll);
        }
        if !self.socket && self.left.load(Ordering::SeqCst) {
            return Ok(b.len());
        }
        self.to.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.to.flush()
    }
}

/// Send the request's body up as it arrives, then wait for the browser to go away. `Ok` = it went, and whether the whole body had come;
/// `Err` = the body stopped coming, or the exchange is over. A chunked body is taken as over when what came so far ends in a blank line: were that only
/// its data, the process part still waits for the rest, which is still forwarded when it comes.
fn pump_body(from: &mut TcpStream, up: &TcpStream, body: Pending, first: &[u8], idle: Duration, over: &Over) -> io::Result<bool> {
    const END: &[u8] = b"\r\n\r\n";
    let mut chunk = [0u8; 16 * 1024]; // not-a-limit: a read buffer
    let mut tail: Vec<u8> = Vec::new();
    let mut left = match body {
        Pending::Length(n) => n,
        Pending::Chunked => u64::MAX,
    };
    let mut send = |mut up: &TcpStream, b: &[u8], left: &mut u64| -> io::Result<bool> {
        let b = &b[..b.len().min(usize::try_from(*left).unwrap_or(usize::MAX))];
        up.write_all(b)?;
        if body == Pending::Chunked {
            tail.extend_from_slice(b);
            tail.drain(..tail.len().saturating_sub(END.len()));
            return Ok(tail == END);
        }
        *left -= b.len() as u64;
        Ok(*left == 0)
    };
    let mut done = send(up, first, &mut left)?;
    loop {
        // The body: as any request's, each read within the idle time. After it: until the browser closes or the answer is sent.
        from.set_read_timeout(Some(if done { over.poll } else { idle }))?;
        let n = match sockwait::read(from, &mut chunk) {
            Err(e) if done && timed_out(&e) && !over.is() => continue,
            // A page that is closed may reset its connection.
            Err(e) if done && !timed_out(&e) => return Ok(true),
            r => r?,
        };
        if n == 0 {
            return Ok(done);
        }
        done = send(up, &chunk[..n], &mut left)?;
    }
}

/// A socket's frames, from the browser up, until the browser closes or the exchange is over. None go up while `gate` holds.
fn pump_socket(from: &mut TcpStream, mut up: &TcpStream, first: &[u8], over: &Over, gate: &Gate) -> io::Result<()> {
    up.write_all(first)?;
    from.set_read_timeout(Some(over.poll))?;
    let mut chunk = [0u8; 16 * 1024]; // not-a-limit: a read buffer
    while !over.is() {
        match sockwait::read(from, &mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                while gate.held.load(Ordering::SeqCst) && !over.is() {
                    std::thread::sleep(over.poll);
                }
                if over.is() {
                    break;
                }
                up.write_all(&chunk[..n])?
            }
            Err(e) if timed_out(&e) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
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

/// What the OS and a proxy in front say among themselves: not the app's business.
const OURS: &[&str] = &["forwarded", "x-forwarded-for", "x-forwarded-host", "x-forwarded-proto", "x-real-ip", battalion_host::peertunnel::GATEWAY_HEADER, battalion_host::peertunnel::APP_KEY_HEADER, battalion_host::peertunnel::APP_HOSTS_HEADER];

fn is_upgrade(req: &Request) -> bool {
    req.header("upgrade").is_some() && req.header("connection").is_some_and(|c| c.to_ascii_lowercase().contains("upgrade"))
}

/// The request head sent upstream (module doc: what is kept, replaced and dropped).
fn upstream_head(req: &Request, e: &Entry, rest: &str, sandbox: bool, own: bool) -> String {
    let upgrade = is_upgrade(req);
    let target = if req.query.is_empty() { rest.to_string() } else { format!("{rest}?{}", req.query) };
    // REMOTE-APPS-1: at its own address the app hears one address, the same from everywhere, as `Host` and as `Origin`: what it compares
    // agrees, and it cannot tell where its page is open.
    let ui = e.ui_origin.as_deref().filter(|_| own);
    let host = ui.and_then(|o| o.split_once("://")).map_or(e.upstream.as_str(), |(_, h)| h);
    let mut head = format!("{} {target} HTTP/1.1\r\nHost: {host}\r\n", req.method);
    for (n, v) in &req.headers {
        if own && n == "cookie" {
            let mut theirs: Vec<&str> = Vec::new();
            for kv in v.split(';').map(str::trim).filter(|kv| !kv.is_empty() && !kv.split_once('=').is_some_and(|(k, _)| crate::apphost::OS_COOKIES.contains(&k))) {
                // Kept twice ([`crate::apphost::KEPT`]), heard once.
                if !theirs.contains(&kv) {
                    theirs.push(kv);
                }
            }
            if !theirs.is_empty() && !v.contains(['\r', '\n']) {
                head.push_str(&format!("cookie: {}\r\n", theirs.join("; ")));
            }
            continue;
        }
        if own && n == "referer" {
            // `http://<page host>/x` -> the same page at the address the app knows.
            let path = v.split_once("://").map_or("", |(_, r)| r.find('/').map_or("/", |i| &r[i..]));
            if let Some(o) = ui.filter(|_| !path.is_empty() && !path.contains(['\r', '\n'])) {
                head.push_str(&format!("referer: {o}{path}\r\n"));
            }
            continue;
        }
        if own && OURS.contains(&n.as_str()) {
            continue;
        }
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
/// CORS headers are the proxy's. SESSION-END-2: there it also shares its host with the desktop itself, so it sets no cookie and clears
/// nothing there, and a page the process part serves stays in the sandbox also when its address is opened on its own.
fn browser_head(head: &str, e: &Entry, proxied: &str, sandbox: bool, own: Option<&Own>) -> String {
    let mut lines = head.split("\r\n").filter(|l| !l.is_empty());
    let mut out = String::from(lines.next().unwrap_or("HTTP/1.1 502 Bad Gateway"));
    out.push_str("\r\n");
    for l in lines {
        let lower = l.to_ascii_lowercase();
        if sandbox && ["access-control-allow-", "set-cookie", "clear-site-data:"].iter().any(|h| lower.starts_with(h)) {
            continue;
        }
        if let Some(own) = own {
            // Who frames the page is the OS's to say, and no answer clears more than its own address.
            if ["x-frame-options:", "clear-site-data:"].iter().any(|h| lower.starts_with(h)) {
                continue;
            }
            if lower.starts_with("set-cookie:") {
                for c in app_cookies(l["set-cookie:".len()..].trim(), own.secure) {
                    out.push_str(&format!("Set-Cookie: {c}\r\n"));
                }
                continue;
            }
            if lower.starts_with("content-security-policy:") {
                let v: Vec<&str> = l["content-security-policy:".len()..].split(';').map(str::trim).filter(|d| !d.is_empty() && !d.to_ascii_lowercase().starts_with("frame-ancestors")).collect();
                out.push_str(&format!("Content-Security-Policy: {}\r\n", v.join("; ")));
                continue;
            }
            if lower.starts_with("location:") {
                // Its own whole address, in either name it has: the same page here is a path.
                let v = l["location:".len()..].trim();
                let here = [e.ui_origin.as_deref(), Some(e.upstream_url.as_str())].into_iter().flatten().find_map(|o| v.strip_prefix(o)).filter(|t| t.is_empty() || t.starts_with(['/', '?', '#']));
                out.push_str(&match here {
                    Some(t) if t.starts_with('/') => format!("Location: {t}\r\n"),
                    Some(t) => format!("Location: /{t}\r\n"),
                    None => format!("Location: {v}\r\n"),
                });
                continue;
            }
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
    if let Some(own) = own {
        out.push_str(&format!("Content-Security-Policy: {}\r\n", own.csp));
    }
    if sandbox {
        out.push_str(&format!("Access-Control-Allow-Origin: *\r\nContent-Security-Policy: sandbox {}\r\n", apps::SANDBOX_FLAGS));
    }
    out.push_str("\r\n");
    out
}

/// A cookie the app sets, as a browser keeps it in the app's frame: for this address alone (no `Domain`: it would reach the desktop's own
/// host and other apps), and, where `secure`, as a frame of another site needs it ([`crate::apphost::KEPT`]). None: the name is one of
/// the OS's.
fn app_cookies(v: &str, secure: bool) -> Vec<String> {
    let mut parts = v.split(';').map(str::trim);
    let first = parts.next().unwrap_or("");
    if crate::apphost::OS_COOKIES.contains(&first.split('=').next().unwrap_or("").trim()) {
        return Vec::new();
    }
    let mut out = vec![first.to_string()];
    for p in parts.filter(|p| !p.is_empty()) {
        let name = p.split('=').next().unwrap_or("").trim().to_ascii_lowercase();
        if name == "domain" || (secure && matches!(name.as_str(), "samesite" | "secure" | "partitioned")) {
            continue;
        }
        out.push(p.to_string());
    }
    let c = out.join("; ");
    if secure { crate::apphost::KEPT.iter().map(|how| format!("{c}; {how}")).collect() } else { vec![c] }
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
fn read_head(up: &mut impl Read, max: usize) -> io::Result<(String, Vec<u8>)> {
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


#[allow(clippy::too_many_arguments)]
fn relay(client: &mut TcpStream, req: &Request, body: Pending, e: &Entry, rest: &str, sandbox: bool, own: Option<&Own>, proxied: &str, s: &WebSettings, gate: &Gate) -> Result<(), RelayError> {
    let up = Arc::new(connect(&e.upstream, Duration::from_millis(s.read_timeout_ms)).map_err(|_| RelayError::Connect)?);
    let _ = up.set_nodelay(true);
    let upgrade = is_upgrade(req);
    let limit = Duration::from_millis(s.proc_call_ms.max(1));
    let io = |_| RelayError::Io;
    (&*up).write_all(upstream_head(req, e, rest, sandbox, own.is_some()).as_bytes()).map_err(io)?;
    // The browser's side: the body, or the socket's frames, goes up as it arrives.
    let mut from_client = client.try_clone().map_err(io)?;
    // The same socket, not a clone: one made right after the connect may not shut it down (see `peertunnel::Pump::run`).
    let to_up = up.clone();
    let _ = up.set_read_timeout(Some(Duration::from_millis(s.poll_ms.max(1))));
    let _ = up.set_write_timeout(Some(limit));
    let over = Over { flag: Arc::default(), closed: gate.close.clone(), poll: Duration::from_millis(s.poll_ms.max(1)) };
    let left = Arc::new(AtomicBool::new(false));
    let (pump_over, pump_gate, pump_left) = (over.clone(), gate.clone(), left.clone());
    let (first, idle) = (req.rest.clone(), Duration::from_millis(s.read_timeout_ms.max(1)));
    let pump = std::thread::Builder::new()
        .name("bos-proc-up".into())
        .spawn(move || {
            if upgrade {
                let _ = pump_socket(&mut from_client, &to_up, &first, &pump_over, &pump_gate);
                pump_left.store(true, Ordering::SeqCst);
                let _ = to_up.shutdown(Shutdown::Write);
            } else {
                // The browser went away, or its body stopped coming: nobody waits for the answer, so the call ends now.
                // SESSION-END-2: but a lock sends the page to the unlock screen, and the app's work must not die of that.
                let asked = pump_body(&mut from_client, &to_up, body, &first, idle, &pump_over).is_ok_and(|whole| whole);
                if asked && !pump_over.is() && pump_gate.held.load(Ordering::SeqCst) {
                    pump_left.store(true, Ordering::SeqCst);
                    return;
                }
                pump_over.set();
                let _ = to_up.shutdown(Shutdown::Both);
            }
        })
        .map_err(io)?;
    let out = (|| -> io::Result<()> {
        // A socket lives as long as its page (and its session): no idle limit.
        let mut answer = Answer { up: &up, over: &over, limit: (!upgrade).then_some(limit) };
        let (head, more) = match read_head(&mut answer, s.max_header_bytes) {
            Ok(h) => h,
            Err(err) => {
                // Nothing was sent yet: say why, instead of a connection that just closes.
                let r = if timed_out(&err) {
                    refusal(sandbox, "app_timeout", format!("'{}' did not answer in time. Try again; if it happens again, close the app and open it again.", e.app))
                } else {
                    refusal(sandbox, "not_available", format!("'{}' ended the call without an answer", e.app))
                };
                let _ = r.write(client, false);
                return Err(err);
            }
        };
        let mut to = Browser { to: &mut *client, gate, left: &left, socket: upgrade };
        to.write_all(browser_head(&head, e, proxied, sandbox, own).as_bytes())?;
        to.write_all(&more)?;
        io::copy(&mut answer, &mut to)?;
        to.flush()
    })();
    over.set();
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
        assert_eq!(parse(&format!("/_bos/proc/abc-{}/ws", "0f".repeat(32))), Some(("abc", "/ws", None)));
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

    /// REMOTE-APPS-1: at its own address the program hears one address from everywhere, its own cookies once, and nothing of the OS's.
    #[test]
    fn at_its_own_address_the_program_hears_its_page_and_not_the_os() {
        let h = |n: &str, v: &str| (n.to_string(), v.to_string());
        let req = Request {
            method: "POST".into(),
            path: "/api/x".into(),
            query: String::new(),
            headers: vec![
                h("host", "peer-x--cal--sam.os.example"), h("origin", "https://peer-x--cal--sam.os.example"), h("referer", "https://peer-x--cal--sam.os.example/ui/a?b=1"),
                h("cookie", "bos_app=a.b; s=1; bos_tun=t; s=1; s=2; bos_sid=x"), h("x-forwarded-host", "os.example"), h("x-bos-peer-tunnel", "key"), h("x-own", "1"),
            ],
            rest: Vec::new(),
        };
        let head = upstream_head(&req, &entry(None, "cal"), "/api/x", false, true);
        assert_eq!(head, "POST /api/x HTTP/1.1\r\nHost: 127.0.0.1:2\r\nreferer: http://127.0.0.1:2/ui/a?b=1\r\ncookie: s=1; s=2\r\nx-own: 1\r\norigin: http://127.0.0.1:2\r\nconnection: close\r\n\r\n");
    }

    #[test]
    fn at_its_own_address_an_answer_stays_there() {
        let own = Own { csp: "default-src 'self'; frame-ancestors 'self'".into(), secure: true };
        let of = |head: &str| browser_head(&format!("HTTP/1.1 200 OK\r\n{head}\r\n\r\n"), &entry(None, "cal"), "", false, Some(&own));
        let os = "Content-Security-Policy: default-src 'self'; frame-ancestors 'self'\r\n\r\n";
        for (v, to) in [("http://127.0.0.1:1/x?y=1", "/x?y=1"), ("http://127.0.0.1:2", "/"), ("http://127.0.0.1:2?a", "/?a"), ("/x", "/x"), ("http://127.0.0.1:20/x", "http://127.0.0.1:20/x"), ("https://id.example/login", "https://id.example/login")] {
            assert_eq!(of(&format!("Location: {v}")), format!("HTTP/1.1 200 OK\r\nLocation: {to}\r\n{os}"));
        }
        assert_eq!(of("Set-Cookie: s=1; Domain=os.example; Path=/; SameSite=Strict; Max-Age=5"), format!("HTTP/1.1 200 OK\r\nSet-Cookie: s=1; Path=/; Max-Age=5; Secure; SameSite=None; Partitioned\r\nSet-Cookie: s=1; Path=/; Max-Age=5; Secure; SameSite=None\r\n{os}"));
        // It cannot sign anybody in or out of the OS, nor say who frames it.
        assert_eq!(of("set-cookie: bos_sid=forged; Path=/\r\nClear-Site-Data: \"*\"\r\nX-Frame-Options: DENY"), format!("HTTP/1.1 200 OK\r\n{os}"));
        assert_eq!(of("content-security-policy: img-src *; frame-ancestors *"), format!("HTTP/1.1 200 OK\r\nContent-Security-Policy: img-src *\r\n{os}"));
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
        let h = upstream_head(&req, &e, "/ws", true, false);
        assert!(h.starts_with("GET /ws?a=1 HTTP/1.1\r\nHost: 127.0.0.1:1\r\n"), "{h}");
        assert!(h.contains("origin: http://127.0.0.1:2\r\n") && h.contains("upgrade: websocket") && h.ends_with("connection: Upgrade\r\n\r\n"), "{h}");
        assert!(!h.contains("cookie") && !h.contains("cal--sam"), "{h}");
        let plain = Request { headers: vec![("host".into(), "h".into()), ("cookie".into(), "c=1".into())], ..req };
        let h = upstream_head(&plain, &e, "/x", false, false);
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
            assert!(relay(&mut c, &req, Pending::of(&req).unwrap(), &e, "/ws", false, None, "http://cal--sam.localhost/_bos/proc/t", &WebSettings::default(), &Gate::default()).is_ok());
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

    /// What one relayed request came to: what the browser got, how long the relay ran.
    struct Run {
        got: String,
        took: Duration,
    }

    /// Relay one request whose head names `headers` and whose body so far is `rest`. `up` plays the process part, `browser` the
    /// browser's side; the gateway's own read timeout (300 ms) is far shorter than what the process part may take (2 s).
    fn relayed(headers: &[(&str, &str)], rest: &[u8], up: impl FnOnce(TcpStream) + Send + 'static, browser: impl FnOnce(&mut TcpStream) -> String) -> Run {
        use std::net::TcpListener;
        let ul = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut e = entry(None, "cal");
        e.upstream = ul.local_addr().unwrap().to_string();
        let upstream = std::thread::spawn(move || up(ul.accept().unwrap().0));
        let fl = TcpListener::bind("127.0.0.1:0").unwrap();
        let front = fl.local_addr().unwrap();
        let req = Request { method: "POST".into(), path: "/_bos/proc/t/x".into(), query: String::new(), headers: headers.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect(), rest: rest.to_vec() };
        let proxy = std::thread::spawn(move || {
            let (mut c, _) = fl.accept().unwrap();
            let s = WebSettings { read_timeout_ms: 300, proc_call_ms: 2_000, ..WebSettings::default() };
            c.set_read_timeout(Some(Duration::from_millis(s.read_timeout_ms))).unwrap();
            let t = std::time::Instant::now();
            let _ = relay(&mut c, &req, Pending::of(&req).unwrap(), &e, "/x", true, None, "http://h", &s, &Gate::default());
            t.elapsed()
        });
        let mut b = TcpStream::connect(front).unwrap();
        b.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let got = browser(&mut b);
        drop(b);
        let took = proxy.join().unwrap();
        upstream.join().unwrap();
        Run { got, took }
    }

    fn all(s: &mut TcpStream) -> String {
        let mut v = Vec::new();
        let _ = s.read_to_end(&mut v);
        String::from_utf8_lossy(&v).into_owned()
    }

    const ANSWER: &[u8] = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n";

    /// PROC-CALL-1: an answer slower than `web.readTimeoutMs` arrives, and the process part sees no end of the request while it works.
    #[test]
    fn a_call_slower_than_the_read_timeout_is_answered() {
        let r = relayed(&[("content-length", "4")], b"bo", |mut s| {
            let (_, mut body) = read_head(&mut s, 64 * 1024).unwrap();
            let mut buf = [0u8; 8];
            while body.len() < 4 {
                let n = s.read(&mut buf).unwrap();
                assert!(n > 0, "the request ended early");
                body.extend_from_slice(&buf[..n]);
            }
            assert_eq!(body, b"body", "only the body, nothing after it");
            s.set_read_timeout(Some(Duration::from_millis(1_000))).unwrap();
            assert!(s.read(&mut buf).is_err_and(|e| timed_out(&e)), "the process part saw the call end while it worked");
            s.write_all(ANSWER).unwrap();
            s.write_all(b"planned").unwrap();
        }, |b| {
            b.write_all(b"dyGET /next HTTP/1.1").unwrap();
            all(b)
        });
        assert!(r.got.starts_with("HTTP/1.1 200") && r.got.ends_with("planned"), "{}", r.got);
    }

    #[test]
    fn a_stream_with_quiet_moments_is_kept() {
        let r = relayed(&[], b"", |mut s| {
            read_head(&mut s, 64 * 1024).unwrap();
            s.write_all(ANSWER).unwrap();
            for i in 0..3 {
                std::thread::sleep(Duration::from_millis(600));
                s.write_all(format!("event {i};").as_bytes()).unwrap();
            }
        }, all);
        assert!(r.got.ends_with("event 0;event 1;event 2;"), "{}", r.got);
    }

    #[test]
    fn a_process_part_that_never_answers_ends_in_a_readable_timeout() {
        let r = relayed(&[], b"", |mut s| {
            all(&mut s);
        }, all);
        assert!(r.got.starts_with("HTTP/1.1 504") && r.got.contains("app_timeout") && r.got.contains("Access-Control-Allow-Origin: *"), "{}", r.got);
        assert!(r.took >= Duration::from_millis(1_900) && r.took < Duration::from_secs(5), "{:?}", r.took);
    }

    #[test]
    fn a_browser_that_goes_away_ends_the_call_at_once() {
        // The process part is busy and looks at nothing.
        let r = relayed(&[], b"", |s| {
            std::thread::sleep(Duration::from_millis(2_500));
            drop(s);
        }, |_| String::new());
        assert!(r.took < Duration::from_millis(1_500), "held for {:?}", r.took);
    }

    #[test]
    fn a_browser_that_stays_after_its_answer_holds_nothing() {
        let r = relayed(&[], b"", |mut s| {
            read_head(&mut s, 64 * 1024).unwrap();
            s.write_all(ANSWER).unwrap();
        }, |b| {
            let got = all(b);
            std::thread::sleep(Duration::from_millis(2_000));
            got
        });
        assert!(r.got.starts_with("HTTP/1.1 200") && r.took < Duration::from_millis(1_500), "{} {:?}", r.got, r.took);
    }

    #[test]
    fn a_request_whose_body_stops_coming_is_closed_after_the_read_timeout() {
        for h in [("content-length", "100"), ("transfer-encoding", "chunked")] {
            let r = relayed(&[h], b"5\r\nhel", |mut s| {
                all(&mut s);
            }, all);
            assert!(r.took < Duration::from_millis(1_500), "{h:?} held for {:?}", r.took);
        }
        // A chunked body that did end is a whole request: its slow answer arrives.
        let r = relayed(&[("transfer-encoding", "chunked")], b"2\r\nhi\r\n0\r\n\r\n", |mut s| {
            read_head(&mut s, 64 * 1024).unwrap();
            std::thread::sleep(Duration::from_millis(900));
            s.write_all(ANSWER).unwrap();
        }, all);
        assert!(r.got.starts_with("HTTP/1.1 200"), "{}", r.got);
    }

    #[test]
    fn the_two_halves_of_a_token_are_told_apart() {
        let near = battalion_host::peertunnel::app_token("k", "owner", "cal");
        assert_eq!(near.len(), NEAR_LEN);
        for token in ["abc", "a-b_c-", "-"] {
            assert_eq!(halves(&format!("{token}-{near}")), Some((token, near.as_str())));
        }
        let long = "x".repeat(43);
        for plain in [long.as_str(), "", &near, &format!("-{near}"), &format!("abc.{near}"), &format!("abc-{}", near.to_uppercase().replace(|c: char| c.is_ascii_digit(), "G")), &format!("abc-é{}", &near[2..])] {
            assert_eq!(halves(plain), None, "{plain}");
        }
    }

    #[test]
    fn one_person_never_holds_more_than_their_share() {
        let o = Open::default();
        let a = o.take("sam", 2).unwrap();
        let _b = o.take("sam", 2).unwrap();
        assert!(o.take("sam", 2).is_none());
        assert!(o.take("ann", 2).is_some(), "another person is not held up");
        drop(a);
        assert!(o.take("sam", 2).is_some(), "a finished call gives its place back");
        let s = |max_connections, proc_max_per_person| per_person(&WebSettings { max_connections, proc_max_per_person, ..WebSettings::default() });
        assert_eq!((s(64, 32), s(64, 1000), s(10, 32), s(1, 32)), (32, 32, 5, 1));
    }

    #[test]
    fn the_browser_head_rewrites_location_and_owns_cors_in_sandbox_mode() {
        let e = entry(None, "cal");
        let head = "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/board\r\nAccess-Control-Allow-Origin: http://127.0.0.1:2\r\nSet-Cookie: bos_sid=x\r\nClear-Site-Data: *\r\n\r\n";
        let b = browser_head(head, &e, "http://h/apps/sam/cal/_bos/proc/t", true, None);
        assert!(b.contains("Location: http://h/apps/sam/cal/_bos/proc/t/board\r\n") && b.contains("Access-Control-Allow-Origin: *\r\n") && !b.contains("127.0.0.1:2") && !b.contains("bos_sid") && !b.contains("Clear-Site") && b.contains("Content-Security-Policy: sandbox allow-scripts allow-forms\r\n"), "{b}");
        let b = browser_head(head, &e, "http://cal--sam.localhost/_bos/proc/t", false, None);
        assert!(b.contains("Access-Control-Allow-Origin: http://127.0.0.1:2") && b.contains("bos_sid") && !b.contains("sandbox"), "{b}");
    }
}
