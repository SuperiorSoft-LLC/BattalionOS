// SPDX-License-Identifier: MPL-2.0
//! SVC-APP-2: the OS capabilities an app's process part calls. The OS core is abstract: it does not carry an app's engine, it
//! hands every app the same tools, each behind a manifest permission. This is how a library on the app's worker reaches them.
//!
//! - **Where.** One loopback HTTP server in the OS (`127.0.0.1:<random port>`). Its url is in the worker's context (`osUrl`)
//!   and environment (`BATTALION_OS_URL`); the OS starts it before any app.
//! - **Who.** Every request names its app (`X-Battalion-App: <id>`) and carries that app's per-start token
//!   (`Authorization: Bearer <contents of tokenFile>`). The token is checked against the one the OS wrote for this start
//!   (`<root>/run/<id>/token`), so only the running app's own process can speak as it. A request with an `Origin` header (a
//!   web page) or another `Host` is refused: pages use their frame calls.
//! - **What.** `POST /v1/call` `{cmd, args}` answers `{ok: true, value}` or `{ok: false, code, error}`. Each [`Capability`]
//!   serves one prefix (`keystore.`, `ssh.`) and names the permission it needs; the app must hold it in `permissions` (or in
//!   `optionalPermissions`, which an older OS ignores). `session.state` needs none.
//! - **Events.** `GET /v1/events?after=<seq>&waitMs=<ms>` long-polls the OS events every app may hear (`session`
//!   `{locked}` when the OS session locks or unlocks, `keystore` `{exists, unlocked}`): `{seq, events: [{seq, kind, data}]}`.
//!
//! - **Pages** (OS-GAP-NET-1). An app's page reaches the same capabilities through its frame call (`os_cap_call`, the desktop's
//!   `os_frame_cap`): [`Dispatch::page_call`] with the same permission check and the same per-app scope. Only the prefixes in
//!   [`PAGE_PREFIXES`] are served to a page (`keystore.`, `net.`, `schedule.`); `ssh.` stays the process part's.
//! - **App events.** An event may be for one app only ([`Events::publish_to`]: a `schedule` wake); every other app never sees it.
//!
//! Numbers are os.json `caps` settings ([`CapsSettings`]).

use crate::Paths;
use battalion_app_api::{Manifest, CONTRACT};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// MOD-HOSTCALL-1: the module side of the bus (a wasm module's host calls); defined in [`crate::hostcall`], named here because a
/// module reaches the host only through the bus types.
pub use crate::hostcall::{HostAccess, HostBus, IMPORT_MODULE, IMPORT_NAME};

/// The request header naming the calling app.
pub const APP_HEADER: &str = "X-Battalion-App";

/// The numbers of the capability server (os.json `caps`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CapsSettings {
    /// The largest request body (bytes). OS-CAPS-2: 48 MiB by default, so a 32 MiB binary body (`net.fetch` `bodyBase64`) fits as
    /// base64 in its JSON call; bigger data travels as a file in the app's own folder ([`crate::appfiles`]).
    pub max_body_bytes: usize,
    /// The longest an events request may wait for a new event.
    pub max_wait_ms: u64,
    /// How many recent events are kept for a late reader.
    pub max_events: usize,
    /// How many requests are served at once (a long-polling events request counts).
    pub max_inflight: usize,
}

impl Default for CapsSettings {
    fn default() -> Self {
        CapsSettings { max_body_bytes: 48 * 1024 * 1024, max_wait_ms: 25_000, max_events: 256, max_inflight: 64 }
    }
}

impl CapsSettings {
    pub fn load(paths: &Paths) -> CapsSettings {
        battalion_app_api::settings::section(&paths.os_json(), "caps")
    }
}

/// The app making a call: its id and the permissions the OS grants it (what its manifest asks that this OS knows).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub id: String,
    pub permissions: Vec<String>,
    /// UR-4: the person whose app process (or page) makes the call. It comes from where the token was found (never from a
    /// header the app sets); a capability that touches user data resolves its folder for this user ([`Caller::paths`]).
    pub user: crate::paths::UserId,
}

impl Caller {
    /// The home scoped to this caller's user: what a capability uses for the caller's data, vault, sync, Files root.
    pub fn paths(&self, paths: &Paths) -> Paths {
        paths.system().as_user(&self.user)
    }
    pub fn holds(&self, permission: &str) -> bool {
        self.permissions.iter().any(|p| p == permission)
    }
}

/// A refused or failed call: a stable `code` for the app and a sentence for a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapError {
    pub code: String,
    pub message: String,
}

impl CapError {
    pub fn new(code: &str, message: impl Into<String>) -> CapError {
        CapError { code: code.into(), message: message.into() }
    }
    pub fn bad_args(message: impl Into<String>) -> CapError {
        CapError::new("bad-args", message)
    }
    fn status(&self) -> u16 {
        match self.code.as_str() {
            "bad-args" | "bad-name" | "too-large" => 400,
            "auth" => 401,
            "permission" | "origin" => 403,
            "unknown" => 404,
            "failed" => 500,
            _ => 409, // locked, no-vault, not-found, wrong-kind, host-key ...: the state of things, not the request
        }
    }
}

