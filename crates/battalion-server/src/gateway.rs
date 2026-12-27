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
    /// REMOTE-APPS-1: the one-time tickets of app addresses not used yet ([`crate::apphost`]).
    pub app_enters: crate::apphost::Enters,
    /// PROC-CALL-1: what each person has open through that proxy.
    pub proc_open: crate::procproxy::Open,
    /// SEC-REVIEW-2: each person's files and shell calls under way ([`speaks_for`]).
    req_open: crate::procproxy::Open,
    /// SEC-REVIEW-2: each address' requests that are unfinished before anyone signed in (`web.unsignedMaxPerAddress`).
    unsigned: crate::procproxy::Open,
    /// SWITCH-2: the key this gateway's own desktop tunnel marks its requests with ([`crate::tunnel::tunneled`]): random, made at
    /// start, never leaves this process.
    pub tunnel_key: String,
    /// REVIEW-NEXT-1 B6: the page's files named by their content, compressed once: path under `web.root` -> bytes. As many as the
    /// build has.
    packed: Mutex<std::collections::HashMap<String, Arc<Vec<u8>>>>,
}

impl Shared {
    pub fn gate(&self) -> bool {
        self.gate
    }

    /// Lock or unlock the session of `hash`: its calls, and what it has open ([`Registered::held`]).
    pub fn set_locked(&self, hash: &str, locked: bool) {
        self.sessions.set_locked(hash, locked);
        self.settle(hash);
    }

    /// What session `hash` has open is held exactly while the session is locked, whoever locks, unlocks or opens at the same moment.
    fn settle(&self, hash: &str) {
        self.conns.hold(hash, || self.sessions.peek_hash(hash, self.sessions.now()).is_some_and(|r| r.locked));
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

/// The open connections that speak for a person: the shell's sockets, the shell's calls and the files under way
/// ([`speaks_for`]), and what the gateway relays for them (an app's calls and sockets, [`crate::procproxy`]; a paired computer's
/// desktop, [`crate::tunnel`]). A sign-out, a session that ended or a removed person closes theirs; nobody else's. A lock holds
/// them.
#[derive(Default)]
pub(crate) struct Conns {
    next: AtomicU64,
    list: Mutex<Vec<Open>>,
}

/// One open connection: its id, its session's hash (`None` with login off), its person, the flag that tells it to close.
struct Open {
    id: u64,
    hash: Option<String>,
    uid: String,
    /// A shell socket (`/v1/ws`), which closes itself when told; else a relayed connection.
    shell: bool,
    /// A relayed connection's browser side, cut the moment it is told to close.
    client: Option<TcpStream>,
    close: Arc<AtomicBool>,
    held: Arc<AtomicBool>,
}

/// A registered connection; forgotten when dropped.
pub(crate) struct Registered<'a> {
    conns: &'a Conns,
    id: u64,
    /// Its session is over: it ends.
    pub close: Arc<AtomicBool>,
    /// SESSION-END-2: its session is locked: it stays open and nothing passes to or from the browser until the unlock (docs/commands.md
    /// "A locked session's connections wait").
    pub held: Arc<AtomicBool>,
    /// SEC-REVIEW-2: its place in the person's share, given back with it.
    _place: Option<crate::procproxy::Held<'a>>,
}

impl Registered<'_> {
    /// What a writer to this connection's browser looks at, every `poll`.
    pub fn gate(&self, s: &WebSettings) -> Gate {
        Gate { close: self.close.clone(), held: self.held.clone(), poll: Duration::from_millis(s.poll_ms.max(1)) }
    }
}

/// SESSION-END-2: may something pass on a connection now?
#[derive(Clone, Default)]
pub(crate) struct Gate {
    pub close: Arc<AtomicBool>,
    pub held: Arc<AtomicBool>,
    pub poll: Duration,
}

impl Gate {
    /// False while the session is locked; an error when it is over.
    pub fn open(&self) -> io::Result<bool> {
        if self.close.load(Ordering::SeqCst) {
            return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "the session ended"));
        }
        Ok(!self.held.load(Ordering::SeqCst))
    }
    /// Waits while the session is locked; an error when it is over.
    fn pass(&self) -> io::Result<()> {
        while !self.open()? {
            std::thread::sleep(self.poll);
        }
        Ok(())
    }
}

