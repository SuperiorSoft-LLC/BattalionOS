// SPDX-License-Identifier: MPL-2.0
//! WEB-2: the gateway. It holds NO command logic: a request is decoded, handed to [`ShellApi::call`] (the same table the desktop's
//! Tauri commands call), and the answer encoded. Routes:
//!
//! - `GET /v1/health` -> `{ok: true, value: {status: "ok", seq}}`.
//! - `POST /v1/call` `{cmd, args}` -> `{ok: true, value}` or `{ok: false, code, error}` (the status from [`crate::http::status_of`]).
//! - `GET /v1/ws[?since=<seq>]` -> a WebSocket ([`crate::ws`]): calls `{id, cmd, args}` -> `{id, ok, value}` / `{id, ok: false, code,
//!   error}`, events `{event, seq, payload}`.
//! - PAIR-2: `POST /v1/peer/pair` and `GET /v1/peer` (a paired computer: [`crate::peer`]).
//! - WEB-6: `POST /v1/upload` and `GET /v1/files/<path>` ([`crate::files`]).
//! - `GET` / `HEAD` anything else -> a static file under `web.root` (the shell bundle, WEB-4).
//! - WEB-5: app pages, on an app host `<app>--<uid>.<host>` or under `/apps/<uid>/<app>/` ([`crate::apps`]).
//!
//! - WEB-3: the sign-in routes (`/v1/login`, `/v1/logout`, `/v1/session`, `/v1/lock`, `/v1/unlock`, `/v1/setup`,
//!   `/v1/auth/<provider>/start|callback`): [`crate::signin`].
//!
//! Who calls. Every gateway call is [`Transport::Remote`] (doc 3.1), on label `main`.
//! - **Sign-in required** (login on, or a first-run setup waiting): a call runs as the person of its session (the cookie),
//!   resolved from the registry again on every call, so a role change applies at once and a removed person's calls end. A POST
//!   also needs an allowed `Origin` and the session's CSRF header; the socket upgrade needs an allowed `Origin` (the cookie alone
//!   is never enough). A locked session's calls answer `locked`. The host's own one-session lock does not apply: a server has no
//!   screen of its own, each browser session has its lock.
//! - **Login off** (only on loopback, [`crate::settings::check_listen`]): every call runs as the principal the core signed in at
//!   start, as the desktop does.
//!
//! Every request, static files included, must name an allowed `Host` (the loopback names or `web.allowedHosts`: a DNS-rebinding
//! page names its own) and, if it carries an `Origin`, the same one (a page of another site is refused; a WebSocket has no CORS).

use crate::http::{self, Body, ReadError, Reply, Request};
use crate::limiter::{Limiter, Rules};
use crate::sessions::{Limits, Sessions};
use crate::settings::{check_listen, WebSettings};
use crate::signin::{self, RedirectSignIn};
use battalion_host::shell::{access, ShellApi, ShellCtx, ShellError};
use battalion_host::Transport;
use serde_json::{json, Value};
use std::cell::Cell;
use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

/// What every connection shares.
pub(crate) struct Shared {
    pub shell: Arc<ShellApi>,
    pub settings: WebSettings,
    /// Sign-in required (login on, or a first-run setup waiting), decided at start; it never turns off while serving.
    gate: bool,
    /// `web.root` resolved (absolute), when set.
    pub root: Option<PathBuf>,
    active: AtomicUsize,
    pub sessions: Sessions,
    pub limiter: Limiter,
    pub conns: Conns,
    /// `web.publicOrigins` as it is now (the first-run setup adds the first one).
    origins: RwLock<Vec<String>>,
    pub setup_lock: Mutex<()>,
    pub redirects: Vec<Arc<dyn RedirectSignIn>>,
    /// The redirect sign-ins under way: (state, provider, started at).
    states: Mutex<Vec<(String, String, u64)>>,
    /// SRV-WORKER-1: the process-part proxy's tokens ([`crate::procproxy`]).
    pub proc_tokens: crate::procproxy::Tokens,
}

impl Shared {
    pub fn gate(&self) -> bool {
        self.gate
    }

    pub fn setup_pending(&self) -> bool {
        crate::firstrun::pending(&self.shell.core.paths)
    }