impl std::fmt::Display for CapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

/// One group of OS calls an app's process part may make.
pub trait Capability: Send + Sync {
    /// The command prefix it serves, with its dot (`keystore.`).
    fn prefix(&self) -> &'static str;
    /// The manifest permission an app needs for it; `None` = every app.
    fn permission(&self) -> Option<&'static str>;
    /// Serve one call. `cmd` starts with [`Capability::prefix`]; the permission was checked.
    fn call(&self, caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError>;
}

/// One OS event.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Event {
    pub seq: u64,
    pub kind: String,
    pub data: Value,
    /// OS-GAP-NET-1: the one app this event is for (`None` = every app). Never sent: it decides who hears it.
    #[serde(skip)]
    pub app: Option<String>,
    /// LOCK-PERSON-1: the one person (uid) whose copy of `app` this event is for (`None` = every person's). Never sent.
    #[serde(skip)]
    pub app_user: Option<String>,
    /// WEB-1B: set on a shell event (`os://...`, [`Events::publish_shell`]): it is for the shell's clients only (the desktop's
    /// webviews, a gateway's shell connection), never for an app. Never sent: it decides who hears it.
    #[serde(skip)]
    pub shell: Option<ShellTo>,
}

/// WEB-1B: who of the shell's clients hears a shell event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellTo {
    /// One window (or connection) label (`main`); `None` = every window, as a Tauri `emit` reached every webview.
    pub window: Option<String>,
    /// WEB-FIX-3: the person (uid) the event concerns; `None` = machine-wide (every person's clients hear it).
    pub user: Option<String>,
    /// UNIFY-WEB-2: which side of a host with its own screen hears it: `Local` (the host's own windows: the desktop's webviews),
    /// `Remote` (a gateway's connections: the browsers of the desktop's browser access), `None` both. A window event of one side
    /// (a browser's floats, the desktop's native windows) is never the other's.
    pub via: Option<crate::Transport>,
}

impl Event {
    /// May app `id` hear it? Never a shell event.
    pub fn for_app(&self, id: &str) -> bool {
        self.shell.is_none() && self.app.as_deref().is_none_or(|a| a == id)
    }

    /// LOCK-PERSON-1: [`Event::for_app`], and the event is not another person's. An app's process part asks this.
    pub fn for_caller(&self, c: &Caller) -> bool {
        self.for_app(&c.id) && self.app_user.as_deref().is_none_or(|u| u == c.user.as_str())
    }

    /// WEB-2: may the shell client on window (or connection) `label` hear it? A shell event for every window, or for this one;
    /// never an app's event. The desktop's listener routes the same events to its webviews (`emit` / `emit_to`).
    pub fn for_shell(&self, label: &str) -> bool {
        self.shell.as_ref().is_some_and(|to| to.window.as_deref().is_none_or(|w| w == label))
    }

    /// WEB-FIX-3: [`Event::for_shell`], and the event is machine-wide or for person `uid`. `uid` `None` = a client that speaks
    /// for no one in particular (login off: one person): it hears every shell event.
    pub fn for_shell_user(&self, label: &str, uid: Option<&str>) -> bool {
        self.for_shell(label) && self.for_user(uid)
    }

    /// UNIFY-WEB-2: may a client on side `t` hear it (an event for both sides, or for `t`)? The desktop's listener asks `Local`, a
    /// gateway's socket `Remote`.
    pub fn for_transport(&self, t: crate::Transport) -> bool {
        self.shell.as_ref().and_then(|s| s.via).is_none_or(|v| v == t)
    }

    /// WEB-FIX-3: is the event machine-wide, or for person `uid` (`None` = no filter)? The desktop asks it with its signed-in person.
    pub fn for_user(&self, uid: Option<&str>) -> bool {
        match (self.shell.as_ref().and_then(|t| t.user.as_deref()), uid) {
            (Some(mine), Some(who)) => mine == who,
            _ => true,
        }
    }
}

/// WEB-1B: told every event as it is published (after it is in the log), on the publishing thread.
pub type Listener = dyn Fn(&Event) + Send + Sync;

/// The OS events every app may hear, kept in a short ring for late readers. WEB-1B: the shell's own events (`os://...`) are on the
/// same log, by the same `seq`, but no app hears them ([`Event::for_app`]); the ring keeps `keep` of each, so shell events never
/// push an app's events out.
pub struct Events {
    ring: Mutex<(u64, VecDeque<Event>)>,
    cv: Condvar,
    keep: usize,
    listeners: Mutex<Vec<Arc<Listener>>>,
}

impl Events {
    pub fn new(keep: usize) -> Arc<Events> {
        Arc::new(Events { ring: Mutex::new((0, VecDeque::new())), cv: Condvar::new(), keep: keep.max(1), listeners: Mutex::new(Vec::new()) })
    }

    /// WEB-1B: tell `f` every event published from now on (the desktop forwards the shell events to its webviews with one).
    pub fn listen(&self, f: Arc<Listener>) {
        self.listeners.lock().unwrap_or_else(|p| p.into_inner()).push(f);
    }

