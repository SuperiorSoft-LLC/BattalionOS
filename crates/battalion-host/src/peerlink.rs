// SPDX-License-Identifier: MPL-2.0
//! PAIR-2: the link between two paired computers (docs/pairing.md section 3). One WebSocket per pairing, opened by the
//! **dialer** (the computer that entered the code: it can reach the other one) to the **listener**'s gateway (`GET /v1/peer`,
//! `Authorization: Bearer <id>.<secret>`). Once open, the socket carries calls **both ways**: a server browses a PC behind NAT
//! over the socket the PC opened.
//!
//! **Frames** (text, JSON; the `/v1/ws` call shape, used by both ends):
//!
//! ```text
//! {"hello": {"v": 1, "name": "<computer>"}}           each end, first
//! {"id": 7, "cmd": "os_fs_list", "args": {...}}       a call (ids are per direction)
//! {"id": 7, "ok": true, "value": ...}                 its answer
//! {"id": 7, "ok": false, "code": "...", "error": ".."}
//! {"bye": true}                                       this end unpaired: the other drops the link and stops dialing
//! {"event": "fs", "payload": {"watch", "path", "change"}}  PAIR-3: a change under a watch this end serves for the other
//! ```
//!
//! PAIR-3: a hello also carries `files: {write}`, what the other end may do here (its `files` grant's `write`), and is sent
//! again when that grant changes; the other end shows it as its peer root's `writable` (the grant is still checked here).
//!
//! **Serving a call** ([`serve_call`]): [`Peers::allows`] first (unknown command `unsupported`, capability off or a changing
//! call with changes off `permission`); then it runs as the person who paired on this side ([`Transport::Remote`]), on that
//! person's own Files only (`crate::fs::open_for` of their scoped home: the same rules as `/v1/files` and `caller_path`; a path
//! leaving the root is refused there). No chaining: a `root` / `toRoot` other than `local` is refused, and so is every call no
//! capability covers (this OS's own peers, remote roots, settings, apps). A person no longer on this computer, or no longer
//! holding `os.peers.manage`, is refused.
//!
//! **Liveness** ([`Links`], in memory, never a probe): a ping every `peers.pingMs`; no frame for two pings = offline, and the
//! calls waiting on that link fail `unreachable`. With no live link a call answers `unreachable` at once; on a live one it waits
//! at most `peers.callTimeoutMs` (`timeout`). Unpair on either side closes the socket at once and sends `bye`.
//!
//! **The dialer's secret** (PM default for PAIR-1's open point): read from the pairing person's keyvault only while it is
//! unlocked, then kept in this process's memory for its life. After a restart the link waits, status `locked`, until that person
//! unlocks their keystore. Nothing stores the secret anywhere else.

use crate::keyvault::Zeroizing;
use crate::peers::{PeerError, Settings, Side, CAPABILITIES, DESKTOP, DESKTOP_END, DESKTOP_TICKET, DESKTOP_TUNNEL, FILES, WIRE_VERSION};
use crate::peertunnel;
use crate::shell::{access, ShellApi, ShellCtx};
use crate::sockwait::{timed_out, Polled};
use crate::Transport;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tungstenite::protocol::{Role, WebSocketConfig};
use tungstenite::{Message, WebSocket};

/// The listener's link route.
pub const LINK_ROUTE: &str = "/v1/peer";

/// A byte stream a link runs on (a plain TCP socket, or TLS over one).
pub trait Conn: Read + Write + Send {
    /// Make reads wait at most `d` (one `peers.pollMs`), on the socket this stream reads from. PAIR-QA: the dialer set it on a
    /// `try_clone` handle, which on Windows did not reach the socket: its reads waited for the next frame, so every call the
    /// other side made answered one ping (15 s) late.
    fn set_poll(&self, d: Duration) -> io::Result<()>;
}
impl Conn for Polled {
    fn set_poll(&self, d: Duration) -> io::Result<()> {
        self.0.set_read_timeout(Some(d))
    }
}
impl Conn for rustls::StreamOwned<rustls::ClientConnection, Polled> {
    fn set_poll(&self, d: Duration) -> io::Result<()> {
        self.sock.0.set_read_timeout(Some(d))
    }
}

type Ws = WebSocket<Box<dyn Conn>>;

/// What a pairing's link is doing now (`os_peer_list` `status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// No link (the other computer is off, unreachable, or has not dialed).
    Offline,
    /// The dialer is opening the link.
    Connecting,
    Online,
    /// Dialer: the pairing person's keystore is locked (or missing) and the secret is not in memory yet: unlock to connect.
    Locked,
    /// The other computer unpaired (it sent `bye`, or refused the bearer). The dialer stops dialing.
    Unpaired,
}

/// A refused or failed call over the link: the other side's code and text, kept as they came.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallError {
    pub code: String,
    pub message: String,
}

impl CallError {
    fn new(code: &str, message: impl Into<String>) -> CallError {
        CallError { code: code.to_string(), message: message.into() }
    }
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} [{}]", self.message, self.code)
    }
}

impl From<PeerError> for CallError {
    fn from(e: PeerError) -> CallError {
        CallError { code: e.code.to_string(), message: e.message }
    }
}

type Pending = mpsc::Sender<Result<Value, CallError>>;

/// One open socket.
struct Live {
    generation: u64,
    out: mpsc::Sender<Message>,
    pending: Mutex<HashMap<u64, Pending>>,
    next: AtomicU64,
    close: AtomicBool,
    /// Send `bye` before closing (this side unpaired).
    bye: AtomicBool,
    /// The listener's side (a gateway accepted it), so a gateway that stops closes it.
    accepted: bool,
    /// PAIR-3: the watches this side serves for the other one (the pairing person's scoped home and its watches). They end
    /// with the socket.
    served: Mutex<Option<(crate::paths::Paths, crate::fs::Watches)>>,
    /// PAIR-3: how often the served watches are looked at (that person's `fs.watchPollMs`, read at the first watch); 0 = none.
    watch_poll_ms: AtomicU64,
    /// PAIR-3: the watches this side opened on the other one: its watch id -> where each change goes.
    subs: Mutex<HashMap<String, OnChange>>,
    /// SWITCH-2: the desktop streams on this socket ([`crate::peertunnel`]); they end with it.
    tunnels: Arc<peertunnel::Table>,
}

/// Where a change under a watch over the link goes.
pub type OnChange = Arc<dyn Fn(Value) + Send + Sync>;
/// PAIR-3: told every time a pairing's status changes (`(id, new status)`), outside the table's lock.
pub type OnStatus = Arc<dyn Fn(&str, Status) + Send + Sync>;