    pub fn origins(&self) -> Vec<String> {
        self.origins.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Record `origin` in `web.publicOrigins` (now and in os.json).
    pub fn add_origin(&self, origin: &str) -> Result<(), String> {
        let list = {
            let mut o = self.origins.write().unwrap_or_else(|p| p.into_inner());
            if !o.iter().any(|x| x.eq_ignore_ascii_case(origin)) {
                o.push(origin.to_string());
            }
            o.clone()
        };
        let file = self.shell.core.paths.os_json();
        let mut doc: Value = battalion_host::store::read_json(&file).map_err(|e| e.to_string())?.unwrap_or_else(|| json!({}));
        let root = doc.as_object_mut().ok_or("os.json is not an object")?;
        let web = root.entry("web").or_insert_with(|| json!({}));
        let web = web.as_object_mut().ok_or("os.json web is not an object")?;
        web.insert("publicOrigins".into(), json!(list));
        battalion_host::store::write_json(&file, &doc).map_err(|e| e.to_string())
    }

    pub fn add_state(&self, state: &str, provider: &str, now: u64) {
        let mut st = self.states.lock().unwrap_or_else(|p| p.into_inner());
        st.retain(|(_, _, at)| now.saturating_sub(*at) < self.settings.auth_state_ms);
        while st.len() >= self.settings.login_track_max.max(1) {
            st.remove(0);
        }
        st.push((state.to_string(), provider.to_string(), now));
    }

    /// Use redirect state `state` of `provider` (once, within `web.authStateMs`).
    pub fn take_state(&self, state: &str, provider: &str, now: u64) -> bool {
        let mut st = self.states.lock().unwrap_or_else(|p| p.into_inner());
        let Some(i) = st.iter().position(|(s, p, _)| crate::sessions::same(s.as_bytes(), state.as_bytes()) && p == provider) else { return false };
        let (_, _, at) = st.remove(i);
        now.saturating_sub(at) < self.settings.auth_state_ms
    }
}

/// The open sockets of signed-in sessions, so a sign-out or a removed person closes them.
#[derive(Default)]
pub(crate) struct Conns {
    next: AtomicU64,
    list: Mutex<Vec<Open>>,
}

/// One open socket: its id, its session's hash, its person, the flag that tells it to close.
struct Open {
    id: u64,
    hash: String,
    uid: String,
    close: Arc<AtomicBool>,
}

impl Conns {
    /// A socket of session `hash` (person `uid`): its id and the flag that tells it to close.
    pub fn register(&self, hash: &str, uid: &str) -> (u64, Arc<AtomicBool>) {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let flag = Arc::new(AtomicBool::new(false));
        self.list.lock().unwrap_or_else(|p| p.into_inner()).push(Open { id, hash: hash.to_string(), uid: uid.to_string(), close: flag.clone() });
        (id, flag)
    }
    pub fn unregister(&self, id: u64) {
        self.list.lock().unwrap_or_else(|p| p.into_inner()).retain(|o| o.id != id);
    }
    /// WEB-7: how many sockets are open.
    pub fn len(&self) -> usize {
        self.list.lock().unwrap_or_else(|p| p.into_inner()).len()
    }
    pub fn close_hash(&self, hash: &str) {
        self.list.lock().unwrap_or_else(|p| p.into_inner()).iter().filter(|o| o.hash == hash).for_each(|o| o.close.store(true, Ordering::SeqCst));
    }
    pub fn close_user(&self, uid: &str) {
        self.list.lock().unwrap_or_else(|p| p.into_inner()).iter().filter(|o| o.uid == uid).for_each(|o| o.close.store(true, Ordering::SeqCst));
    }
    /// UNIFY-WEB-1: the gateway stops: every socket closes (turning browser access off ends the open tabs, never leaves them on).
    pub fn close_all(&self) {
        self.list.lock().unwrap_or_else(|p| p.into_inner()).iter().for_each(|o| o.close.store(true, Ordering::SeqCst));
    }
}

/// Who a socket speaks for.
#[derive(Clone)]
pub(crate) enum Who {
    /// Login off: the principal the core signed in at start.
    Start,
    /// A signed-in session (its hash; the socket never holds the id).
    Session { hash: String, uid: String, close: Arc<AtomicBool> },
}

/// What a gateway is started with besides the shell and the settings.
#[derive(Default)]
pub struct Options {
    /// Sign-in required. [`Gateway::start`] sets it from login and a waiting first-run setup.
    pub sign_in: bool,
    /// Redirect sign-ins, by id (none ship: the password provider signs in with `/v1/login`).
    pub redirects: Vec<Arc<dyn RedirectSignIn>>,
}

/// A running gateway. Dropping it stops accepting (open WebSockets end with their peer).
pub struct Gateway {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    clock: Arc<std::sync::atomic::AtomicU64>,
    /// UNIFY-WEB-1: what the connections share, so a stop closes their sockets.
    shared: Arc<Shared>,
}

impl Gateway {
    /// Listen on `settings.listen` and serve `shell`. Refused (`InvalidInput`) when the address is not loopback and login is off.
    /// `home`: what a relative `web.root` is under.
    /// WEB-3: a first-run setup waiting ([`crate::firstrun`]) requires sign-in as login on does.
    pub fn start(shell: Arc<ShellApi>, settings: WebSettings, login_on: bool) -> io::Result<Gateway> {
        let sign_in = login_on || crate::firstrun::pending(&shell.core.paths);
        Gateway::start_with(shell, settings, Options { sign_in, ..Options::default() })
    }