    /// WEB-1B: a shell event `kind` (`os://app-state`) with payload `data`, for every shell window (`window` `None`) or one.
    pub fn publish_shell(&self, window: Option<&str>, kind: &str, data: Value) {
        self.push_event(None, None, Some(ShellTo { window: window.map(str::to_string), user: None, via: None }), kind, data)
    }

    /// WEB-FIX-3: a shell event that concerns person `uid` only (`window` `None` = any of their windows).
    pub fn publish_shell_user(&self, uid: &str, window: Option<&str>, kind: &str, data: Value) {
        self.publish_shell_user_via(uid, window, None, kind, data)
    }

    /// UNIFY-WEB-2: [`Events::publish_shell_user`] for one side of the host only (`via`, see [`ShellTo::via`]).
    pub fn publish_shell_user_via(&self, uid: &str, window: Option<&str>, via: Option<crate::Transport>, kind: &str, data: Value) {
        self.push_event(None, None, Some(ShellTo { window: window.map(str::to_string), user: Some(uid.to_string()), via }), kind, data)
    }

    /// Say `kind` happened (`session` `{locked}`, `keystore` `{exists, unlocked}`).
    pub fn publish(&self, kind: &str, data: Value) {
        self.push(None, kind, data)
    }

    /// OS-GAP-NET-1: say `kind` happened to app `id` only (`schedule` `{name}`).
    pub fn publish_to(&self, id: &str, kind: &str, data: Value) {
        self.push(Some(id.to_string()), kind, data)
    }

    /// LOCK-PERSON-1: [`Events::publish_to`] for person `uid`'s copy of the app only.
    pub fn publish_to_user(&self, uid: &str, id: &str, kind: &str, data: Value) {
        self.push_event(Some(id.to_string()), Some(uid.to_string()), None, kind, data)
    }

    fn push(&self, app: Option<String>, kind: &str, data: Value) {
        self.push_event(app, None, None, kind, data)
    }

    fn push_event(&self, app: Option<String>, app_user: Option<String>, shell: Option<ShellTo>, kind: &str, data: Value) {
        let is_shell = shell.is_some();
        let ev = {
            let mut g = self.ring.lock().unwrap_or_else(|p| p.into_inner());
            g.0 += 1;
            let seq = g.0;
            let ev = Event { seq, kind: kind.into(), data, app, app_user, shell };
            g.1.push_back(ev.clone());
            // Each audience keeps its own `keep` newest: the shell's events never push an app's out (nor the reverse).
            if g.1.iter().filter(|e| e.shell.is_some() == is_shell).count() > self.keep {
                if let Some(i) = g.1.iter().position(|e| e.shell.is_some() == is_shell) {
                    g.1.remove(i);
                }
            }
            self.cv.notify_all();
            ev
        };
        let listeners: Vec<Arc<Listener>> = self.listeners.lock().unwrap_or_else(|p| p.into_inner()).clone();
        for f in listeners {
            f(&ev);
        }
    }

    /// The newest sequence number (0 = nothing yet).
    pub fn seq(&self) -> u64 {
        self.ring.lock().unwrap_or_else(|p| p.into_inner()).0
    }

    /// The events after `after`, waiting up to `wait` for one. Returns the newest sequence number too.
    pub fn since(&self, after: u64, wait: Duration) -> (u64, Vec<Event>) {
        let deadline = Instant::now() + wait;
        let mut g = self.ring.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if g.0 > after {
                return (g.0, g.1.iter().filter(|e| e.seq > after).cloned().collect());
            }
            let now = Instant::now();
            if now >= deadline {
                return (g.0, Vec::new());
            }
            g = self.cv.wait_timeout(g, deadline - now).unwrap_or_else(|p| p.into_inner()).0;
        }
    }
}

/// The permissions the OS grants app `id` now: what its installed manifest asks (`permissions`, and of `optionalPermissions`
/// the ones this OS knows). `None` when it is not installed or its manifest does not read.
pub fn granted_permissions(paths: &Paths, id: &str) -> Option<Vec<String>> {
    let cur = crate::state::Current::load(&paths.current_json(id).ok()?).ok()??;
    let text = std::fs::read_to_string(paths.version_dir(id, &cur.version).ok()?.join("app.json")).ok()?;
    let m = Manifest::parse(&text, &crate::supervisor::platform_key(), CONTRACT).ok()?;
    Some(m.granted_permissions())
}