#[derive(Default)]
struct Entry {
    status: Option<Status>,
    live: Option<Arc<Live>>,
    /// PAIR-3: whether the other computer lets this one change its Files (from its last hello); `None` until one came.
    remote_write: Option<bool>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The link table of one OS: who is online, the open sockets, and the dialers' secrets held in memory. One per host.
pub struct Links {
    settings: Settings,
    table: Mutex<HashMap<String, Entry>>,
    /// Dialer secrets read while the vault was unlocked (`<id>.<secret>`), for the life of the process.
    secrets: Mutex<HashMap<String, Zeroizing<String>>>,
    /// The pairings a dial thread runs for.
    dialing: Mutex<HashSet<String>>,
    generation: AtomicU64,
    started: AtomicBool,
    /// PAIR-3: the status hook (the shell tells the Files sidebar).
    on_status: Mutex<Option<OnStatus>>,
    /// PAIR-3: the pairings whose dialer should stop waiting and dial now (a Files "Retry").
    kicked: Mutex<HashSet<String>>,
    /// SWITCH-2: this computer's own gateway, where a paired computer's desktop streams are taken (set while it runs).
    gateway: Mutex<Option<peertunnel::Gateway>>,
    /// SWITCH-2: the near side's tunnel sign-ins (enter tokens and the cookies they were traded for).
    pub tunnel_tokens: peertunnel::Tokens,
    /// SESSION-END-2: how this computer's gateway ends sessions a paired computer opened here (set while it runs, with `gateway`).
    on_end: Mutex<Option<OnEnd>>,
    /// SESSION-END-2: the pairings a thread is telling of ended openings ([`ShellApi::tell_ended`]); true: there is more to tell.
    telling: Mutex<HashMap<String, bool>>,
}

/// SESSION-END-2: end the sessions pairing `.0`'s other computer opened here under the names `.1`.
pub type OnEnd = Arc<dyn Fn(&str, &[String]) + Send + Sync>;

impl Links {
    pub fn new(settings: Settings) -> Links {
        Links { settings, table: Mutex::default(), secrets: Mutex::default(), dialing: Mutex::default(), generation: AtomicU64::new(0), started: AtomicBool::new(false), on_status: Mutex::default(), kicked: Mutex::default(), gateway: Mutex::default(), tunnel_tokens: peertunnel::Tokens::default(), on_end: Mutex::default(), telling: Mutex::default() }
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// The status of pairing `id` (no entry: offline).
    pub fn status(&self, id: &str) -> Status {
        lock(&self.table).get(id).and_then(|e| e.status).unwrap_or(Status::Offline)
    }

    /// PAIR-FU: the pairing is gone (its record was dropped): the link table forgets it.
    fn forget(&self, id: &str) {
        self.tunnel_tokens.forget_peer(id);
        lock(&self.table).remove(id);
    }

    fn set_status(&self, id: &str, s: Status) {
        let before = lock(&self.table).entry(id.to_string()).or_default().status.replace(s);
        self.changed(id, before, s);
    }

    /// PAIR-3: set the status hook (one per host; a later call replaces it).
    pub fn on_status(&self, f: OnStatus) {
        *lock(&self.on_status) = Some(f);
    }

    /// Tell the hook when the status really changed (no entry before counts as offline).
    fn changed(&self, id: &str, before: Option<Status>, now: Status) {
        if before.unwrap_or(Status::Offline) == now {
            return;
        }
        let hook = lock(&self.on_status).clone();
        if let Some(h) = hook {
            h(id, now);
        }
    }

    /// PAIR-3: whether the other computer of pairing `id` lets this one change its Files, from its last hello (`None`: no hello
    /// heard yet in this process).
    pub fn remote_write(&self, id: &str) -> Option<bool> {
        lock(&self.table).get(id).and_then(|e| e.remote_write)
    }

    /// PAIR-QA: a hello said whether this side may change the other computer's Files. When that changed on a live link (the
    /// other side turned "Allow changes" off or on), the apps that listed roots are told (`tell_roots`) and show the root
    /// read-only (or writable) at once.
    fn set_remote_write(&self, id: &str, write: bool) {
        let before = lock(&self.table).entry(id.to_string()).or_default().remote_write.replace(write);
        if before.is_some_and(|b| b != write) {
            self.tell_roots(id);
        }
    }

    /// PAIR-QA: pairing `id`'s root changed without a status change (its `writable`, or its name on this side): the status
    /// hook is told again with the same status, so the apps that listed roots read them again.
    pub fn tell_roots(&self, id: &str) {
        let status = lock(&self.table).get(id).and_then(|e| e.status).unwrap_or(Status::Offline);
        let hook = lock(&self.on_status).clone();
        if let Some(h) = hook {
            h(id, status);
        }
    }

    /// PAIR-3: send pairing `id`'s other computer a new hello (this side's grant for it changed). No socket: nothing to do; the
    /// next socket starts with one.
    pub fn send_hello(&self, id: &str, own_name: &str, write: bool) {
        if let Some(l) = lock(&self.table).get(id).and_then(|e| e.live.clone()) {
            let _ = l.out.send(Message::text(hello(own_name, write)));
        }
    }

    /// PAIR-3: send a call whose answer nobody waits for (an unwatch from a watch being dropped). No socket: nothing to do.
    pub fn send_only(&self, id: &str, cmd: &str, args: Value) {
        if let Some(l) = lock(&self.table).get(id).and_then(|e| e.live.clone()) {
            let n = l.next.fetch_add(1, Ordering::SeqCst);
            let _ = l.out.send(Message::text(json!({"id": n, "cmd": cmd, "args": args}).to_string()));
        }
    }

    /// PAIR-3: send the changes under far watch `watch` of pairing `id` to `f`, on the socket open now; its number, for
    /// [`Links::unsubscribe`]. No socket: `None`.
    pub fn subscribe(&self, id: &str, watch: &str, f: OnChange) -> Option<u64> {
        let l = lock(&self.table).get(id).and_then(|e| e.live.clone())?;
        lock(&l.subs).insert(watch.to_string(), f);
        Some(l.generation)
    }

    /// PAIR-3: stop handing on far watch `watch` of pairing `id` (opened on socket `generation`); true when that socket is still
    /// the open one (so the far side should be told to unwatch).
    pub fn unsubscribe(&self, id: &str, watch: &str, generation: u64) -> bool {
        match lock(&self.table).get(id).and_then(|e| e.live.clone()) {
            Some(l) if l.generation == generation => lock(&l.subs).remove(watch).is_some(),
            _ => false,
        }
    }

    /// PAIR-3: start serving a watch of `rel` for pairing `id`'s other computer, on `home`'s Files (the pairing person's).
    fn serve_watch(&self, id: &str, home: &crate::paths::Paths, fs: &crate::fs::Fs, rel: &str) -> Result<String, CallError> {
        let l = lock(&self.table).get(id).and_then(|e| e.live.clone()).ok_or_else(|| CallError::new("unreachable", "the link closed"))?;
        let mut served = lock(&l.served);
        let (_, ws) = served.get_or_insert_with(|| (home.clone(), Default::default()));
        let w = ws.add(fs, PEER_WATCHER, rel).map_err(|e| CallError::new(e.code(), e.to_string()))?;
        l.watch_poll_ms.store(fs.settings.watch_poll_ms.max(1), Ordering::SeqCst);
        Ok(w)
    }

    /// PAIR-3: stop serving watch `w` for pairing `id`.
    fn serve_unwatch(&self, id: &str, w: &str) -> Result<(), CallError> {
        let l = lock(&self.table).get(id).and_then(|e| e.live.clone()).ok_or_else(|| CallError::new("unreachable", "the link closed"))?;
        let mut served = lock(&l.served);
        let e = crate::fs::FsError::NoSuchWatch;
        match served.as_mut() {
            Some((_, ws)) => ws.remove(PEER_WATCHER, w).map_err(|e| CallError::new(e.code(), e.to_string())),
            None => Err(CallError::new(e.code(), e.to_string())),
        }
    }

    /// Whether pairing `id` has an open socket now.
    pub fn is_online(&self, id: &str) -> bool {
        lock(&self.table).get(id).is_some_and(|e| e.live.is_some())
    }

    /// Call `cmd` on the other computer of pairing `id`. No live link: `unreachable` at once. A live one: the answer, or
    /// `timeout` after `peers.callTimeoutMs`, or `unreachable` when the link drops while waiting.
    pub fn call(&self, id: &str, cmd: &str, args: Value) -> Result<Value, CallError> {
        let unreachable = || CallError::new("unreachable", "that computer is offline");
        let live = lock(&self.table).get(id).and_then(|e| e.live.clone()).ok_or_else(unreachable)?;
        let n = live.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        lock(&live.pending).insert(n, tx);
        if live.out.send(Message::text(json!({"id": n, "cmd": cmd, "args": args}).to_string())).is_err() {
            lock(&live.pending).remove(&n);
            return Err(unreachable());
        }
        match rx.recv_timeout(Duration::from_millis(self.settings.call_timeout_ms)) {
            Ok(r) => r.map_err(|e| older_computer(cmd, e)),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                lock(&live.pending).remove(&n);
                Err(CallError::new("timeout", format!("that computer did not answer within {} seconds", self.settings.call_timeout_ms.div_ceil(1000))))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(unreachable()),
        }
    }

    /// Unpair `id` here: its socket says `bye` and closes now, its secret leaves memory, its dialer stops.
    pub fn unpair(&self, id: &str) {
        lock(&self.secrets).remove(id);
        self.tunnel_tokens.forget_peer(id);
        if let Some(e) = lock(&self.table).remove(id) {
            if let Some(l) = e.live {
                l.bye.store(true, Ordering::SeqCst);
                l.close.store(true, Ordering::SeqCst);
            }
        }
    }

    /// Close `id`'s socket without unpairing (no `bye`): the dialer opens a new one at once, with the secret it holds (a Files
    /// "Retry", a link that looks stuck). False when there was no socket. PAIR-3: a dialer waiting out its backoff dials now.
    pub fn reconnect(&self, id: &str) -> bool {
        lock(&self.kicked).insert(id.to_string());
        match lock(&self.table).get(id).and_then(|e| e.live.clone()) {
            Some(l) => {
                l.close.store(true, Ordering::SeqCst);
                true
            }
            None => false,
        }
    }

    /// The number of `id`'s open socket (each new socket gets a new one), for a status page and the tests.
    pub fn socket_of(&self, id: &str) -> Option<u64> {
        lock(&self.table).get(id).and_then(|e| e.live.as_ref().map(|l| l.generation))
    }

    /// The gateway stops (bos-server ends, or Browser access is turned off): every socket it accepted closes, without `bye`
    /// (the pairing stays; the dialer finds the listener gone and retries).
    pub fn close_accepted(&self) {
        for e in lock(&self.table).values() {
            if let Some(l) = e.live.as_ref().filter(|l| l.accepted) {
                l.close.store(true, Ordering::SeqCst);
            }
        }
    }

    /// A new socket for `id`; an older one of the same pairing is closed (the newest wins).
    fn attach(&self, id: &str, out: mpsc::Sender<Message>, accepted: bool) -> Arc<Live> {
        let live = Arc::new(Live {
            generation: self.generation.fetch_add(1, Ordering::SeqCst),
            out,
            pending: Mutex::default(),
            next: AtomicU64::new(0),
            close: AtomicBool::new(false),
            bye: AtomicBool::new(false),
            accepted,
            served: Mutex::default(),
            watch_poll_ms: AtomicU64::new(0),
            subs: Mutex::default(),
            tunnels: Arc::default(),
        });
        let before = {
            let mut t = lock(&self.table);
            let e = t.entry(id.to_string()).or_default();
            if let Some(old) = e.live.replace(live.clone()) {
                old.close.store(true, Ordering::SeqCst);
            }
            e.status.replace(Status::Online)
        };
        self.changed(id, before, Status::Online);
        live
    }

    /// The socket `live` of `id` ended: its waiting calls fail `unreachable` (their senders drop) and the pairing is offline,
    /// unless a newer socket took over or the other side unpaired.
    fn detach(&self, id: &str, live: &Live, ended: Status) {
        lock(&live.pending).clear();
        lock(&live.subs).clear();
        *lock(&live.served) = None;
        live.tunnels.reset_all();
        let mut change = None;
        {
            let mut t = lock(&self.table);
            if let Some(e) = t.get_mut(id) {
                if e.live.as_ref().is_some_and(|l| l.generation == live.generation) {
                    e.live = None;
                    if e.status != Some(Status::Unpaired) {
                        change = Some(e.status.replace(ended));
                    }
                }
            }
        }
        if let Some(before) = change {
            self.changed(id, before, ended);
        }
    }

    /// SWITCH-2: this computer's gateway started (`Some`) and takes a paired computer's desktop streams; a later one replaces it.
    /// `on_end`: see [`OnEnd`].
    pub fn set_gateway(&self, gw: peertunnel::Gateway, on_end: OnEnd) {
        *lock(&self.gateway) = Some(gw);
        *lock(&self.on_end) = Some(on_end);
    }

    /// SWITCH-2: the gateway with key `key` stopped (another one started since is kept).
    pub fn clear_gateway(&self, key: &str) {
        let mut g = lock(&self.gateway);
        if g.as_ref().is_some_and(|x| x.key == key) {
            *g = None;
            *lock(&self.on_end) = None;
        }
    }

    /// SWITCH-2: this computer's gateway while it runs.
    pub fn gateway(&self) -> Option<peertunnel::Gateway> {
        lock(&self.gateway).clone()
    }

    /// SWITCH-2, the near side: carry browser connection `c` (its request `head`) to pairing `id`'s other computer, whose gateway
    /// answers it. No live link: `unreachable` at once. An error before the far side took it is returned (the caller answers the
    /// browser).
    pub fn tunnel(&self, id: &str, head: &peertunnel::Head, c: peertunnel::Carry) -> Result<(), CallError> {
        let live = lock(&self.table).get(id).and_then(|e| e.live.clone()).ok_or_else(|| CallError::new("unreachable", "that computer is offline"))?;
        peertunnel::relay(&live.tunnels, live.out.clone(), &self.settings, head, c)
    }

    /// PAIR-3: look at the watches this side serves on socket `live` of `id`; each change goes to the other side as an `fs`
    /// event frame.
    fn poll_served(live: &Live) {
        let mut served = lock(&live.served);
        let Some((home, ws)) = served.as_mut() else { return };
        if ws.is_empty() {
            return;
        }
        let Ok(fs) = crate::fs::open_for(home) else { return };
        for (_, w, c) in ws.poll(&fs) {
            let _ = live.out.send(Message::text(json!({"event": "fs", "payload": {"watch": w, "path": c["path"], "change": c["change"]}}).to_string()));
        }
    }
}

// ---- the socket ---------------------------------------------------------------------------------------------------------------

/// This side's hello: its name and (PAIR-3) whether the other side may change its Files here.
fn hello(own_name: &str, write: bool) -> String {
    json!({"hello": {"v": WIRE_VERSION, "name": own_name, "files": {"write": write}}}).to_string()
}

/// The app id the watches a side serves for its peer are kept under (one table per socket, so one id is enough).
const PEER_WATCHER: &str = "peer";

/// PAIR-3: whether this side lets pairing `id`'s other computer change its Files (its `files` grant: on and write).
pub fn grants_write(api: &ShellApi, id: &str) -> bool {
    api.core.peers.allows(id, crate::fs::WRITE).is_ok()
}


fn answer(id: Value, r: Result<Value, CallError>) -> String {
    match r {
        Ok(value) => json!({"id": id, "ok": true, "value": value}),
        Err(e) => json!({"id": id, "ok": false, "code": e.code, "error": e.message}),
    }
    .to_string()
}

/// Run one open socket of pairing `id` until it closes. `ws`'s stream reads wait at most `peers.pollMs` (the caller sets it).
/// Returns how it ended: `Unpaired` when the other side said `bye`, else `Offline`.
fn run(api: &Weak<ShellApi>, links: &Arc<Links>, id: &str, mut ws: Ws, accepted: bool) -> Status {
    let s = &links.settings;
    let (tx, rx) = mpsc::channel::<Message>();
    let live = links.attach(id, tx.clone(), accepted);
    let (own, write) = api.upgrade().map(|a| (a.core.peers.own_name(), grants_write(&a, id))).unwrap_or_default();
    // SESSION-END-2: the sign-outs here that the other computer was not there to hear.
    if let Some(a) = api.upgrade() {
        a.tell_ended(id);
    }
    let inflight = Arc::new(AtomicUsize::new(0));
    let ping = Duration::from_millis(s.ping_ms.max(1));
    let (mut last_rx, mut last_ping) = (Instant::now(), Instant::now());
    let mut ended = Status::Offline;
    // Why the link ended, for the OS log.
    let why: String;
    let mut first = Some(Message::text(hello(&own, write)));
    // PAIR-3: the served watches are looked at every `fs.watchPollMs` of the pairing person's Files (read when the first comes).
    let mut last_watch_poll = Instant::now();
    let mut round = Instant::now();
    'link: loop {
        // SESSION-END-2: this side itself stood still (a busy machine, one that slept): it heard nothing because it did not listen, and
        // what came meanwhile is still to be read. Ask the other side now, and give it one ping's time to answer.
        if round.elapsed() >= ping {
            let asked = Instant::now().checked_sub(ping).unwrap_or(round);
            last_rx = last_rx.max(asked);
            last_ping = last_ping.min(asked);
        }
        round = Instant::now();
        // The host stopped (its shell is gone): the link ends with it.
        if api.strong_count() == 0 {
            live.close.store(true, Ordering::SeqCst);
        }
        if live.close.load(Ordering::SeqCst) {
            why = "closed here".into();
            if live.bye.load(Ordering::SeqCst) {
                let _ = ws.send(Message::text(json!({"bye": true}).to_string()));
            }
            let _ = ws.close(None);
            let _ = ws.flush();
            break;
        }
        // The frames waiting to go: the hello, the calls this side makes, the answers of the calls it served.
        for f in first.take().into_iter().chain(rx.try_iter()) {
            if let Err(e) = ws.send(f) {
                why = format!("a frame could not be sent: {e}");
                break 'link;
            }
        }
        // PAIR-3: the watches served for the other side.
        let every = live.watch_poll_ms.load(Ordering::SeqCst);
        if every > 0 {
            if last_watch_poll.elapsed() >= Duration::from_millis(every) {
                last_watch_poll = Instant::now();
                Links::poll_served(&live);
            }
        }
        // Two pings with nothing heard back: the other side is gone.
        if last_rx.elapsed() >= ping * 2 {
            why = format!("nothing heard for {} ms", last_rx.elapsed().as_millis());
            break;
        }
        if last_ping.elapsed() >= ping {
            last_ping = Instant::now();
            if let Err(e) = ws.send(Message::Ping(Default::default())) {
                why = format!("a ping could not be sent: {e}");
                break;
            }
        }
        match ws.read() {
            Ok(Message::Text(t)) => {
                last_rx = Instant::now();
                touch_seen(api, id);
                let Ok(v) = serde_json::from_str::<Value>(t.as_str()) else { continue };
                if v.get("bye").is_some() {
                    why = "unpaired by the other computer".into();
                    // PAIR-FU (docs/pairing.md): the listener drops its record at once; a dialer keeps the row as "unpaired".
                    if accepted && api.upgrade().is_some_and(|a| a.core.peers.forget_listener(id)) {
                        links.forget(id);
                        let _ = ws.close(None);
                        let _ = ws.flush();
                        break;
                    }
                    links.set_status(id, Status::Unpaired);
                    ended = Status::Unpaired;
                    let _ = ws.close(None);
                    let _ = ws.flush();
                    break;
                }
                if let Some(h) = v.get("hello") {
                    if let Some(w) = h.get("files").and_then(|f| f.get("write")).and_then(Value::as_bool) {
                        links.set_remote_write(id, w);
                    }
                    continue;
                }
                // SWITCH-2: a desktop stream's control frame. `open` asks this side to serve one (checked here, per stream).
                if v.get("tun").and_then(Value::as_str) == Some("open") {
                    if let (Some(a), Some(sid)) = (api.upgrade(), v.get("sid").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok())) {
                        let allowed = tunnel_allowed(&a, id);
                        peertunnel::serve_open(&live.tunnels, tx.clone(), s, links.gateway(), sid, &v, allowed);
                    }
                    continue;
                }
                if live.tunnels.on_text(&v) {
                    continue;
                }
                if v.get("event").and_then(Value::as_str) == Some("fs") {
                    let p = v.get("payload").cloned().unwrap_or(Value::Null);
                    let sub = p.get("watch").and_then(Value::as_str).and_then(|w| lock(&live.subs).get(w).cloned());
                    if let Some(f) = sub {
                        f(json!({"path": p.get("path").cloned().unwrap_or(Value::Null), "change": p.get("change").cloned().unwrap_or(Value::Null)}));
                    }
                    continue;
                }
                if let Some(cmd) = v.get("cmd").and_then(Value::as_str) {
                    let call_id = v.get("id").cloned().unwrap_or(Value::Null);
                    if inflight.fetch_add(1, Ordering::SeqCst) >= s.max_calls_per_link {
                        inflight.fetch_sub(1, Ordering::SeqCst);
                        let _ = tx.send(Message::text(answer(call_id, Err(CallError::new("busy", "that computer is busy with other requests; try again in a moment")))));
                        continue;
                    }
                    let (api, id, cmd, args, tx, running) = (api.clone(), id.to_string(), cmd.to_string(), v.get("args").cloned().unwrap_or(Value::Null), tx.clone(), inflight.clone());
                    let spawned = std::thread::Builder::new().name("bos-peer-call".into()).spawn(move || {
                        let out = match api.upgrade() {
                            Some(a) => std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| serve_call(&a, &id, &cmd, args))).unwrap_or_else(|_| Err(CallError::new("failed", format!("'{cmd}' failed inside the OS")))),
                            None => Err(CallError::new("unreachable", "this computer is shutting down")),
                        };
                        running.fetch_sub(1, Ordering::SeqCst);
                        let _ = tx.send(Message::text(answer(call_id, out)));
                    });
                    if spawned.is_err() {
                        inflight.fetch_sub(1, Ordering::SeqCst);
                    }
                } else if let Some(n) = v.get("id").and_then(Value::as_u64) {
                    if let Some(p) = lock(&live.pending).remove(&n) {
                        let r = if v.get("ok").and_then(Value::as_bool) == Some(true) {
                            Ok(v.get("value").cloned().unwrap_or(Value::Null))
                        } else {
                            let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
                            Err(CallError { code: Some(text("code")).filter(|c| !c.is_empty()).unwrap_or_else(|| "failed".into()), message: text("error") })
                        };
                        let _ = p.send(r);
                    }
                }
                // A hello needs no answer (each side sends its own, again when its grant changes); a newer side keeps speaking v1.
            }
            Ok(Message::Binary(b)) => {
                last_rx = Instant::now();
                live.tunnels.on_binary(&b);
            }
            Ok(Message::Close(_)) => {
                why = "the other computer closed it".into();
                let _ = ws.flush();
                break;
            }
            Ok(_) => {
                last_rx = Instant::now();
                touch_seen(api, id);
            }
            Err(tungstenite::Error::Io(e)) if timed_out(&e) => {
                if let Some(e) = ws.flush().err().filter(|e| !matches!(e, tungstenite::Error::Io(io) if timed_out(io))) {
                    why = format!("a frame could not be sent: {e}");
                    break;
                }
            }
            Err(e) => {
                why = format!("the connection broke: {e}");
                break;
            }
        }
    }
    crate::oslog::line(format!("peers: the link to {id} ended: {why}"));
    links.detach(id, &live, Status::Offline);
    ended
}