    /// [`Gateway::start`] with the options given.
    pub fn start_with(shell: Arc<ShellApi>, settings: WebSettings, opts: Options) -> io::Result<Gateway> {
        Gateway::start_on(shell, settings, opts, false)
    }

    /// UNIFY-WEB-1: [`Gateway::start_with`] inside a host that has a screen of its own (the desktop's "Browser access"). The host's
    /// one-session lock is then that screen's and stays as it is: a server clears it at start (it has no screen, each browser
    /// session has its own lock), which inside the desktop would open a locked screen. While the screen is locked, the shell's
    /// commands answer `locked` to every caller, browsers included: no lock bypass.
    pub fn start_in_host(shell: Arc<ShellApi>, settings: WebSettings, opts: Options) -> io::Result<Gateway> {
        Gateway::start_on(shell, settings, opts, true)
    }

    fn start_on(shell: Arc<ShellApi>, settings: WebSettings, opts: Options, host_screen: bool) -> io::Result<Gateway> {
        let gate = opts.sign_in;
        let want = check_listen(&settings.listen, gate).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let listener = TcpListener::bind(want)?;
        let addr = listener.local_addr()?;
        let root = (!settings.root.trim().is_empty()).then(|| {
            let r = PathBuf::from(settings.root.trim());
            let r = shell.core.paths.resolve(r);
            r.canonicalize().unwrap_or(r)
        });
        if gate && !host_screen {
            // Each browser session has its own lock; the host's one-session lock (set at a login-on start) is for a screen.
            access::set_shell_locked(false);
        }
        if gate {
            battalion_host::auth::warm_uniform();
        }
        let sessions = Sessions::open(Some(shell.core.paths.state_dir().join("web-sessions.json")), Limits::of(&settings));
        let limiter = Limiter::new(Rules::of(&settings));
        let origins = RwLock::new(settings.public_origins.clone());
        let clock = sessions.skew();
        let shared = Arc::new(Shared {
            shell,
            settings,
            gate,
            root,
            active: AtomicUsize::new(0),
            sessions,
            limiter,
            conns: Conns::default(),
            origins,
            setup_lock: Mutex::new(()),
            redirects: opts.redirects,
            states: Mutex::new(Vec::new()),
            proc_tokens: Default::default(),
        });
        shared.shell.telemetry().set_source(Arc::new(GatewaySource(Arc::downgrade(&shared))));
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        let conns = shared.clone();
        let thread = std::thread::Builder::new().name("bos-gateway".into()).spawn(move || accept(listener, conns, st))?;
        Ok(Gateway { addr, stop, thread: Some(thread), clock, shared })
    }