/// Constant-time equality of two tokens.
fn same(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Who is asking: the app named in the header, if the token is its current per-start token. UR-4: the token is looked for in
/// the run folder of every registered user (the owner first); the user whose folder holds the matching token is the caller's
/// user. A damaged `etc/users.json` leaves only the owner's folder checked.
pub fn authenticate(paths: &Paths, app: Option<&str>, authorization: Option<&str>) -> Result<Caller, CapError> {
    let auth = || CapError::new("auth", "name the app (X-Battalion-App) and give its token (Authorization: Bearer <tokenFile>)");
    let id = app.map(str::trim).filter(|i| battalion_app_api::manifest::valid_id(i)).ok_or_else(auth)?;
    let given = authorization.and_then(|a| a.trim().strip_prefix("Bearer ")).map(str::trim).filter(|t| !t.is_empty()).ok_or_else(auth)?;
    let system = paths.system();
    let mut users = vec![crate::paths::UserId::owner()];
    if let Ok(reg) = crate::userreg::load_users(&system) {
        users.extend(reg.users.iter().filter_map(|u| crate::paths::UserId::new(&u.id).ok()).filter(|u| !u.is_owner()));
    }
    let mut running = false;
    let mut user = None;
    for uid in users {
        let Ok(want) = std::fs::read(system.as_user(&uid).run_dir(id).join("token")) else { continue };
        running = true;
        if same(given.as_bytes(), String::from_utf8_lossy(&want).trim().as_bytes()) && user.is_none() {
            user = Some(uid);
        }
    }
    if !running {
        return Err(CapError::new("auth", format!("app '{id}' is not running")));
    }
    let user = user.ok_or_else(|| CapError::new("auth", "the token is not this app's"))?;
    let permissions = granted_permissions(&system, id).ok_or_else(|| CapError::new("auth", format!("app '{id}' is not installed")))?;
    Ok(Caller { id: id.to_string(), permissions, user })
}

/// The capabilities and the events, without the HTTP: one call from an authenticated app.
pub struct Dispatch {
    caps: Vec<Arc<dyn Capability>>,
    events: Arc<Events>,
    session_locked: Arc<AtomicBool>,
}

impl Dispatch {
    pub fn new(caps: Vec<Arc<dyn Capability>>, events: Arc<Events>) -> Dispatch {
        Dispatch { caps, events, session_locked: Arc::new(AtomicBool::new(false)) }
    }

    pub fn events(&self) -> Arc<Events> {
        self.events.clone()
    }

    /// The OS session locked or unlocked (the desktop's session watch): remembered for `session.state` and told to every app.
    pub fn set_session_locked(&self, locked: bool) {
        if self.session_locked.swap(locked, Ordering::SeqCst) != locked {
            self.events.publish("session", json!({ "locked": locked }));
        }
    }

    pub fn call(&self, caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        if cmd == "session.state" {
            return Ok(json!({ "locked": self.session_locked.load(Ordering::SeqCst), "seq": self.events.seq() }));
        }
        let cap = self.caps.iter().find(|c| cmd.starts_with(c.prefix()) && cmd.len() > c.prefix().len()).ok_or_else(|| CapError::new("unknown", format!("'{cmd}' is not an OS capability")))?;
        if let Some(p) = cap.permission() {
            if !caller.holds(p) {
                return Err(CapError::new("permission", format!("app '{}' has no '{p}' permission in its manifest, so '{cmd}' is refused", caller.id)));
            }
        }
        cap.call(caller, cmd, args)
    }

    /// MOD-HOSTCALL-1: the permission `cmd` needs (`None` = every caller), or `unknown` when no capability serves it. Lets the
    /// module bus say which of declared / granted is missing before it dispatches.
    pub fn permission_of(&self, cmd: &str) -> Result<Option<&'static str>, CapError> {
        if cmd == "session.state" {
            return Ok(None);
        }
        let cap = self.caps.iter().find(|c| cmd.starts_with(c.prefix()) && cmd.len() > c.prefix().len()).ok_or_else(|| CapError::new("unknown", format!("'{cmd}' is not an OS capability")))?;
        Ok(cap.permission())
    }

    /// OS-GAP-NET-1: a call from app `caller`'s page (its frame call): only [`PAGE_PREFIXES`], then the same checks as a process
    /// part's call. The caller is the frame's app, never a name in the message.
    pub fn page_call(&self, caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        if !PAGE_PREFIXES.iter().any(|p| cmd.starts_with(p)) {
            return Err(CapError::new("unknown", format!("'{cmd}' is not an OS capability of a page (a page has {})", PAGE_PREFIXES.join(", "))));
        }
        self.call(caller, cmd, args)
    }
}

/// OS-GAP-NET-1: the capability prefixes an app's page may call (`os_cap_call`). `ssh.` is the process part's only.
pub const PAGE_PREFIXES: &[&str] = &["keystore.", "net.", "schedule.", "tools.", "terminal.", "ask."];

/// The running capability server. Dropping it stops it.
pub struct CapsServer {
    url: String,
    stop: Arc<AtomicBool>,
    dispatch: Arc<Dispatch>,
}

impl CapsServer {
    /// Bind `127.0.0.1:0` and serve `dispatch` for the apps of `paths`.
    pub fn start(paths: Paths, dispatch: Dispatch, settings: CapsSettings) -> std::io::Result<CapsServer> {
        let server = tiny_http::Server::http("127.0.0.1:0").map_err(|e| std::io::Error::other(e.to_string()))?;
        let port = server.server_addr().to_ip().map(|a| a.port()).ok_or_else(|| std::io::Error::other("no port"))?;
        let url = format!("http://127.0.0.1:{port}");
        let stop = Arc::new(AtomicBool::new(false));
        let dispatch = Arc::new(dispatch);
        let (st, d, host) = (stop.clone(), dispatch.clone(), format!("127.0.0.1:{port}"));
        let inflight = Arc::new(AtomicUsize::new(0));
        std::thread::Builder::new().name("bos-caps".into()).spawn(move || {
            while !st.load(Ordering::SeqCst) {
                let Ok(Some(req)) = server.recv_timeout(Duration::from_millis(250)) else { continue };
                if inflight.load(Ordering::SeqCst) >= settings.max_inflight {
                    let _ = req.respond(reply(503, &json!({"ok": false, "code": "busy", "error": "too many calls at once"})));
                    continue;
                }
                inflight.fetch_add(1, Ordering::SeqCst);
                let (paths, d, host, settings, inflight) = (paths.clone(), d.clone(), host.clone(), settings.clone(), inflight.clone());
                let _ = std::thread::Builder::new().name("bos-caps-call".into()).spawn(move || {
                    serve(req, &paths, &d, &host, &settings);
                    inflight.fetch_sub(1, Ordering::SeqCst);
                });
            }
        })?;
        Ok(CapsServer { url, stop, dispatch })
    }