/// PAIR-FU: a frame (or pong) came: pairing `id` was seen now.
fn touch_seen(api: &Weak<ShellApi>, id: &str) {
    if let Some(a) = api.upgrade() {
        a.core.peers.touch_seen(id, crate::peers::now_ms());
    }
}

fn ws_config(max_frame_bytes: usize) -> WebSocketConfig {
    WebSocketConfig::default().max_message_size(Some(max_frame_bytes)).max_frame_size(Some(max_frame_bytes))
}

/// The listener's side: the gateway checked the bearer (`peer`), answered the upgrade, and hands over the socket (`rest`: the
/// bytes read past the request head). Serves it until it closes.
pub fn serve_accepted(api: &Arc<ShellApi>, peer: &crate::peers::Peer, stream: TcpStream, rest: Vec<u8>) {
    let links = api.core.peer_links.clone();
    let _ = stream.set_read_timeout(Some(Duration::from_millis(links.settings.poll_ms.max(1))));
    let _ = stream.set_nodelay(true);
    let ws = WebSocket::from_partially_read(Box::new(Polled(stream)) as Box<dyn Conn>, rest, Role::Server, Some(ws_config(links.settings.max_frame_bytes)));
    run(&Arc::downgrade(api), &links, &peer.id, ws, true);
}