    /// The address it listens on (the port chosen when `web.listen` named port 0).
    /// Move this gateway's session clock forward by `ms` (tests: idle time without sleeping).
    pub fn advance_clock(&self, ms: u64) {
        self.clock.fetch_add(ms, std::sync::atomic::Ordering::Relaxed);
    }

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
        self.shared.conns.close_all();
        // PAIR-2: and the paired computers' sockets it accepted (the pairings stay; their dialers retry).
        self.shared.shell.core.peer_links.close_accepted();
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
    let _metered = Metered { shared: shared.clone(), class: route_class(&req.method, &req.path), start: Instant::now() };
    let head_only = req.method == "HEAD";
    // SRV-WORKER-1: a page's own process part (`/_bos/proc/<token>/...` on its app host or sandbox path), forwarded there.
    match crate::procproxy::route(&mut stream, &req, &shared) {
        Some(crate::procproxy::Outcome::Reply(r)) => return finish(&mut stream, r, head_only),
        Some(crate::procproxy::Outcome::Relayed) => return,
        None => {}
    }
    // WEB-5: an app host (`<app>--<uid>.<host>`) or a sandbox page (`/apps/...`) is answered before the shell's routes: it
    // serves an app's files only, and never reads the session cookie.
    if let Some(r) = crate::apps::app_host_route(&req, &shared).or_else(|| crate::apps::sandbox_route(&req, &shared)) {
        return finish(&mut stream, r, head_only);
    }
    if let Err(r) = check_caller(&req, s) {
        return finish(&mut stream, r, head_only);
    }
    let ip = signin::client_ip(&req, stream.peer_addr().ok().map(|a| a.ip()), &shared);
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1/health") => finish(&mut stream, Reply::json(http::OK, &json!({"ok": true, "value": {"status": "ok", "seq": shared.shell.events().seq()}})), false),
        ("POST", "/v1/call") => {
            let r = call_route(&mut stream, &req, &shared);
            finish(&mut stream, r, false)
        }
        ("GET", "/v1/ws") => ws_route(stream, req, &shared),
        // PAIR-2: a paired computer's routes (bearer, never a session; any Origin refused): crate::peer.
        ("GET", "/v1/peer") => crate::peer::link(stream, req, &shared),
        ("POST", "/v1/peer/pair") => {
            let r = match read_json(&mut stream, &req, &shared) {
                Ok(body) => crate::peer::pair(&req, &body, &shared),
                Err(r) => r,
            };
            finish(&mut stream, r, false)
        }
        ("GET", "/v1/metrics") => finish(&mut stream, metrics_route(&req, &shared), false),
        ("POST", "/v1/upload") => {
            let r = crate::files::upload(&mut stream, &req, &shared);
            finish(&mut stream, r, false)
        }
        ("GET" | "HEAD", p) if p == "/v1/files" || p.starts_with("/v1/files/") => {
            let r = crate::files::download(&req, &shared);
            finish(&mut stream, r, head_only)
        }
        ("GET", "/v1/session") => finish(&mut stream, signin::session(&req, &shared), false),
        ("POST", "/v1/logout") => finish(&mut stream, signin::logout(&req, &shared), false),
        ("POST", "/v1/lock") => finish(&mut stream, signin::lock(&req, &shared), false),
        ("POST", route @ ("/v1/login" | "/v1/unlock" | "/v1/setup")) => {
            let r = match read_json(&mut stream, &req, &shared) {
                Ok(body) => match route {
                    "/v1/login" => signin::login(&req, &body, &ip, &shared),
                    "/v1/unlock" => signin::unlock(&req, &body, &ip, &shared),
                    _ => signin::setup(&req, &body, &ip, &shared),
                },
                Err(r) => r,
            };
            finish(&mut stream, r, false)
        }
        ("GET", p) if p.starts_with("/v1/auth/") => {
            let mut parts = p["/v1/auth/".len()..].split('/');
            let r = match (parts.next(), parts.next(), parts.next()) {
                (Some(id), Some(step), None) if !id.is_empty() => signin::redirect_route(&req, id, step, &shared),
                _ => Reply::error("not_found", format!("{p} is not a route")),
            };
            finish(&mut stream, r, false)
        }
        (_, p) if p == "/v1" || p.starts_with("/v1/") => {
            let known = matches!(p, "/v1/health" | "/v1/call" | "/v1/ws" | "/v1/peer" | "/v1/peer/pair" | "/v1/metrics" | "/v1/upload" | "/v1/files" | "/v1/session" | "/v1/login" | "/v1/logout" | "/v1/lock" | "/v1/unlock" | "/v1/setup");
            let r = if known { Reply::error("method_not_allowed", format!("{} is not served on {p}", req.method)) } else { Reply::error("not_found", format!("{p} is not a route")) };
            finish(&mut stream, r, head_only)
        }
        ("GET" | "HEAD", p) => {
            let mut r = static_file(&shared, p);
            if p == "/favicon.ico" && r.status == http::status_of("not_found") {
                r = crate::apps::favicon();
            }
            finish(&mut stream, r, head_only)
        }
        _ => finish(&mut stream, Reply::error("method_not_allowed", format!("{} is not served", req.method)), false),
    }
}