    /// `http://127.0.0.1:<port>`: the `osUrl` of every app started after this.
    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn dispatch(&self) -> Arc<Dispatch> {
        self.dispatch.clone()
    }
}

impl Drop for CapsServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn reply(status: u16, body: &Value) -> tiny_http::Response<std::io::Cursor<Vec<u8>>> {
    let mut r = tiny_http::Response::from_data(body.to_string().into_bytes()).with_status_code(status);
    if let Ok(h) = tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]) {
        r.add_header(h);
    }
    if let Ok(h) = tiny_http::Header::from_bytes(&b"Cache-Control"[..], &b"no-store"[..]) {
        r.add_header(h);
    }
    r
}

fn fail(e: &CapError) -> tiny_http::Response<std::io::Cursor<Vec<u8>>> {
    reply(e.status(), &json!({"ok": false, "code": e.code, "error": e.message}))
}

fn header<'a>(req: &'a tiny_http::Request, name: &str) -> Option<&'a str> {
    req.headers().iter().find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name)).map(|h| h.value.as_str())
}

fn query(url: &str, key: &str) -> Option<u64> {
    url.split_once('?')?.1.split('&').filter_map(|kv| kv.split_once('=')).find(|(k, _)| *k == key).and_then(|(_, v)| v.parse().ok())
}

fn serve(mut req: tiny_http::Request, paths: &Paths, d: &Dispatch, host: &str, settings: &CapsSettings) {
    if header(&req, "Origin").is_some() || header(&req, "Host") != Some(host) {
        let _ = req.respond(fail(&CapError::new("origin", "the OS capabilities answer the app's own process only, at 127.0.0.1")));
        return;
    }
    let caller = match authenticate(paths, header(&req, APP_HEADER), header(&req, "Authorization")) {
        Ok(c) => c,
        Err(e) => {
            let _ = req.respond(fail(&e));
            return;
        }
    };
    let url = req.url().to_string();
    let path = url.split('?').next().unwrap_or("");
    let resp = match (req.method(), path) {
        (tiny_http::Method::Post, "/v1/call") => {
            let mut body = Vec::new();
            let limit = settings.max_body_bytes as u64 + 1;
            if req.as_reader().take(limit).read_to_end(&mut body).is_err() || body.len() > settings.max_body_bytes {
                fail(&CapError::new("too-large", format!("a call is at most {} bytes", settings.max_body_bytes)))
            } else {
                match serde_json::from_slice::<Value>(&body) {
                    Ok(v) => match v.get("cmd").and_then(Value::as_str) {
                        Some(cmd) => match d.call(&caller, cmd, v.get("args").unwrap_or(&Value::Null)) {
                            Ok(value) => reply(200, &json!({"ok": true, "value": value})),
                            Err(e) => fail(&e),
                        },
                        None => fail(&CapError::bad_args("a call is {\"cmd\": \"...\", \"args\": {...}}")),
                    },
                    Err(e) => fail(&CapError::bad_args(format!("not JSON: {e}"))),
                }
            }
        }
        (tiny_http::Method::Get, "/v1/events") => {
            let after = query(&url, "after").unwrap_or(0);
            let wait = Duration::from_millis(query(&url, "waitMs").unwrap_or(0).min(settings.max_wait_ms));
            let (seq, events) = d.events.since(after, wait);
            let events: Vec<Event> = events.into_iter().filter(|e| e.for_caller(&caller)).collect();
            reply(200, &json!({"seq": seq, "events": events}))
        }
        _ => fail(&CapError::new("unknown", "POST /v1/call or GET /v1/events")),
    };
    let _ = req.respond(resp);
}

// ---------------------------------------------------------------------------------------------- keystore.*

/// Asks the person to unlock (or first create) the OS keystore for app `id`, showing `reason` (the OS's own sheet).
pub type UnlockPrompter = dyn Fn(&str, &str, Option<String>) + Send + Sync;