/// What a person reads when the other computer does not know a command at all.
pub const OLDER_COMPUTER: &str = "that computer runs an older BattalionOS that cannot do this yet. Update BattalionOS on it, then try again";

/// This side sends only commands it knows, so a computer that does not know one runs an older BattalionOS: say that, not the
/// command's name. One place for every command over a link (the desktop, Files, setup, an app's `peer.call`). The code stays
/// `unsupported`; any other refusal, also an `unsupported` with its own reason, is kept as it came.
fn older_computer(cmd: &str, e: CallError) -> CallError {
    if e.code == "unsupported" && e.message == crate::peers::not_callable(cmd) {
        return CallError::new("unsupported", OLDER_COMPUTER);
    }
    e
}

#[cfg(test)]
mod older_computer_tests {
    use super::*;

    #[test]
    fn an_unknown_command_reads_as_an_older_computer_for_every_capability() {
        for cmd in ["os_desktop_ticket", "os_services_list", "os_setup_check"] {
            // The words a computer from before that capability sends (its binary cannot be changed: pinned here as text).
            let e = older_computer(cmd, CallError::new("unsupported", format!("{cmd} cannot be called by a paired computer")));
            assert_eq!((e.code.as_str(), e.message.as_str()), ("unsupported", OLDER_COMPUTER));
            assert!(!e.to_string().contains(cmd));
        }
    }