thread_local! {
    /// WEB-7: the status and body length of the answer this connection's thread sent last (a connection is one thread).
    static SENT: Cell<(u16, u64)> = const { Cell::new((0, 0)) };
}

/// WEB-7: times one connection into the telemetry when it ends, by route CLASS (never the path, the query or the address).
struct Metered {
    shared: Arc<Shared>,
    class: &'static str,
    start: Instant,
}
impl Drop for Metered {
    fn drop(&mut self) {
        let (status, bytes) = SENT.with(Cell::get);
        // A socket lives as long as its person stays: it counts as opened, with no duration.
        let ms = if self.class == "ws" || self.class == "peer" { 0 } else { u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX) };
        let code = (status >= http::status_of("bad_request")).then(|| format!("http_{status}"));
        self.shared.shell.telemetry().record_route(self.class, ms, bytes, code.as_deref());
    }
}

/// The class of a request, for the telemetry: a fixed set of names.
fn route_class(method: &str, path: &str) -> &'static str {
    match (method, path) {
        (_, "/v1/call") => "call",
        (_, "/v1/ws") => "ws",
        (_, "/v1/peer" | "/v1/peer/pair") => "peer",
        (_, "/v1/upload") => "upload",
        (_, p) if p == "/v1/files" || p.starts_with("/v1/files/") => "download",
        (_, "/v1/health") => "health",
        (_, "/v1/metrics") => "metrics",
        (_, "/v1/session" | "/v1/login" | "/v1/logout" | "/v1/lock" | "/v1/unlock" | "/v1/setup") => "signin",
        (_, p) if p.starts_with("/v1/auth/") => "signin",
        (_, p) if p.contains("/_bos/proc/") => "proc",
        (_, p) if p.starts_with("/apps/") => "app",
        (_, p) if p == "/v1" || p.starts_with("/v1/") => "other",
        _ => "static",
    }
}

/// WEB-7: what the sampler asks the gateway: the app processes of the core and the counts of people and sockets.
struct GatewaySource(std::sync::Weak<Shared>);
impl battalion_host::telemetry::Source for GatewaySource {
    fn procs(&self) -> Vec<battalion_host::telemetry::ProcRef> {
        let Some(s) = self.0.upgrade() else { return Vec::new() };
        s.shell.core.sups.running().into_iter().map(|(u, app, pid, restarts)| battalion_host::telemetry::ProcRef { user: u.as_str().to_string(), app, pid, restarts }).collect()
    }
    fn people(&self) -> battalion_host::telemetry::People {
        let Some(s) = self.0.upgrade() else { return Default::default() };
        let window = s.shell.telemetry().settings().active_ms;
        let (live, active) = s.sessions.counts(s.sessions.now(), window);
        let n = |v: usize| u32::try_from(v).unwrap_or(u32::MAX);
        battalion_host::telemetry::People { sessions: n(live), active: n(active), sockets: n(s.conns.len()) }
    }
}