/// `keystore.*` (permission `keystore`): the app's own records in the OS keystore ([`crate::keyvault`]).
///
/// | cmd | args | value |
/// |---|---|---|
/// | `keystore.status` | | `{exists, unlocked}` |
/// | `keystore.key` | `name`, `use` (`sign` or `ssh`) | `{public}`: made on first use (needs it unlocked) |
/// | `keystore.public` | `name` | `{public}` (also locked) |
/// | `keystore.sign` | `name`, `data` (base64), `comment` | `{signature}`: minisign text, prehashed `ED` |
/// | `keystore.ssh_sign` | `name`, `data` (base64) | `{signature}`: the SSH signature blob, base64 |
/// | `keystore.value_put` / `value_get` / `remove` | `name` (+ `value`, base64) | `{}` / `{value}` / `{removed}` |
/// | `keystore.list` | | `{names: [{name, kind}]}` |
/// | `keystore.unlock_prompt` | `reason`? | `{asked, unlocked}`: the OS shows its sheet; hear the `keystore` event |
pub struct KeystoreCap {
    vault: crate::keyvault::KeyVault,
    prompter: Option<Arc<UnlockPrompter>>,
    signed_in: Option<Arc<SignedIn>>,
}

/// UR-FIX-2: who is signed in now (the shell's session), so the unlock sheet is shown to the app of that person only.
pub type SignedIn = dyn Fn() -> crate::paths::UserId + Send + Sync;

impl KeystoreCap {
    pub fn new(vault: crate::keyvault::KeyVault, prompter: Option<Arc<UnlockPrompter>>) -> KeystoreCap {
        KeystoreCap { vault, prompter, signed_in: None }
    }

    /// UR-FIX-2: follow the session's signed-in user. Without it the vault's own user (the owner) is taken as signed in.
    pub fn with_signed_in(mut self, signed_in: Arc<SignedIn>) -> KeystoreCap {
        self.signed_in = Some(signed_in);
        self
    }

    fn signed_in(&self) -> crate::paths::UserId {
        self.signed_in.as_ref().map(|f| f()).unwrap_or_else(|| self.vault.user())
    }
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, CapError> {
    args.get(key).and_then(Value::as_str).ok_or_else(|| CapError::bad_args(format!("'{key}' (a string) is needed")))
}

fn arg_b64(args: &Value, key: &str) -> Result<Vec<u8>, CapError> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(arg_str(args, key)?).map_err(|_| CapError::bad_args(format!("'{key}' must be base64")))
}

fn b64(b: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(b)
}

impl From<crate::keyvault::VaultError> for CapError {
    fn from(e: crate::keyvault::VaultError) -> CapError {
        CapError::new(e.code(), e.to_string())
    }
}