    #[test]
    fn other_refusals_are_kept_as_they_came() {
        for (code, msg) in [("unsupported", "os_fs_roots is not served to a paired computer"), ("permission", "this computer does not share services with you"), ("not_available", "no app on this computer serves services")] {
            let e = CallError::new(code, msg);
            assert_eq!(older_computer("os_fs_roots", e.clone()), e);
        }
    }
}

// ---- serving a call -------------------------------------------------------------------------------------------------------

/// The call `cmd` that pairing `id`'s other computer makes here (see the module text). Public for the tests and PAIR-3.
pub fn serve_call(api: &ShellApi, id: &str, cmd: &str, mut args: Value) -> Result<Value, CallError> {
    let peers = &api.core.peers;
    let peer = peers.get(id).ok_or_else(|| CallError::new("unpaired", "this computer is no longer paired with you"))?;
    peers.allows(id, cmd)?;
    // No chaining: only this computer's own Files, never its remote roots (or, later, its peers).
    for k in ["root", "toRoot"] {
        match args.get(k) {
            None | Some(Value::Null) => {}
            Some(Value::String(r)) if r == crate::roots::LOCAL => {}
            Some(_) => return Err(CallError::new("permission", "a paired computer reaches only this computer's own Files")),
        }
        if let Some(o) = args.as_object_mut() {
            o.remove(k);
        }
    }
    let principal = principal_of(api, &peer.uid)?;
    let ctx = ShellCtx { principal, label: access::MAIN.to_string(), transport: Transport::Remote };
    let cap = CAPABILITIES.iter().find(|c| cmd.starts_with(c.prefix));
    match cap {
        Some(c) if c.id == FILES => files_call(api, id, &ctx, cmd, &args),
        Some(c) if c.id == DESKTOP => desktop_call(api, id, &ctx, cmd, &args),
        Some(c) if c.id == crate::peersetup::SETUP => crate::peersetup::serve(api, id, &ctx, cmd, &args),
        Some(c) if c.id == crate::peerupdate::UPDATE => crate::peerupdate::far::serve(api, id, &ctx, cmd, &args),
        Some(c) if c.by_app => {
            let write = peer.grants.get(c.id).is_some_and(|g| g.write);
            app_call(api, id, &peer.uid, c.id, cmd, args, write)
        }
        _ => Err(CallError::new("unsupported", crate::peers::not_callable(cmd))),
    }
}