/// `GET /v1/metrics`: the Prometheus text, when `telemetry.prometheus` is on and the caller may read telemetry (a signed-in
/// person who holds `os.telemetry.read`; with login off, the start's person).
fn metrics_route(req: &Request, shared: &Shared) -> Reply {
    let t = shared.shell.telemetry();
    if !t.settings().prometheus {
        return Reply::error("not_found", "/v1/metrics is not a route");
    }
    let who = if shared.gate {
        match signin::signed(req, shared) {
            Ok(s) => s.who,
            Err(r) => return r,
        }
    } else {
        shared.shell.core.principal()
    };
    if !who.holds("os.telemetry.read") {
        return Reply::error("denied", "reading /v1/metrics needs the right os.telemetry.read");
    }
    Reply { status: http::OK, content_type: "text/plain; version=0.0.4", body: Body::Bytes(t.prometheus().into_bytes()), headers: Vec::new() }
}

fn finish(stream: &mut TcpStream, r: Reply, head_only: bool) {
    let len = match &r.body {
        Body::Bytes(b) => b.len() as u64,
        Body::File(_, n) | Body::Stream(_, n) => *n,
    };
    SENT.with(|s| s.set((r.status, len)));
    let _ = r.write(stream, head_only);
}

/// `GET /v1/ws`: login off, the start's principal; sign-in required, a session (the cookie) from an allowed origin.
fn ws_route(mut stream: TcpStream, req: Request, shared: &Arc<Shared>) {
    if !shared.gate {
        return crate::ws::upgrade(stream, req, shared.clone(), Who::Start);
    }
    let s = match signin::signed(&req, shared) {
        Ok(s) => s,
        Err(r) => return finish(&mut stream, r, false),
    };
    if let Err(r) = signin::origin_allowed(&req, shared) {
        return finish(&mut stream, r, false);
    }
    let (id, close) = shared.conns.register(&s.row.hash, &s.row.uid);
    crate::ws::upgrade(stream, req, shared.clone(), Who::Session { hash: s.row.hash.clone(), uid: s.row.uid.clone(), close });
    shared.conns.unregister(id);
}