impl Capability for KeystoreCap {
    fn prefix(&self) -> &'static str {
        "keystore."
    }
    fn permission(&self) -> Option<&'static str> {
        Some(battalion_app_api::manifest::PERM_KEYSTORE)
    }
    fn call(&self, caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        let status = |v: &crate::keyvault::KeyVault| {
            let s = v.status();
            json!({"exists": s.exists, "unlocked": s.unlocked})
        };
        // UR-4: the vault of the user whose process (or page) calls.
        let vault = self.vault.for_user(&caller.user);
        let app = vault.app(&caller.id)?;
        Ok(match cmd {
            "keystore.status" => status(&vault),
            "keystore.key" => {
                let usage = battalion_keystore::KeyUse::from_name(arg_str(args, "use")?).ok_or_else(|| CapError::bad_args("'use' is 'sign' or 'ssh'"))?;
                json!({"public": app.ensure_key(arg_str(args, "name")?, usage)?})
            }
            "keystore.public" => json!({"public": app.public(arg_str(args, "name")?)?}),
            "keystore.sign" => {
                let comment = args.get("comment").and_then(Value::as_str).unwrap_or("");
                json!({"signature": app.sign(arg_str(args, "name")?, &arg_b64(args, "data")?, comment)?})
            }
            "keystore.ssh_sign" => json!({"signature": b64(&app.ssh_sign(arg_str(args, "name")?, &arg_b64(args, "data")?)?)}),
            "keystore.value_put" => {
                app.value_put(arg_str(args, "name")?, &arg_b64(args, "value")?)?;
                json!({})
            }
            "keystore.value_get" => json!({"value": b64(&app.value_get(arg_str(args, "name")?)?)}),
            "keystore.remove" => json!({"removed": app.remove(arg_str(args, "name")?)?}),
            "keystore.list" => json!({"names": app.list()?.into_iter().map(|(name, kind)| json!({"name": name, "kind": kind})).collect::<Vec<_>>()}),
            "keystore.unlock_prompt" => {
                let s = vault.status();
                // The OS's unlock sheet unlocks the signed-in user's vault (UR-FIX-2): a background user's app is not shown it.
                let asked = !s.unlocked && self.prompter.is_some() && caller.user == self.signed_in();
                if asked {
                    let reason = args.get("reason").and_then(Value::as_str).map(|r| r.chars().filter(|c| !c.is_control()).take(200).collect());
                    (self.prompter.as_ref().unwrap())(caller.user.as_str(), &caller.id, reason);
                }
                json!({"asked": asked, "exists": s.exists, "unlocked": s.unlocked})
            }
            _ => return Err(CapError::new("unknown", format!("'{cmd}' is not a keystore call"))),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyvault::{KeyVault, VaultSettings};

    fn caller(perms: &[&str]) -> Caller {
        Caller { id: "example-a".into(), permissions: perms.iter().map(|p| p.to_string()).collect(), user: crate::paths::UserId::owner() }
    }

    fn vault(dir: &std::path::Path) -> KeyVault {
        KeyVault::open_with(&Paths::new(dir), &VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..VaultSettings::default() })
    }

    #[test]
    fn the_permission_is_checked_before_the_capability_runs() {
        let dir = tempfile::tempdir().unwrap();
        let d = Dispatch::new(vec![Arc::new(KeystoreCap::new(vault(dir.path()), None))], Events::new(8));
        let e = d.call(&caller(&[]), "keystore.status", &Value::Null).unwrap_err();
        assert_eq!(e.code, "permission");
        assert!(d.call(&caller(&["keystore"]), "keystore.status", &Value::Null).is_ok());
        assert_eq!(d.call(&caller(&["keystore"]), "engine.run", &Value::Null).unwrap_err().code, "unknown");
        assert_eq!(d.call(&caller(&[]), "session.state", &Value::Null).unwrap()["locked"], false, "every app may ask");
    }

    #[test]
    fn keystore_calls_sign_and_keep_values_and_ask_the_os_to_unlock() {
        let dir = tempfile::tempdir().unwrap();
        let v = vault(dir.path());
        let asked: Arc<Mutex<Vec<(String, Option<String>)>>> = Arc::default();
        let a2 = asked.clone();
        let prompter: Arc<UnlockPrompter> = Arc::new(move |uid: &str, id: &str, why: Option<String>| {
            assert_eq!(uid, "owner", "WEB-FIX-5: the unlock prompt names the caller's person");
            a2.lock().unwrap().push((id.to_string(), why))
        });
        let d = Dispatch::new(vec![Arc::new(KeystoreCap::new(v.clone(), Some(prompter)))], Events::new(8));
        let c = caller(&["keystore"]);
        let r = d.call(&c, "keystore.unlock_prompt", &json!({"reason": "sign in\nto your server"})).unwrap();
        assert_eq!(r["asked"], true);
        assert_eq!(asked.lock().unwrap()[0], ("example-a".to_string(), Some("sign into your server".to_string())));
        assert_eq!(d.call(&c, "keystore.key", &json!({"name": "device", "use": "sign"})).unwrap_err().code, "no-vault");
        v.create("correct horse battery").unwrap();
        let public = d.call(&c, "keystore.key", &json!({"name": "device", "use": "sign"})).unwrap()["public"].as_str().unwrap().to_string();
        let sig = d.call(&c, "keystore.sign", &json!({"name": "device", "data": b64(b"hello"), "comment": "t"})).unwrap()["signature"].as_str().unwrap().to_string();
        let pk = minisign_verify::PublicKey::from_base64(&public).unwrap();
        pk.verify(b"hello", &minisign_verify::Signature::decode(&sig).unwrap(), false).unwrap();
        d.call(&c, "keystore.value_put", &json!({"name": "token", "value": b64(b"s3cr3t")})).unwrap();
        assert_eq!(d.call(&c, "keystore.value_get", &json!({"name": "token"})).unwrap()["value"], b64(b"s3cr3t"));
        assert_eq!(d.call(&c, "keystore.value_get", &json!({"name": "../x/token"})).unwrap_err().code, "bad-name");
        assert_eq!(d.call(&c, "keystore.sign", &json!({"name": "device", "data": "%%"})).unwrap_err().code, "bad-args");
        assert_eq!(d.call(&c, "keystore.unlock_prompt", &Value::Null).unwrap()["asked"], false, "nothing to ask while unlocked");
        v.lock();
        assert_eq!(d.call(&c, "keystore.value_get", &json!({"name": "token"})).unwrap_err().code, "locked");
    }

    #[test]
    fn events_wait_and_a_late_reader_gets_what_it_missed() {
        let ev = Events::new(2);
        assert_eq!(ev.since(0, Duration::from_millis(10)), (0, vec![]));
        let e2 = ev.clone();
        let t = std::thread::spawn(move || e2.since(0, Duration::from_secs(5)));
        std::thread::sleep(Duration::from_millis(50));
        ev.publish("session", json!({"locked": true}));
        let (seq, got) = t.join().unwrap();
        assert_eq!((seq, got[0].kind.as_str()), (1, "session"));
        ev.publish("keystore", json!({}));
        ev.publish("keystore", json!({}));
        assert_eq!(ev.since(0, Duration::ZERO).1.len(), 2, "only the newest are kept");
        let d = Dispatch::new(vec![], ev.clone());
        d.set_session_locked(true);
        d.set_session_locked(true);
        assert_eq!(ev.seq(), 4, "a repeat of the same state is not an event");
    }

    #[test]
    fn os_gap_net_1_a_page_reaches_its_prefixes_only_with_the_same_checks() {
        let dir = tempfile::tempdir().unwrap();
        let v = vault(dir.path());
        v.create("correct horse battery").unwrap();
        let d = Dispatch::new(vec![Arc::new(KeystoreCap::new(v, None))], Events::new(8));
        let c = caller(&["keystore"]);
        d.page_call(&c, "keystore.value_put", &json!({"name": "server/token", "value": b64(b"t")})).unwrap();
        assert_eq!(d.page_call(&c, "keystore.value_get", &json!({"name": "server/token"})).unwrap()["value"], b64(b"t"));
        assert_eq!(d.page_call(&caller(&[]), "keystore.status", &Value::Null).unwrap_err().code, "permission");
        assert_eq!(d.page_call(&c, "ssh.exec", &Value::Null).unwrap_err().code, "unknown", "ssh is the process part's");
        assert_eq!(d.page_call(&c, "session.state", &Value::Null).unwrap_err().code, "unknown");
        // The same record as the process part's call: one namespace per app.
        assert_eq!(d.call(&c, "keystore.value_get", &json!({"name": "server/token"})).unwrap()["value"], b64(b"t"));
        let other = Caller { id: "example-b".into(), permissions: vec!["keystore".into()], user: crate::paths::UserId::owner() };
        assert_eq!(d.page_call(&other, "keystore.value_get", &json!({"name": "server/token"})).unwrap_err().code, "not-found");
    }

    /// WEB-1B: a shell event is on the one log (same `seq`), told to the listeners with its window, and heard by no app; shell
    /// events never push an app's events out of the ring.
    #[test]
    fn web_1b_a_shell_event_reaches_the_listeners_and_no_app() {
        let ev = Events::new(2);
        let heard: Arc<Mutex<Vec<(String, Option<String>, Value)>>> = Arc::default();
        let h = heard.clone();
        ev.listen(Arc::new(move |e: &Event| h.lock().unwrap().push((e.kind.clone(), e.shell.as_ref().and_then(|s| s.window.clone()), e.data.clone()))));
        ev.publish("sources", json!({}));
        ev.publish_shell(None, "os://app-state", json!({"id": "a", "state": "running"}));
        ev.publish_shell(Some("main"), "os://os-notice", json!({"id": "a"}));
        ev.publish_shell(None, "os://badge", json!({"id": "a", "badge": null}));
        assert_eq!(ev.seq(), 4);
        let (_, all) = ev.since(0, Duration::ZERO);
        assert_eq!(all.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(), ["sources", "os://os-notice", "os://badge"], "two shell events kept, the app event kept too");
        assert!(all.iter().filter(|e| e.for_app("example-a")).all(|e| e.kind == "sources"), "no app hears a shell event");
        let heard = heard.lock().unwrap();
        assert_eq!(heard.len(), 4, "every event is told");
        assert_eq!(heard[1], ("os://app-state".to_string(), None, json!({"id": "a", "state": "running"})));
        assert_eq!(heard[2].1.as_deref(), Some("main"));
    }

    #[test]
    fn os_gap_net_1_an_app_event_reaches_that_app_only() {
        let ev = Events::new(8);
        ev.publish_to("example-a", "schedule", json!({"name": "sync"}));
        ev.publish("sources", json!({}));
        let (_, all) = ev.since(0, Duration::ZERO);
        let a: Vec<&str> = all.iter().filter(|e| e.for_app("example-a")).map(|e| e.kind.as_str()).collect();
        let b: Vec<&str> = all.iter().filter(|e| e.for_app("example-b")).map(|e| e.kind.as_str()).collect();
        assert_eq!((a, b), (vec!["schedule", "sources"], vec!["sources"]));
        assert!(!serde_json::to_string(&all[0]).unwrap().contains("example-a"), "the app id is not sent");
    }

    #[test]
    fn only_the_running_app_with_its_token_is_let_in() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        assert_eq!(authenticate(&paths, None, Some("Bearer x")).unwrap_err().code, "auth");
        assert_eq!(authenticate(&paths, Some("example-a"), Some("Bearer x")).unwrap_err().code, "auth", "not running");
        let run = dir.path().join("run/example-a");
        std::fs::create_dir_all(&run).unwrap();
        std::fs::write(run.join("token"), "tok-123").unwrap();
        assert_eq!(authenticate(&paths, Some("example-a"), Some("Bearer tok-124")).unwrap_err().code, "auth");
        assert_eq!(authenticate(&paths, Some("example-a"), Some("tok-123")).unwrap_err().code, "auth", "Bearer is needed");
        let e = authenticate(&paths, Some("example-a"), Some("Bearer tok-123")).unwrap_err();
        assert!(e.message.contains("not installed"), "{e}");
    }
}

#[cfg(test)]
mod web_fix_3_tests {
    use super::*;
    use serde_json::json;

    /// WEB-FIX-3: who hears a shell event: a person's goes to that person (and to a client that filters on no one); machine-wide to all.
    #[test]
    fn a_person_event_is_for_that_person_and_a_machine_wide_one_for_all() {
        let ev = Events::new(8);
        ev.publish_shell_user("alice", None, "os://keystore", json!({}));
        ev.publish_shell(None, "os://network", json!({}));
        let (_, got) = ev.since(0, std::time::Duration::ZERO);
        let (mine, wide) = (&got[0], &got[1]);
        assert!(mine.for_shell_user("main", Some("alice")) && !mine.for_shell_user("main", Some("bob")) && mine.for_shell_user("main", None));
        assert!(wide.for_shell_user("main", Some("alice")) && wide.for_shell_user("main", Some("bob")));
        assert!(mine.for_user(Some("alice")) && !mine.for_user(Some("bob")) && wide.for_user(Some("bob")));
    }
}