/// A browser connection that is written to (or a body read from it) only while its [`Gate`] lets it. A body is read while locked too:
/// it belongs to a request made before.
pub(crate) struct Gated<'a, T>(pub T, pub &'a Gate);

impl<T: io::Write> io::Write for Gated<'_, T> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.1.pass()?;
        self.0.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl<T: io::Read> io::Read for Gated<'_, T> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        // Looked at after the read: on Windows one that waits still gets what comes after the sign-out shut the connection.
        let n = self.0.read(b)?;
        self.1.open().map(|_| n)
    }
}
impl Drop for Registered<'_> {
    fn drop(&mut self) {
        self.conns.lock().retain(|o| o.id != self.id);
    }
}

impl Conns {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Open>> {
        self.list.lock().unwrap_or_else(|p| p.into_inner())
    }
    fn add(&self, list: &mut Vec<Open>, hash: Option<&str>, uid: &str, shell: bool, client: Option<TcpStream>) -> Registered<'_> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (close, held): (Arc<AtomicBool>, Arc<AtomicBool>) = Default::default();
        list.push(Open { id, hash: hash.map(String::from), uid: uid.to_string(), shell, client, close: close.clone(), held: held.clone() });
        Registered { conns: self, id, close, held, _place: None }
    }
    /// SESSION-END-2: hold, or let go, what session `hash` has open. `locked` is asked under the list's lock, so the last one to come
    /// here sees the last lock or unlock.
    fn hold(&self, hash: &str, locked: impl Fn() -> bool) {
        let list = self.lock();
        let held = locked();
        for o in list.iter().filter(|o| o.hash.as_deref() == Some(hash)) {
            o.held.store(held, Ordering::SeqCst);
        }
    }
    /// A shell socket of session `hash` (person `uid`), or None when that person has `max` open, over all their sessions.
    pub fn shell(&self, hash: &str, uid: &str, max: usize) -> Option<Registered<'_>> {
        let mut list = self.lock();
        if list.iter().filter(|o| o.shell && o.uid == uid).count() >= max {
            return None;
        }
        Some(self.add(&mut list, Some(hash), uid, true, None))
    }
    /// A relayed connection of `uid` (session `hash`) whose browser side is `client`. Registered before the session is checked:
    /// a sign-out then either is seen by that check or closes this.
    pub fn relay(&self, hash: Option<&str>, uid: &str, client: &TcpStream) -> io::Result<Registered<'_>> {
        let client = client.try_clone()?;
        Ok(self.add(&mut self.lock(), hash, uid, false, Some(client)))
    }
    /// WEB-7: how many shell sockets are open.
    pub fn len(&self) -> usize {
        self.lock().iter().filter(|o| o.shell).count()
    }
    fn close_where(&self, which: impl Fn(&Open) -> bool) {
        for o in self.lock().iter().filter(|o| which(o)) {
            o.close.store(true, Ordering::SeqCst);
            if let Some(c) = &o.client {
                let _ = c.shutdown(std::net::Shutdown::Both);
            }
        }
    }
    pub fn close_hash(&self, hash: &str) {
        self.close_where(|o| o.hash.as_deref() == Some(hash));
    }
    pub fn close_user(&self, uid: &str) {
        self.close_where(|o| o.uid == uid);
    }
    /// UNIFY-WEB-1: the gateway stops: every connection closes (turning browser access off ends the open tabs, never leaves them on).
    pub fn close_all(&self) {
        self.close_where(|_| true);
    }
    /// The sessions that have a connection open.
    fn sessions(&self) -> std::collections::HashSet<String> {
        self.lock().iter().filter_map(|o| o.hash.clone()).collect()
    }
}

/// SESSION-END-2: `stream` speaks for the session of `row`, just signed in by its request: a sign-out cuts it, a lock holds it. Refused
/// when that session ended meanwhile, and (SEC-REVIEW-2) when the person has as many of these open as one may.
pub(crate) fn speaks_for<'a>(shared: &'a Shared, row: &crate::sessions::Row, stream: &TcpStream) -> Result<Registered<'a>, Reply> {
    let place = shared.req_open.take(&row.uid, shared.settings.requests_per_person());
    let place = place.ok_or_else(|| Reply::error("busy", "Too many uploads and downloads are going at once. Wait for one to finish, then try again."))?;
    let mut open = shared.conns.relay(Some(&row.hash), &row.uid, stream).map_err(|e| Reply::error("io", e.to_string()))?;
    open._place = Some(place);
    shared.sessions.peek_hash(&row.hash, shared.sessions.now()).ok_or_else(|| Reply::error("sign_in", "the session ended; sign in again"))?;
    shared.settle(&row.hash);
    Ok(open)
}