/// A JSON body (`application/json`: a cross-site form cannot send one without a CORS preflight).
fn read_json(stream: &mut TcpStream, req: &Request, shared: &Shared) -> Result<Value, Reply> {
    if !req.header("content-type").is_some_and(|c| c.to_ascii_lowercase().starts_with("application/json")) {
        return Err(Reply::error("unsupported_media_type", "send the body as application/json"));
    }
    let body = match http::read_body(stream, req, &shared.settings) {
        Ok(b) => b,
        Err(ReadError::Answer(r)) => return Err(r),
        Err(ReadError::Gone) => return Err(Reply::error("bad_request", "the body ended early")),
    };
    serde_json::from_slice(&body).map_err(|_| Reply::error("bad_request", "the body is not JSON"))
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

/// A call's context on label `main`, over [`Transport::Remote`], for `principal`.
fn ctx_of(principal: battalion_host::Principal) -> ShellCtx {
    ShellCtx { principal, label: access::MAIN.to_string(), transport: Transport::Remote }
}

/// Why a socket's call is not run: the answer, and whether the socket then closes (the session ended).
pub(crate) struct NotRun {
    pub error: ShellError,
    pub close: bool,
}

/// The context of a call on a socket that speaks for `who`, checked now: the session still alive (counted as a request), not
/// locked, its person still in the registry (else their sessions end).
pub(crate) fn socket_ctx(shared: &Shared, who: &Who) -> Result<ShellCtx, NotRun> {
    let Who::Session { hash, .. } = who else { return Ok(ctx_of(shared.shell.core.principal())) };
    let ended = || NotRun { error: ShellError::new("sign_in", "the session ended; sign in again"), close: true };
    let row = shared.sessions.touch_hash(hash, shared.sessions.now()).ok_or_else(ended)?;
    let Some(p) = signin::resolve(shared, &row) else {
        signin::end_user(shared, &row.uid);
        return Err(ended());
    };
    if row.locked {
        return Err(NotRun { error: ShellError::new("locked", "the session is locked; unlock it with the password (POST /v1/unlock)"), close: false });
    }
    Ok(ctx_of(p))
}

/// Run one call through the shell table. A body that panics answers `failed`, never its panic text. WEB-APPS-1: so is
/// `os_open_app_window` ([`crate::apps::open`]: the browser's shell has no native window to raise). WEB-5: `os_app_page` is the
/// gateway's own (only it knows the host the browser reached it by, `site`): [`crate::apps::page`]. UNIFY-4: so is `os_lock`
/// (`session`: the hash of the calling browser session): a browser session locks itself, the same state as `POST /v1/lock`, and
/// drops to its sign-in page; the host's own one-session lock is for a screen (doc 2.1 #9).
pub(crate) fn run_call(shared: &Shared, ctx: &ShellCtx, site: &crate::apps::Site, session: Option<&str>, cmd: &str, args: Value) -> Result<Value, ShellError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if cmd == "os_app_page" {
            crate::apps::page(shared, ctx, site, &args)
        } else if cmd == "os_open_app_window" {
            crate::apps::open(shared, ctx, &args)
        } else if cmd == "os_app_status" || cmd == "os_start_app" {
            // SRV-WORKER-1: the process part's loopback url (both answer an app status) becomes the proxied url on the app's own
            // page origin.
            shared.shell.call(ctx, cmd, args).map(|v| crate::procproxy::status(shared, ctx, site, session, v))
        } else if cmd == "os_remove_app" || cmd == "os_armory_remove" {
            // The removed app's proxy tokens go with it (its worker was stopped by the shell before the files went).
            let app = args.get("id").and_then(|v| v.as_str()).map(str::to_string);
            let r = shared.shell.call(ctx, cmd, args);
            if let (Ok(_), Some(app)) = (&r, app) {
                shared.proc_tokens.drop_app(&app);
            }
            r
        } else if cmd == "os_lock" {
            lock_session(shared, session)
        } else if cmd == "os_login_status" && session.is_some() {
            // WEB-FIX-11: the host's `locked` is its one-session screen lock (set at every login-on start, never opened by a
            // browser), so over the gateway it said `true` to a session that was not locked. A browser's lock is its session's;
            // a locked session never gets here (its calls answer `locked`), so the caller's session is open.
            shared.shell.call(ctx, cmd, args).map(|mut v| {
                v["locked"] = json!(false);
                v
            })
        } else {
            shared.shell.call(ctx, cmd, args)
        }
    }))
    .unwrap_or_else(|_| Err(ShellError::new("failed", format!("'{cmd}' failed inside the OS"))))
}

/// UNIFY-4: `os_lock` over the gateway: the calling session is locked (its calls answer `locked` until `POST /v1/unlock`). With
/// login off there is no session and nothing could unlock it, so it is refused, as the desktop refuses a lock with login off.
fn lock_session(shared: &Shared, session: Option<&str>) -> Result<Value, ShellError> {
    match session {
        Some(hash) => {
            shared.sessions.set_locked(hash, true);
            Ok(json!({"locked": true}))
        }
        None => Err(ShellError::new("not_available", "login is off on this server: a lock nobody could open is refused")),
    }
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

fn call_route(stream: &mut TcpStream, req: &Request, shared: &Shared) -> Reply {
    let (ctx, session) = if shared.gate {
        // Signed in, an allowed origin, the CSRF token; then the lock.
        let s = match signin::signed_post(req, shared) {
            Ok(s) => s,
            Err(r) => return r,
        };
        if s.row.locked {
            return Reply::error("locked", "the session is locked; unlock it with the password (POST /v1/unlock)");
        }
        (ctx_of(s.who), Some(s.row.hash))
    } else {
        (ctx_of(shared.shell.core.principal()), None)
    };
    let v = match read_json(stream, req, shared) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let (cmd, args) = match parse_call(&v) {
        Ok(c) => c,
        Err(e) => return Reply::error(&e.code, e.message),
    };
    let out = run_call(shared, &ctx, &crate::apps::Site::of(req), session.as_deref(), &cmd, args);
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
        Ok((f, len)) => Reply { status: http::OK, content_type: http::content_type(&file), body: Body::File(f, len), headers: Vec::new() },
        Err(_) => not_found(),
    }
}

/// `%XX` decoding of a path; `None` when a sequence is broken or the bytes are not UTF-8.
pub(crate) fn percent_decode(s: &str) -> Option<String> {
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