/// SITE-3: the installed app that serves capability `cap` to paired computers (its manifest's `peer`), and the path it takes
/// calls on. None = no app here serves it.
pub fn app_serving(api: &ShellApi, cap: &str) -> Option<(String, String)> {
    let armory = &api.core.armory;
    armory.installed().ok()?.into_iter().find_map(|a| {
        let m = armory.installed_manifest(&a.id, &a.version)?;
        m.peer.filter(|p| p.capability == cap).map(|p| (m.id.clone(), p.call))
    })
}

/// SITE-3: an app-served capability: the call goes to that app's process part, run for the person who paired (their own app
/// process, started if it is stopped), as `POST <call> {cmd, args, peer, write}` with the app's per-start token. `write` is the
/// grant's: the app refuses its own changing calls when it is false. The app's refusal keeps its code.
fn app_call(api: &ShellApi, id: &str, uid: &str, cap: &str, cmd: &str, args: Value, write: bool) -> Result<Value, CallError> {
    let (app, path) = app_serving(api, cap).ok_or_else(|| CallError::new("not_available", format!("no app on this computer serves {cap}")))?;
    let uid = crate::UserId::new(uid).map_err(|_| CallError::new("permission", "the person who paired is no longer on this computer"))?;
    let sup = api.core.sups.for_user(&uid);
    let body = json!({"cmd": cmd, "args": args, "peer": id, "write": write}).to_string();
    // The far side answers inside the link's own wait, so a slow app fails here first with a plain reason.
    let timeout = api.core.peer_links.settings().call_timeout_ms.saturating_sub(APP_CALL_MARGIN_MS).max(APP_CALL_MARGIN_MS);
    let (code, text) = sup.peer_call(&app, &path, &body, timeout).map_err(|e| CallError::new("not_available", format!("{app}: {e}")))?;
    let v: Value = serde_json::from_str(&text).map_err(|_| CallError::new("io", format!("{app} answered {code} without a result")))?;
    if v.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(v.get("value").cloned().unwrap_or(Value::Null));
    }
    let code = v.get("code").and_then(Value::as_str).unwrap_or("io");
    let msg = v.get("error").and_then(Value::as_str).unwrap_or("the app refused the call");
    Err(CallError::new(code, msg))
}

/// SITE-3: how much sooner than the link's call timeout an app call gives up (so its reason, not the link's, is what arrives).
const APP_CALL_MARGIN_MS: u64 = 2_000;

/// The person who paired, as they are in the registry now (removed, or no longer allowed to pair: refused).
fn principal_of(api: &ShellApi, uid: &str) -> Result<crate::Principal, CallError> {
    let gone = || CallError::new("permission", "the person who paired is no longer on this computer");
    let sys = api.core.paths.system();
    let uid = crate::UserId::new(uid).map_err(|_| gone())?;
    let users = crate::userreg::load_users(&sys).map_err(|_| gone())?;
    let roles = crate::userreg::load_roles(&sys).map_err(|_| gone())?;
    let p = crate::Principal::of(&users, &roles, &uid, "peer").map_err(|_| gone())?;
    if !p.holds(crate::peers::RIGHT) {
        return Err(CallError::new("permission", format!("the person who paired no longer holds {}", crate::peers::RIGHT)));
    }
    Ok(p)
}

/// SWITCH-2: may pairing `id`'s other computer open a desktop stream here now? The `desktop` grant, and the person who paired still
/// on this computer with `os.peers.manage` (the same checks as every call).
fn tunnel_allowed(api: &ShellApi, id: &str) -> Result<(), CallError> {
    let peer = api.core.peers.get(id).ok_or_else(|| CallError::new("unpaired", "this computer is no longer paired with you"))?;
    api.core.peers.allows(id, DESKTOP_TUNNEL)?;
    principal_of(api, &peer.uid).map(|_| ())
}