/// SESSION-END-2: the desktops of paired computers that were opened in a session of this gateway that is over: those computers are
/// told, now or at the next contact.
pub(crate) fn end_openings(shared: &Shared) {
    let over: Vec<String> = shared.shell.core.peers.openings.sessions().into_iter().filter(|h| !signin::session_lives(shared, h)).collect();
    if !over.is_empty() {
        shared.shell.end_openings(|o| o.session.as_ref().is_some_and(|h| over.contains(h)));
    }
}

/// Every `every`: a session that ended (its time, the cap), or whose person was removed, has its connections closed, whoever
/// noticed or nobody; what it opened on paired computers ends there ([`end_openings`]); and one a paired computer opened here ends
/// when that computer may no longer, also when nothing of it is open. Ends with the gateway.
fn revalidate(shared: std::sync::Weak<Shared>, every: Duration) {
    loop {
        std::thread::sleep(every);
        let Some(s) = shared.upgrade() else { return };
        end_openings(&s);
        for row in s.sessions.opened() {
            signin::invited(&s, &row);
        }
        for hash in s.conns.sessions() {
            if !signin::session_lives(&s, &hash) {
                s.conns.close_hash(&hash);
            }
        }
    }
}

/// Who a socket speaks for.
#[derive(Clone)]
pub(crate) enum Who {
    /// Login off: the principal the core signed in at start.
    Start,
    /// A signed-in session (its hash; the socket never holds the id).
    Session { hash: String, uid: String, close: Arc<AtomicBool>, held: Arc<AtomicBool> },
}

/// What a gateway is started with besides the shell and the settings.
#[derive(Default)]
pub struct Options {
    /// Sign-in required. [`Gateway::start`] sets it from login and a waiting first-run setup.
    pub sign_in: bool,
    /// Redirect sign-ins, by id (none ship: the password provider signs in with `/v1/login`).
    pub redirects: Vec<Arc<dyn RedirectSignIn>>,
}

/// A running gateway. Dropping it stops accepting and closes the open connections that speak for a person ([`Conns`]).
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
            proc_open: Default::default(),
            req_open: Default::default(),
            unsigned: Default::default(),
            tunnel_key: crate::tunnel::new_key()?,
            app_enters: Default::default(),
            packed: Mutex::default(),
        });
        // SWITCH-2: a paired computer that opens this desktop through the link reaches it here.
        let ends = Arc::downgrade(&shared);
        let on_end = move |peer: &str, ids: &[String]| {
            if let Some(s) = ends.upgrade() {
                signin::end_opened(&s, peer, ids);
            }
        };
        shared.shell.core.peer_links.set_gateway(battalion_host::peertunnel::Gateway { addr, key: shared.tunnel_key.clone() }, Arc::new(on_end));
        shared.shell.telemetry().set_source(Arc::new(GatewaySource(Arc::downgrade(&shared))));
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        let conns = shared.clone();
        let (weak, every) = (Arc::downgrade(&shared), Duration::from_millis(shared.settings.revalidate_ms.max(shared.settings.poll_ms).max(1)));
        std::thread::Builder::new().name("bos-gateway-sessions".into()).spawn(move || revalidate(weak, every))?;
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
        self.shared.shell.core.peer_links.clear_gateway(&self.shared.tunnel_key);
    }
}

fn accept(listener: TcpListener, shared: Arc<Shared>, stop: Arc<AtomicBool>) {
    for conn in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let stream = match conn {
            Ok(s) => s,
            Err(e) => {
                // A failed accept (out of descriptors): wait one poll before the next, never spin.
                battalion_host::oslog::line(format!("web: a new connection was lost before it could be served: {e}"));
                std::thread::sleep(Duration::from_millis(shared.settings.poll_ms));
                continue;
            }
        };
        let shared = shared.clone();
        if let Err(e) = std::thread::Builder::new().name("bos-gateway-conn".into()).spawn(move || connection(stream, shared)) {
            battalion_host::oslog::line(format!("web: a connection was closed unanswered, no thread for it: {e}"));
        }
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
    let wait = Duration::from_millis(s.read_timeout_ms);
    // SEC-REVIEW-2: one address cannot fill the server with requests it never finishes.
    let from = stream.peer_addr().map(|a| a.ip().to_string()).unwrap_or_default();
    let Some(unfinished) = shared.unsigned.take(&from, s.unsigned_per_address()) else {
        finish(&mut stream, too_many_unfinished(), false);
        return http::drain(&mut stream, Duration::from_millis(s.poll_ms));
    };
    // Until the head is read there may be anything after it.
    UNREAD.set(true);
    DRAIN.set(Some(Drain { shared: shared.clone(), from: from.clone(), wait }));
    let req = match http::read_head(&mut stream, s) {
        Ok(r) => r,
        Err(ReadError::Answer(r)) => return finish(&mut stream, r, false),
        Err(ReadError::Gone) => return,
    };
    drop(unfinished);
    let body = req.header("transfer-encoding").is_some() || req.header("content-length").is_some_and(|n| n != "0");
    UNREAD.set(body);
    if n > s.max_connections {
        return finish(&mut stream, Reply::error("busy", "This server is busy: too many connections are open. Try again in a moment."), false);
    }
    let _metered = Metered { shared: shared.clone(), class: route_class(&req.method, &req.path), start: Instant::now() };
    let head_only = req.method == "HEAD";
    // SWITCH-2: a paired computer's desktop served through the link, on its tunnel host `peer-<id>.<host>` (crate::tunnel).
    match crate::tunnel::route(&mut stream, &req, &shared) {
        Some(crate::tunnel::Outcome::Reply(r)) => return finish(&mut stream, r, head_only),
        Some(crate::tunnel::Outcome::Relayed) => {
            if body {
                http::drain(&mut stream, wait);
            }
            return;
        }
        None => {}
    }
    // SRV-WORKER-1: a page's own process part (`/_bos/proc/<token>/...` on its app host or sandbox path), forwarded there.
    match crate::procproxy::route(&mut stream, &req, &shared) {
        Some(crate::procproxy::Outcome::Reply(r)) => return finish(&mut stream, r, head_only),
        Some(crate::procproxy::Outcome::Relayed) => return,
        None => {}
    }
    // WEB-5: an app host (`<app>--<uid>.<host>`) or a sandbox page (`/apps/...`) is answered before the shell's routes: it
    // serves an app's files only, and never reads the session cookie.
    // REMOTE-APPS-1: what is no file of the app is answered by its own program (crate::apphost).
    match crate::apphost::route(&mut stream, &req, &shared) {
        Some(crate::procproxy::Outcome::Reply(r)) => return finish(&mut stream, r, head_only),
        Some(crate::procproxy::Outcome::Relayed) => return,
        None => {}
    }
    if let Some(r) = crate::apps::sandbox_route(&req, &shared) {
        return finish(&mut stream, r, head_only);
    }
    // TUNNEL-APPS-1: from here on the answers are this server's own: no other site frames them.
    let anyone = finish;
    let finish = |stream: &mut TcpStream, r: Reply, head_only: bool| anyone(stream, own_frame(r), head_only);
    if let Err(r) = check_caller(&req, s, crate::tunnel::tunneled(&req, &shared)) {
        return finish(&mut stream, r, head_only);
    }
    let ip = signin::client_ip(&req, stream.peer_addr().ok().map(|a| a.ip()), &shared);
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1/health") => finish(&mut stream, Reply::json(http::OK, &json!({"ok": true, "value": {"status": "ok", "seq": shared.shell.events().seq()}})), false),
        ("POST", "/v1/call") => {
            let (r, open) = call_route(&mut stream, &req, &shared);
            finish_for(&mut stream, own_frame(r), false, open, s)
        }
        ("GET", "/v1/ws") => ws_route(stream, req, &shared),
        // PAIR-2: a paired computer's routes (bearer, never a session; any Origin refused): crate::peer.
        ("GET", "/v1/peer") => crate::peer::link(stream, req, &shared),
        ("POST", "/v1/peer/pair") => {
            let r = match read_unsigned(&mut stream, &req, &ip, &shared) {
                Ok((body, _place)) => crate::peer::pair(&req, &body, &shared),
                Err(r) => r,
            };
            finish(&mut stream, r, false)
        }
        ("GET", "/v1/metrics") => finish(&mut stream, metrics_route(&req, &shared), false),
        ("POST", "/v1/upload") => {
            let (r, open) = crate::files::upload(&mut stream, &req, &shared);
            finish_for(&mut stream, own_frame(r), false, open, s)
        }
        ("GET" | "HEAD", p) if p == "/v1/files" || p.starts_with("/v1/files/") => {
            let (r, open) = crate::files::download(&stream, &req, &shared);
            finish_for(&mut stream, own_frame(r), head_only, open, s)
        }
        ("GET", "/v1/session") => finish(&mut stream, signin::session(&req, &shared), false),
        ("POST", "/v1/logout") => finish(&mut stream, signin::logout(&req, &shared), false),
        ("POST", "/v1/lock") => finish(&mut stream, signin::lock(&req, &shared), false),
        ("POST", route @ ("/v1/login" | "/v1/unlock" | "/v1/setup")) => {
            let r = match read_unsigned(&mut stream, &req, &ip, &shared) {
                Ok((body, _place)) => match route {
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
        // SWITCH-1: a paired computer opens this desktop with a one-time sign-in ticket (crate::signin::desktop_ticket).
        ("GET", "/") if req.query("ticket").is_some() => anyone(&mut stream, signin::desktop_ticket(&req, &ip, &shared), false),
        ("GET" | "HEAD", p) => {
            let mut r = static_file(&shared, p, http::takes_gzip(&req));
            if p == "/favicon.ico" && r.status == http::status_of("not_found") {
                r = crate::apps::favicon();
            }
            if r.content_type.starts_with("text/html") {
                if signin::signed_out_frame(&req, &shared) {
                    return anyone(&mut stream, signin::ticket_page("You are signed out of this computer. Go back and open it again."), head_only);
                }
                r = r.with_header(CSP, signin::framers(&req, &shared));
            }
            finish(&mut stream, r, head_only)
        }
        _ => finish(&mut stream, Reply::error("method_not_allowed", format!("{} is not served", req.method)), false),
    }
}

thread_local! {
    /// WEB-7: the status and body length of the answer this connection's thread sent last (a connection is one thread).
    static SENT: Cell<(u16, u64)> = const { Cell::new((0, 0)) };
    /// TUNNEL-APPS-1: this connection's request may have bytes nobody reads (its body): they are read out after the answer ([`Drain`]).
    static UNREAD: Cell<bool> = const { Cell::new(false) };
    static DRAIN: Cell<Option<Drain>> = const { Cell::new(None) };
}

/// Reading out what is left of a request after its answer ([`http::drain`]), for at most `wait`. SEC-REVIEW-2: it takes one of the
/// sender's places ([`Shared::unsigned`]); with none free the connection just closes.
struct Drain {
    shared: Arc<Shared>,
    from: String,
    wait: Duration,
}

impl Drain {
    fn run(self, stream: &mut TcpStream) {
        if let Some(_place) = self.shared.unsigned.take(&self.from, self.shared.settings.unsigned_per_address()) {
            http::drain(stream, self.wait);
        }
    }
}

const CSP: &str = "Content-Security-Policy";

/// `r`, framed by this server's own pages only, unless it says who may.
fn own_frame(r: Reply) -> Reply {
    if r.headers.iter().any(|(n, _)| *n == CSP) {
        return r;
    }
    r.with_header(CSP, signin::FRAME_SELF.to_string())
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
    finish_gated(stream, r, head_only, None)
}

/// [`finish`] for an answer that speaks for a session (`open`; `None`: login off, or a refusal): a sign-out cuts it, a lock holds it.
fn finish_for(stream: &mut TcpStream, r: Reply, head_only: bool, open: Option<Registered>, s: &WebSettings) {
    finish_gated(stream, r, head_only, open.as_ref().map(|o| o.gate(s)).as_ref())
}

fn finish_gated(stream: &mut TcpStream, r: Reply, head_only: bool, gate: Option<&Gate>) {
    let len = match &r.body {
        Body::Bytes(b) => b.len() as u64,
        Body::File(_, n) | Body::Stream(_, n) => *n,
    };
    SENT.with(|s| s.set((r.status, len)));
    let sent = match gate {
        Some(g) => r.write(&mut Gated(&mut *stream, g), head_only),
        None => r.write(stream, head_only),
    };
    if sent.is_ok() && UNREAD.get() {
        if let Some(d) = DRAIN.take() {
            d.run(stream);
        }
    }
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
    let Some(open) = shared.conns.shell(&s.row.hash, &s.row.uid, shared.settings.ws_per_person()) else {
        return finish(&mut stream, Reply::error("busy", "You have this desktop open in too many tabs. Close one, then try again."), false);
    };
    // Locked already, or while it was registered: it opens and waits.
    shared.settle(&s.row.hash);
    crate::ws::upgrade(stream, req, shared.clone(), Who::Session { hash: s.row.hash.clone(), uid: s.row.uid.clone(), close: open.close.clone(), held: open.held.clone() });
}

fn too_many_unfinished() -> Reply {
    Reply::error("busy", "Too many sign-in requests came from your address at once. Try again in a moment.")
}

/// SEC-REVIEW-2: [`read_json`] of a route anyone may call: a small body, in a bounded time, and only so many at once from address `ip`.
/// The place is held until the answer is made: checking a password costs memory.
fn read_unsigned<'a>(stream: &mut TcpStream, req: &Request, ip: &str, shared: &'a Shared) -> Result<(Value, crate::procproxy::Held<'a>), Reply> {
    let place = shared.unsigned.take(ip, shared.settings.unsigned_per_address()).ok_or_else(too_many_unfinished)?;
    json_of(req, || http::read_unsigned_body(stream, req, &shared.settings)).map(|v| (v, place))
}

/// A JSON body (`application/json`: a cross-site form cannot send one without a CORS preflight).
fn read_json(stream: &mut TcpStream, req: &Request, shared: &Shared) -> Result<Value, Reply> {
    json_of(req, || http::read_body(stream, req, &shared.settings))
}

fn json_of(req: &Request, read: impl FnOnce() -> Result<Vec<u8>, ReadError>) -> Result<Value, Reply> {
    if !req.header("content-type").is_some_and(|c| c.to_ascii_lowercase().starts_with("application/json")) {
        return Err(Reply::error("unsupported_media_type", "send the body as application/json"));
    }
    let body = match read() {
        Ok(b) => b,
        Err(ReadError::Answer(r)) => return Err(r),
        Err(ReadError::Gone) => return Err(Reply::error("bad_request", "the body ended early")),
    };
    serde_json::from_slice(&body).map_err(|_| Reply::error("bad_request", "the body is not JSON"))
}

/// The `Host` must be one this server answers to (a DNS-rebinding page names its own); an `Origin`, if sent, must be this same
/// host (a page of another site may not call the shell, and a WebSocket upgrade has no CORS to stop it).
/// SWITCH-2: `tunneled`, a request this gateway's own desktop tunnel handed it: its `Host` is the near computer's tunnel host.
fn check_caller(req: &Request, s: &WebSettings, tunneled: bool) -> Result<(), Reply> {
    let host = req.header("host").ok_or_else(|| Reply::error("host", "the request names no Host"))?;
    if !tunneled && !host_allowed(host, s) {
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
    if !signin::invited(shared, &row) {
        return Err(ended());
    }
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
            crate::apps::page(shared, ctx, site, session, &args)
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
        } else if cmd == "os_peer_open" {
            // SWITCH-2: only the gateway knows the host the browser reached it by: a computer opened through the link is served
            // on this gateway's tunnel host, and its sign-in ends with the calling session.
            let mut args = args;
            let tunnel = crate::tunnel::site(shared, site);
            shared.shell.peer_open(ctx, &mut args, Some(tunnel), session.map(str::to_string), Some(site.origin()))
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
            shared.set_locked(hash, true);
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

/// The answer, and the connection it speaks for its session on. A sign-out cuts that: the answer reaches nobody, and a call whose body
/// is still coming is not run. A call the OS has begun is not undone.
fn call_route<'a>(stream: &mut TcpStream, req: &Request, shared: &'a Shared) -> (Reply, Option<Registered<'a>>) {
    let (ctx, session, open) = if shared.gate {
        // Signed in, an allowed origin, the CSRF token; then the lock.
        let s = match signin::signed_post(req, shared) {
            Ok(s) => s,
            Err(r) => return (r, None),
        };
        if s.row.locked {
            return (Reply::error("locked", "the session is locked; unlock it with the password (POST /v1/unlock)"), None);
        }
        let open = match speaks_for(shared, &s.row, stream) {
            Ok(o) => o,
            Err(r) => return (r, None),
        };
        (ctx_of(s.who), Some(s.row.hash), Some(open))
    } else {
        (ctx_of(shared.shell.core.principal()), None, None)
    };
    let v = match read_json(stream, req, shared) {
        Ok(v) => v,
        Err(r) => return (r, open),
    };
    if open.as_ref().is_some_and(|o| o.close.load(Ordering::SeqCst)) {
        return (Reply::error("sign_in", "the session ended; sign in again"), open);
    }
    let (cmd, args) = match parse_call(&v) {
        Ok(c) => c,
        Err(e) => return (Reply::error(&e.code, e.message), open),
    };
    let out = run_call(shared, &ctx, &crate::apps::Site::of(req), session.as_deref(), &cmd, args);
    let status = match &out {
        Ok(_) => http::OK,
        Err(e) => http::status_of(&e.code),
    };
    // "Locked" is the one answer a lock does not hold.
    (Reply::json(status, &answer(out)), open.filter(|_| cmd != "os_lock"))
}

/// A file under `web.root`: `/` is `index.html`; a segment that is empty, `.`, `..`, or holds `\`, `:` or a NUL is refused, and the
/// resolved file must still be under the root (a link out of it is refused).
fn static_file(shared: &Shared, path: &str, gzip: bool) -> Reply {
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
    let content_type = http::content_type(&file);
    let mut headers = Vec::new();
    let kept = named_by_content(&rel);
    if kept {
        headers.push((http::CACHE_CONTROL, KEPT.to_string()));
    }
    // Only these files, which hold no secret: an API answer is never compressed (its length would tell what is in it).
    let text = ["text/", "application/json", "image/svg"].iter().any(|t| content_type.starts_with(t));
    if text {
        headers.push(("Vary", "Accept-Encoding".to_string()));
    }
    let body = std::fs::File::open(&file).and_then(|f| {
        if text && gzip {
            let map = || shared.packed.lock().unwrap_or_else(|p| p.into_inner());
            let have = map().get(&rel).cloned();
            let packed = match have {
                Some(p) => p.to_vec(),
                None => {
                    let mut packed = Vec::new();
                    io::Read::read_to_end(&mut flate2::read::GzEncoder::new(f, flate2::Compression::default()), &mut packed)?;
                    if kept {
                        map().insert(rel.clone(), Arc::new(packed.clone()));
                    }
                    packed
                }
            };
            headers.push(("Content-Encoding", "gzip".to_string()));
            return Ok(Body::Bytes(packed));
        }
        f.metadata().map(|m| Body::File(f, m.len()))
    });
    match body {
        Ok(body) => Reply { status: http::OK, content_type, body, headers },
        Err(_) => not_found(),
    }
}

/// BUG-HUNT-2: how long a browser keeps a file whose name changes with its content: for good (a year, the longest there is).
const KEPT: &str = "private, max-age=31536000, immutable";

/// Whether the build named this file after its content (`assets/<name>-<8 characters>.<ext>`, as Vite does): a new build gives a new name.
fn named_by_content(rel: &str) -> bool {
    const HASH: usize = 8;
    let Some((stem, _)) = rel.strip_prefix("assets/").and_then(|f| f.rsplit_once('.')) else { return false };
    let Some(at) = stem.len().checked_sub(HASH + 1).filter(|at| *at > 0 && stem.is_char_boundary(*at)) else { return false };
    let hash = &stem.as_bytes()[at + 1..];
    // A plain word (`app-settings.js`) is no hash.
    stem.as_bytes()[at] == b'-' && hash.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_') && !hash.iter().all(u8::is_ascii_lowercase)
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
    fn only_a_file_named_after_its_content_is_kept() {
        for yes in ["assets/index-C0f3vv0-.js", "assets/os-CvvQ10s2.js", "assets/a-b-tYyzXrT5.css"] {
            assert!(named_by_content(yes), "{yes}");
        }
        for no in ["index.html", "assets/app.js", "assets/app-settings.js", "assets/-C0f3vv0x.js", "assets/C0f3vv0x.js", "logo-C0f3vv0x.png", "assets/\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}.js"] {
            assert!(!named_by_content(no), "{no}");
        }
    }

    #[test]
    fn percent_decoding_refuses_broken_sequences() {
        assert_eq!(percent_decode("/a%20b").as_deref(), Some("/a b"));
        assert_eq!(percent_decode("/%2e%2e/x").as_deref(), Some("/../x"));
        assert_eq!(percent_decode("/%zz"), None);
        assert_eq!(percent_decode("/%2"), None);
    }
}