/// SWITCH-1 `desktop`: a one-time sign-in ticket for this computer's gateway, for the person who paired here (their own desktop,
/// as they would sign in to it). The other computer opens `<this computer's url>/?ticket=<ticket>`; the gateway trades it once.
/// PAIR-FIX-1: `page` is the one origin of the window that will show it (that computer's own page), for this session's app pages; an
/// older computer names none. One that is not a BattalionOS page origin is refused ([`crate::peers::page_origin`]).
///
/// SESSION-END-2 `os_desktop_end {openings}`: that computer's person signed out there: what it opened here under these names ends. The
/// gateway looks for them among the sessions of this pairing only.
fn desktop_call(api: &ShellApi, id: &str, ctx: &ShellCtx, cmd: &str, args: &Value) -> Result<Value, CallError> {
    if cmd == DESKTOP_END {
        let ids: Vec<String> = args.get("openings").cloned().and_then(|v| serde_json::from_value(v).ok()).ok_or_else(|| CallError::new("bad_args", "openings is a list of names"))?;
        api.core.peers.void_tickets(id, &ids);
        let end = lock(&api.core.peer_links.on_end).clone();
        let end = end.ok_or_else(|| CallError::new("not_available", "Browser access is off on that computer"))?;
        end(id, &ids);
        return Ok(Value::Null);
    }
    if cmd != DESKTOP_TICKET {
        return Err(CallError::new("unsupported", crate::peers::not_callable(cmd)));
    }
    let uid = ctx.principal.uid.as_str();
    let origin = match args.get("page") {
        None | Some(Value::Null) => None,
        Some(v) => {
            Some(v.as_str().and_then(crate::peers::page_origin).ok_or_else(|| CallError::new("bad_args", "page is not the address of a BattalionOS window"))?)
        }
    };
    let opener = Some(crate::peers::Opener { peer: id.to_string(), origin, opening: None });
    let (ticket, expires_at) = api.core.peers.mint_desktop_ticket_for(uid, opener, crate::peers::now_ms());
    crate::oslog::line(format!("peers: paired computer {id} opens the desktop of '{uid}' (one-time sign-in ticket)"));
    // SWITCH-2: whether this computer's gateway runs, so a computer that opens it through the link can say why it cannot.
    // PAIR-FIX-1: this desktop tells the window it is shown in when it is up (ui/src/remoteReady.ts).
    Ok(json!({"ticket": ticket, "expiresAt": expires_at, "gateway": api.core.peer_links.gateway().is_some(), "tellsState": true}))
}

/// `files`: the `os_fs_*` call on the caller's own Files. PAIR-3: a watch is served over the link (its changes go back as `fs`
/// event frames; it ends with the socket). A listing of roots would chain, and a cancel belongs to the side that runs the copy
/// (a cross-root copy is done by the calling host in chunks): both stay `unsupported`.
fn files_call(api: &ShellApi, id: &str, ctx: &ShellCtx, cmd: &str, args: &Value) -> Result<Value, CallError> {
    use crate::fs::{CANCEL, ROOTS, UNWATCH, WATCH};
    if [ROOTS, CANCEL].contains(&cmd) {
        return Err(CallError::new("unsupported", format!("{cmd} is not served to a paired computer")));
    }
    let paths = ctx.principal.scoped(&api.core.paths);
    let err = |e: crate::fs::FsError| CallError::new(e.code(), e.to_string());
    let fs = crate::fs::open_for(&paths).map_err(err)?;
    match cmd {
        WATCH => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or("");
            Ok(json!({"watch": api.core.peer_links.serve_watch(id, &paths, &fs, path)?}))
        }
        UNWATCH => {
            let w = args.get("watch").and_then(Value::as_str).ok_or_else(|| CallError::new("bad_args", "os_fs_unwatch needs a watch"))?;
            api.core.peer_links.serve_unwatch(id, w)?;
            Ok(Value::Null)
        }
        _ => fs.call(cmd, args).map_err(err),
    }
}

// ---- the dialer -------------------------------------------------------------------------------------------------------------

impl ShellApi {
    /// PAIR-2: start dialing every pairing this computer dials (once per host; the host's boot calls it). A dial thread per
    /// pairing; a pairing added later starts on the next round (`peers.reconnectMinMs`) or at once from `os_peer_add`.
    pub fn start_peer_links(&self) {
        let links = self.core.peer_links.clone();
        if links.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(me) = self.arc() else { return };
        let me = Arc::downgrade(&me);
        let every = Duration::from_millis(links.settings.reconnect_min_ms.max(1));
        let _ = std::thread::Builder::new().name("bos-peer-links".into()).spawn(move || loop {
            match me.upgrade() {
                Some(api) => {
                    api.dial_peers();
                    // SEC-LAND-1: a package whose sender never came back does not stay.
                    crate::peerupdate::far::drop_stale(&api);
                }
                None => return,
            }
            std::thread::sleep(every);
        });
    }

    /// SESSION-END-2: the openings `which` picks are over (their person signed out here): the computers they were opened on are told now,
    /// or at the next contact.
    pub fn end_openings(&self, which: impl Fn(&crate::peeropenings::Opening) -> bool) {
        for peer in self.core.peers.openings.end(which) {
            self.tell_ended(&peer);
        }
    }

    /// Tell pairing `id`'s other computer which openings are over, on a thread of its own (one per pairing). Told = it answered, or it
    /// says something that means there is nothing left to end. Anything else is tried again every `peers.reconnectMaxMs` while the
    /// link is up; a link that comes up starts it again.
    pub(crate) fn tell_ended(&self, id: &str) {
        let links = self.core.peer_links.clone();
        if self.core.peers.openings.owed(id).is_empty() {
            return;
        }
        if let Some(more) = lock(&links.telling).get_mut(id) {
            *more = true;
            return;
        }
        let Some(me) = self.arc() else { return };
        let me = Arc::downgrade(&me);
        lock(&links.telling).insert(id.to_string(), false);
        let (links2, id2) = (links.clone(), id.to_string());
        let spawned = std::thread::Builder::new().name("bos-peer-end".into()).spawn(move || {
            let (poll, pause) = (Duration::from_millis(links2.settings.poll_ms.max(1)), Duration::from_millis(links2.settings.reconnect_max_ms.max(1)));
            loop {
                if let Some(more) = lock(&links2.telling).get_mut(&id2) {
                    *more = false;
                }
                let owed = me.upgrade().map(|a| a.core.peers.openings.owed(&id2)).unwrap_or_default();
                let mut told = owed.is_empty();
                if !told {
                    told = match links2.call(&id2, DESKTOP_END, json!({"openings": owed})) {
                        Ok(_) => true,
                        // An older computer, its `desktop` switch off, no such pairing there: no session of ours is left to end by name.
                        Err(e) => matches!(e.code.as_str(), "unsupported" | "permission" | "unpaired" | "not_found"),
                    };
                    if let Some(a) = me.upgrade().filter(|_| told) {
                        a.core.peers.openings.told(&owed);
                    }
                }
                let until = Instant::now() + pause;
                let more = || lock(&links2.telling).get(&id2) == Some(&true);
                while !told && !more() && me.strong_count() > 0 && links2.is_online(&id2) && Instant::now() < until {
                    std::thread::sleep(poll);
                }
                let mut t = lock(&links2.telling);
                if t.get(&id2) != Some(&true) && (told || me.strong_count() == 0 || !links2.is_online(&id2)) {
                    t.remove(&id2);
                    return;
                }
            }
        });
        if spawned.is_err() {
            lock(&links.telling).remove(id);
        }
    }

    /// A dial thread for each dialer pairing that has none.
    pub fn dial_peers(&self) {
        let Some(me) = self.arc() else { return };
        let links = self.core.peer_links.clone();
        let ids = self.core.peers.dialer_ids();
        for id in ids {
            if links.status(&id) == Status::Unpaired || !lock(&links.dialing).insert(id.clone()) {
                continue;
            }
            let (me, links2, id2) = (Arc::downgrade(&me), links.clone(), id.clone());
            if std::thread::Builder::new().name("bos-peer-dial".into()).spawn(move || dial_loop(me, links2, id2)).is_err() {
                lock(&links.dialing).remove(&id);
            }
        }
    }
}

/// Sleep `d` in poll slices; false when the pairing is gone or the host stopped meanwhile. PAIR-3: a Retry
/// ([`Links::reconnect`]) ends the wait at once.
fn wait(api: &Weak<ShellApi>, id: &str, d: Duration, poll: Duration) -> bool {
    let until = Instant::now() + d;
    loop {
        match api.upgrade() {
            Some(a) if a.core.peers.get(id).is_some() => {
                if lock(&a.core.peer_links.kicked).remove(id) {
                    return true;
                }
            }
            _ => return false,
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        std::thread::sleep(left.min(poll));
    }
}

/// Why opening the link failed.
enum DialError {
    /// The listener refused the bearer (401): it no longer knows this pairing.
    Refused,
    Failed,
}

fn dial_loop(api: Weak<ShellApi>, links: Arc<Links>, id: String) {
    let s = links.settings.clone();
    let poll = Duration::from_millis(s.poll_ms.max(1));
    let min = Duration::from_millis(s.reconnect_min_ms.max(1));
    let max = Duration::from_millis(s.reconnect_max_ms.max(s.reconnect_min_ms).max(1));
    let mut backoff = min;
    loop {
        let Some(a) = api.upgrade() else { break };
        let Some(peer) = a.core.peers.get(&id).filter(|p| p.side == Side::Dialer) else { break };
        if links.status(&id) == Status::Unpaired {
            break;
        }
        // The secret: in memory, else from the pairing person's vault while it is unlocked (then kept for the process's life).
        let held = lock(&links.secrets).get(&id).cloned();
        let bearer = match held {
            Some(b) => b,
            None => {
                let vault = a.core.vault.for_user(&crate::UserId::new(&peer.uid).unwrap_or_else(|_| crate::UserId::owner()));
                match a.core.peers.dialer_bearer(&vault, &id) {
                    Ok(b) => {
                        lock(&links.secrets).insert(id.clone(), b.clone());
                        b
                    }
                    Err(e) if e.code == "locked" || e.code == "no_vault" => {
                        links.set_status(&id, Status::Locked);
                        drop(a);
                        if !wait(&api, &id, min, poll) {
                            break;
                        }
                        continue;
                    }
                    Err(_) => {
                        links.set_status(&id, Status::Offline);
                        drop(a);
                        if !wait(&api, &id, max, poll) {
                            break;
                        }
                        continue;
                    }
                }
            }
        };
        let url = peer.url.clone().unwrap_or_default();
        lock(&links.kicked).remove(&id);
        links.set_status(&id, Status::Connecting);
        drop(a);
        match connect(&url, &bearer, &s) {
            Ok(ws) => {
                backoff = min;
                if run(&api, &links, &id, ws, false) == Status::Unpaired {
                    break;
                }
            }
            Err(DialError::Refused) => {
                links.set_status(&id, Status::Unpaired);
                break;
            }
            Err(DialError::Failed) => {
                links.set_status(&id, Status::Offline);
                if !wait(&api, &id, backoff, poll) {
                    break;
                }
                backoff = (backoff * 2).min(max);
            }
        }
        if links.status(&id) == Status::Unpaired {
            break;
        }
    }
    lock(&links.dialing).remove(&id);
}

/// Open `<url>/v1/peer` with the bearer: `https` over TLS (the web roots, as every outbound call of the host), `http` only on
/// loopback (the pairing's address was checked by `peers::check_url`).
fn connect(url: &str, bearer: &str, s: &Settings) -> Result<Ws, DialError> {
    let u = url::Url::parse(url).map_err(|_| DialError::Failed)?;
    let tls = match u.scheme() {
        "https" => true,
        "http" => false,
        _ => return Err(DialError::Failed),
    };
    let host = u.host_str().ok_or(DialError::Failed)?.to_string();
    let port = u.port_or_known_default().ok_or(DialError::Failed)?;
    let timeout = Duration::from_millis(s.call_timeout_ms.max(1));
    let addr = (host.trim_start_matches('[').trim_end_matches(']'), port).to_socket_addrs().map_err(|_| DialError::Failed)?.next().ok_or(DialError::Failed)?;
    let tcp = TcpStream::connect_timeout(&addr, timeout).map_err(|_| DialError::Failed)?;
    // The handshake waits at most the call timeout; afterwards reads wait one poll.
    let _ = tcp.set_read_timeout(Some(timeout));
    let _ = tcp.set_write_timeout(Some(timeout));
    let _ = tcp.set_nodelay(true);
    let stream: Box<dyn Conn> = if tls {
        let name = rustls::pki_types::ServerName::try_from(host.trim_start_matches('[').trim_end_matches(']').to_string()).map_err(|_| DialError::Failed)?;
        let conn = rustls::ClientConnection::new(crate::tls::web_client_config(), name).map_err(|_| DialError::Failed)?;
        Box::new(rustls::StreamOwned::new(conn, Polled(tcp)))
    } else {
        Box::new(Polled(tcp))
    };
    let authority = match u.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.clone(),
    };
    let target = format!("{}://{authority}{}{LINK_ROUTE}", if tls { "wss" } else { "ws" }, u.path().trim_end_matches('/'));
    let mut req = tungstenite::client::IntoClientRequest::into_client_request(target.as_str()).map_err(|_| DialError::Failed)?;
    let auth = format!("Bearer {bearer}");
    req.headers_mut().insert("Authorization", auth.parse().map_err(|_| DialError::Failed)?);
    match tungstenite::client::client_with_config(req, stream, Some(ws_config(s.max_frame_bytes))) {
        Ok((ws, _)) => {
            let _ = ws.get_ref().set_poll(Duration::from_millis(s.poll_ms.max(1)));
            Ok(ws)
        }
        Err(tungstenite::HandshakeError::Failure(tungstenite::Error::Http(r))) if r.status().as_u16() == UNAUTHORIZED => Err(DialError::Refused),
        Err(_) => Err(DialError::Failed),
    }
}

/// The status a listener answers a bearer it does not know.
const UNAUTHORIZED: u16 = 401;
