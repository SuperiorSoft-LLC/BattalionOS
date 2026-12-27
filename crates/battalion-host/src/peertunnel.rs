// SPDX-License-Identifier: MPL-2.0
//! SWITCH-2: open a paired computer that has no address this one reaches (a PC behind a home router, seen from a server) by
//! carrying its desktop over the pairing link the PC already holds open (docs/pairing.md section 12).
//!
//! **Who is who.** The **near** side shows the desktop (it is the listener: it never dials the other one). The **far** side is the
//! computer whose desktop is shown (the dialer). The near side's own gateway serves the far desktop on an origin of its own,
//! `http(s)://peer-<id>.<host>` (the same subdomain scheme as app hosts), and each browser connection made to that origin becomes
//! one **stream** over the link; the far side opens a loopback connection to its own gateway for it and pipes the bytes both ways.
//! HTTP and the page's `/v1/ws` socket travel the same way: the far gateway sees an ordinary request.
//!
//! **Frames** (beside the call frames of [`crate::peerlink`]). `o` is true when the SENDER opened the stream (each side numbers the
//! streams it opens, so the pair `(o, sid)` names one):
//!
//! ```text
//! {"tun": "open",  "sid": 3, "head": {"method", "target", "headers": [[name, value]], "upgrade"}}   near -> far
//! {"tun": "ready", "sid": 3}                     far -> near: its gateway took the connection; bytes may flow
//! {"tun": "ack",   "sid": 3, "o": .., "n": N}    N more bytes were written out at this end (flow control)
//! {"tun": "end",   "sid": 3, "o": ..}            no more bytes from this end
//! {"tun": "reset", "sid": 3, "o": .., "code", "error"}   the stream is over (a refusal before `ready`, or a failure)
//! binary: [o: u8][sid: u32 big-endian][bytes]    a piece of the stream (at most `peers.tunnelChunkBytes`)
//! ```
//!
//! **Limits** (the `peers` settings): `tunnelMaxStreams` streams per link each way, `tunnelWindowBytes` in flight per stream before
//! the other end acks (so a slow browser never fills the far computer's memory), `tunnelChunkBytes` per frame (always below
//! `maxFrameBytes`), `tunnelMaxBodyBytes` per request body, `tunnelIdleMs` with nothing either way closes a stream. A link that goes
//! down ends every stream on it at once.
//!
//! **Who may use it.** The far side checks its `desktop` grant ([`crate::peers::DESKTOP_TUNNEL`]) and the person who paired there
//! for every stream, and only ever connects to its own gateway's loopback address. Its gateway still asks for a session (the
//! SWITCH-1 one-time ticket signs the person in). The near side lets a browser in only with a tunnel sign-in of its own: a one-time
//! **enter** token in the address `os_peer_open` answers, traded once for an `HttpOnly` cookie on the tunnel origin, bound to the
//! near person (and their browser session) who opened it. A page of any other origin is refused.

use crate::peerlink::CallError;
use crate::peers::Settings;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{self, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tungstenite::Message;

/// The first label of the near side's tunnel origin for pairing `<id>`: `peer-<id>.<host>`.
pub const LABEL_PREFIX: &str = "peer-";
/// The near side's path that trades a one-time enter token for the tunnel cookie (then sends the browser on to the far desktop).
pub const ENTER_PATH: &str = "/_bos/peer/enter";
/// The near side's tunnel cookie (on the tunnel origin only; never sent on to the far computer).
pub const COOKIE: &str = "bos_tun";
/// The header the far side adds to every request it hands its own gateway, carrying that gateway's key (so the gateway knows the
/// request came through the tunnel). Never taken from the near side: any copy it sends is dropped.
pub const GATEWAY_HEADER: &str = "x-bos-peer-tunnel";

/// TUNNEL-APPS-1: the header the near side tells the far gateway [`app_key`] in. A browser's own copy is dropped
/// (`battalion-server` `tunnel.rs`).
pub const APP_KEY_HEADER: &str = "x-bos-tunnel-app";

/// REMOTE-APPS-1: the near side says with it that it serves the far computer's apps at addresses of their own ([`label_app`]). A
/// browser's own copy is dropped, as of [`APP_KEY_HEADER`].
pub const APP_HOSTS_HEADER: &str = "x-bos-tunnel-hosts";

/// Between a pairing's label and the app's in the one label of an app's address through the link.
pub const APP_SEP: &str = "--";

/// The pairing and the far computer's own app label (`<app>--<uid>`) that a first label `peer-<id>--<app>--<uid>` names.
pub fn label_app(label: &str) -> Option<(&str, &str)> {
    let (peer, app) = label.split_once(APP_SEP)?;
    Some((label_peer(peer)?, app))
}

/// A request at an app's own address (the `host` header of `headers`).
fn at_app_host<'a>(mut headers: impl Iterator<Item = (&'a str, &'a str)>) -> bool {
    headers.any(|(n, v)| n == "host" && v.split_once('.').is_some_and(|(label, _)| label_app(label).is_some()))
}

/// Request headers never passed on (hop by hop, a proxy's, or this tunnel's own).
const DROPPED: &[&str] = &["connection", "keep-alive", "proxy-connection", "te", "trailer", "transfer-encoding", "forwarded", "x-forwarded-for", "x-forwarded-host", "x-forwarded-proto", "x-real-ip", GATEWAY_HEADER];

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn now_ms() -> u64 {
    crate::peers::now_ms()
}

/// What the link's reader hands a stream.
pub(crate) enum Chunk {
    Ready,
    Data(Vec<u8>),
    End,
    Reset(CallError),
}

/// One stream's state on this side.
pub(crate) struct Stream {
    inbox: mpsc::Sender<Chunk>,
    /// The bytes this side may still send before the other end acks.
    credit: Mutex<u64>,
    cv: Condvar,
    dead: AtomicBool,
    /// When a byte last moved either way (ms).
    last: AtomicU64,
}

impl Stream {
    fn touch(&self) {
        self.last.store(now_ms(), Ordering::SeqCst);
    }
    fn kill(&self, why: CallError) {
        if !self.dead.swap(true, Ordering::SeqCst) {
            let _ = self.inbox.send(Chunk::Reset(why));
        }
        self.cv.notify_all();
    }
}

/// The streams of one socket: `(opened here, sid)` -> stream.
#[derive(Default)]
pub(crate) struct Table {
    streams: Mutex<HashMap<(bool, u32), Arc<Stream>>>,
    next: AtomicU32,
}

impl Table {
    fn count(&self, mine: bool) -> usize {
        lock(&self.streams).keys().filter(|k| k.0 == mine).count()
    }

    fn add(&self, mine: bool, sid: u32, window: u64) -> (Arc<Stream>, mpsc::Receiver<Chunk>) {
        let (tx, rx) = mpsc::channel();
        let s = Arc::new(Stream { inbox: tx, credit: Mutex::new(window), cv: Condvar::new(), dead: AtomicBool::new(false), last: AtomicU64::new(now_ms()) });
        lock(&self.streams).insert((mine, sid), s.clone());
        (s, rx)
    }

    fn get(&self, mine: bool, sid: u32) -> Option<Arc<Stream>> {
        lock(&self.streams).get(&(mine, sid)).cloned()
    }

    fn remove(&self, mine: bool, sid: u32) {
        lock(&self.streams).remove(&(mine, sid));
    }

    /// The socket ended: every stream on it ends now.
    pub(crate) fn reset_all(&self) {
        let all: Vec<_> = lock(&self.streams).drain().map(|(_, s)| s).collect();
        for s in all {
            s.kill(CallError { code: "unreachable".into(), message: "the link to that computer closed".into() });
        }
    }

    /// A binary frame from the link: a piece of a stream.
    pub(crate) fn on_binary(&self, b: &[u8]) {
        let Some((o, sid, data)) = split_binary(b) else { return };
        if let Some(s) = self.get(!o, sid) {
            s.touch();
            let _ = s.inbox.send(Chunk::Data(data.to_vec()));
        }
    }

    /// A `tun` text frame other than `open` (which the link serves, it needs the shell). True when it was one.
    pub(crate) fn on_text(&self, v: &Value) -> bool {
        let Some(op) = v.get("tun").and_then(Value::as_str) else { return false };
        let Some(sid) = v.get("sid").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()) else { return true };
        let o = v.get("o").and_then(Value::as_bool).unwrap_or(false);
        // `ready` always concerns a stream this side opened.
        let mine = if op == "ready" { true } else { !o };
        let Some(s) = self.get(mine, sid) else { return true };
        match op {
            "ready" => {
                let _ = s.inbox.send(Chunk::Ready);
            }
            "ack" => {
                let n = v.get("n").and_then(Value::as_u64).unwrap_or(0);
                *lock(&s.credit) += n;
                s.touch();
                s.cv.notify_all();
            }
            "end" => {
                let _ = s.inbox.send(Chunk::End);
            }
            "reset" => {
                let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
                let code = Some(text("code")).filter(|c| !c.is_empty()).unwrap_or_else(|| "failed".into());
                self.remove(mine, sid);
                s.kill(CallError { code, message: text("error") });
            }
            _ => {}
        }
        true
    }
}

/// The first `left` bytes of `b` (all of them when it is shorter).
fn take(b: &[u8], left: u64) -> &[u8] {
    &b[..b.len().min(usize::try_from(left).unwrap_or(usize::MAX))]
}

fn binary(o: bool, sid: u32, data: &[u8]) -> Message {
    let mut b = Vec::with_capacity(data.len() + 5);
    b.push(u8::from(o));
    b.extend_from_slice(&sid.to_be_bytes());
    b.extend_from_slice(data);
    Message::binary(b)
}

fn split_binary(b: &[u8]) -> Option<(bool, u32, &[u8])> {
    let (&o, rest) = b.split_first()?;
    let sid = u32::from_be_bytes(rest.get(..4)?.try_into().ok()?);
    Some((o == 1, sid, &rest[4..]))
}

fn ctl(op: &str, sid: u32, o: bool, extra: Value) -> Message {
    let mut v = json!({"tun": op, "sid": sid, "o": o});
    if let (Some(m), Value::Object(e)) = (v.as_object_mut(), extra) {
        m.extend(e);
    }
    Message::text(v.to_string())
}

/// The frames a stream sends go out on its socket's queue (the link's writer sends them in order).
pub(crate) type Out = mpsc::Sender<Message>;

// ---- the pump: one stream between a local socket and the link ----------------------------------------------------------------

/// SESSION-END-2: a stream to an app's own process part (`.../_bos/proc/<token>/...` under an app's link address): the far gateway's
/// limits for such calls hold (`web.procCallMs`; a socket has none), so this link's idle time does not cut one that works in silence.
pub fn is_call(target: &str) -> bool {
    let path = target.split('?').next().unwrap_or(target);
    path.strip_prefix("/apps/~").and_then(|r| r.splitn(4, '/').nth(3)).is_some_and(|file| file.starts_with(PROC_SEGMENT))
}

/// What the rest of an app's address starts with when it means its process part.
pub const PROC_SEGMENT: &str = "_bos/proc/";

struct Pump<'a> {
    table: &'a Table,
    out: Out,
    stream: Arc<Stream>,
    /// This side opened the stream (the near side).
    mine: bool,
    sid: u32,
    s: &'a Settings,
    /// SESSION-END-2, near side: true while the session that opened this is locked ([`Carry::held`]).
    held: Option<Flag>,
    /// Near side: true when that session is over ([`Carry::closed`]).
    closed: Option<Flag>,
    /// FAR-LOCK-1: when the far side was last told that this end is still there ([`Pump::stay`]).
    told: AtomicU64,
    /// [`is_call`], or anything at an app's own address ([`at_app_host`]): its events and slow answers are the app's business.
    call: bool,
    /// Near side, a call: the browser went away while the session was locked; the app finishes and its answer goes nowhere.
    left: AtomicBool,
    /// SEC-REVIEW-2, near side: a byte of the answer went to the browser.
    answered: AtomicBool,
}

impl Pump<'_> {
    /// The stream ended, or the session it belongs to.
    fn over(&self) -> bool {
        self.stream.dead.load(Ordering::SeqCst) || self.session_over()
    }

    fn session_over(&self) -> bool {
        self.closed.as_ref().is_some_and(|c| c())
    }

    fn is_held(&self) -> bool {
        self.held.as_ref().is_some_and(|h| h())
    }

    /// A call's request has gone whole: wait for its answer, and end the call when the browser goes away first. Nothing says `end` to
    /// the far gateway, which would take it for the browser leaving.
    fn watch(&self, sock: &TcpStream) {
        let mut buf = [0u8; 1024];
        while !self.over() {
            if self.left.load(Ordering::SeqCst) {
                std::thread::sleep(self.poll());
                continue;
            }
            match crate::sockwait::read(sock, &mut buf) {
                Ok(n) if n > 0 => {}
                Err(e) if crate::sockwait::timed_out(&e) || e.kind() == io::ErrorKind::Interrupted => {}
                // Locking sends the page to the unlock screen: its calls are let finish, as without a link.
                _ if self.is_held() => self.left.store(true, Ordering::SeqCst),
                _ => break,
            }
        }
        self.fail("closed", "the browser went away");
    }

    /// While the session is locked the stream is not idle, whether something waits on it or not: the far side is told now and then that
    /// this end is still there, so it does not take the wait for a dead stream.
    fn stay(&self) {
        self.stream.touch();
        let (now, told) = (now_ms(), self.told.load(Ordering::SeqCst));
        let due = now.saturating_sub(told) >= self.s.tunnel_idle_ms / 4; // not-a-limit: a quarter, well within the idle time
        if due && self.told.compare_exchange(told, now, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            let _ = self.out.send(ctl("ack", self.sid, self.mine, json!({"n": 0})));
        }
    }

    /// While the session is locked, nothing more goes to the browser or (a socket) comes from it. False: the stream is over.
    fn wait_held(&self) -> bool {
        while self.is_held() && !self.left.load(Ordering::SeqCst) {
            if self.over() {
                return false;
            }
            self.stay();
            std::thread::sleep(self.poll());
        }
        // FAR-LOCK-1: the lock also ends when another person signs in; what waited is not theirs.
        !self.session_over()
    }

    fn idle(&self) -> bool {
        !self.call && now_ms().saturating_sub(self.stream.last.load(Ordering::SeqCst)) >= self.s.tunnel_idle_ms.max(1)
    }

    fn poll(&self) -> Duration {
        Duration::from_millis(self.s.poll_ms.max(1))
    }

    /// Send `data` to the other end in pieces, each once the other end has room for it. False when the stream ended meanwhile.
    fn send(&self, mut data: &[u8]) -> bool {
        let chunk = self.s.tunnel_chunk_bytes.clamp(1, self.s.max_frame_bytes.saturating_sub(16).max(1));
        while !data.is_empty() {
            let n = data.len().min(chunk);
            {
                let mut credit = lock(&self.stream.credit);
                while *credit < n as u64 {
                    if self.stream.dead.load(Ordering::SeqCst) {
                        return false;
                    }
                    if self.idle() {
                        drop(credit);
                        self.fail("timeout", "nothing came or went on this connection for too long, so it was closed");
                        return false;
                    }
                    credit = self.stream.cv.wait_timeout(credit, self.poll()).map(|(g, _)| g).unwrap_or_else(|p| p.into_inner().0);
                }
                *credit -= n as u64;
            }
            if self.out.send(binary(self.mine, self.sid, &data[..n])).is_err() {
                return false;
            }
            self.stream.touch();
            data = &data[n..];
        }
        true
    }

    /// End the stream with a reset to the other end.
    fn fail(&self, code: &str, error: &str) {
        let _ = self.out.send(ctl("reset", self.sid, self.mine, json!({"code": code, "error": error})));
        self.stream.kill(CallError { code: code.into(), message: error.into() });
    }

    /// Local socket -> link: `first` then what the socket reads, until it ends or `limit` bytes went (then `end`).
    fn upstream(&self, sock: &TcpStream, first: &[u8], limit: Option<u64>) {
        let mut left = limit.unwrap_or(u64::MAX);
        let head = take(first, left);
        if !self.send(head) {
            return;
        }
        left -= head.len() as u64;
        let _ = sock.set_read_timeout(Some(self.poll()));
        let mut buf = vec![0u8; self.s.tunnel_chunk_bytes.max(1)];
        while left > 0 {
            if self.over() {
                return;
            }
            match crate::sockwait::read(sock, &mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    // A socket's frames are the person acting: not while locked. (A request's body belongs to what was asked before.)
                    if limit.is_none() && !self.wait_held() {
                        return;
                    }
                    let piece = take(&buf[..n], left);
                    if !self.send(piece) {
                        return;
                    }
                    left -= piece.len() as u64;
                }
                Err(e) if crate::sockwait::timed_out(&e) || e.kind() == io::ErrorKind::Interrupted => {
                    if self.idle() {
                        self.fail("timeout", "nothing came or went on this connection for too long, so it was closed");
                        return;
                    }
                }
                Err(_) => {
                    self.fail("io", "the connection broke");
                    return;
                }
            }
        }
        if self.call && self.mine && limit.is_some() {
            return self.watch(sock);
        }
        let _ = self.out.send(ctl("end", self.sid, self.mine, json!({})));
    }

    /// Near side: the stream is over and the browser got nothing of it. It is left open for the caller to say why.
    fn unanswered(&self) -> bool {
        self.mine && !self.answered.load(Ordering::SeqCst) && !self.session_over()
    }

    /// Link -> local socket, until the other end says `end` (then the socket's write side closes) or the stream ends. Why it ended, when
    /// the browser got nothing of it ([`Pump::unanswered`]).
    fn downstream(&self, mut sock: &TcpStream, rx: mpsc::Receiver<Chunk>) -> Option<CallError> {
        loop {
            match rx.recv_timeout(self.poll()) {
                Ok(Chunk::Data(b)) => {
                    if !self.wait_held() {
                        let _ = sock.shutdown(Shutdown::Both);
                        return None;
                    }
                    self.answered.store(true, Ordering::SeqCst);
                    if !self.left.load(Ordering::SeqCst) && sock.write_all(&b).is_err() {
                        self.fail("io", "the connection broke");
                        return None;
                    }
                    self.stream.touch();
                    let _ = self.out.send(ctl("ack", self.sid, self.mine, json!({"n": b.len()})));
                }
                Ok(Chunk::End) => {
                    if self.unanswered() {
                        return Some(CallError { code: "no_answer".into(), message: "that computer closed the request without an answer".into() });
                    }
                    let _ = sock.flush();
                    let _ = sock.shutdown(Shutdown::Write);
                    return None;
                }
                Ok(Chunk::Ready) => {}
                Ok(Chunk::Reset(why)) if self.unanswered() => return Some(why),
                Ok(Chunk::Reset(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let _ = sock.shutdown(Shutdown::Both);
                    return None;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if self.session_over() {
                        let _ = sock.shutdown(Shutdown::Both);
                        return None;
                    }
                    if self.is_held() {
                        self.stay();
                        continue;
                    }
                    // SEC-REVIEW-2: over is not the end here. What came before the end may have arrived since the wait ran out, and a
                    // stream that is over always has its reset in the inbox, last ([`Stream::kill`]): read on to it.
                    if !self.stream.dead.load(Ordering::SeqCst) && self.idle() {
                        // Its reset comes next.
                        self.fail("timeout", "nothing came or went on this connection for too long, so it was closed");
                    }
                }
            }
        }
    }

    /// Run both directions until the stream is over, then forget it and tell the other end (a stream the other end still holds,
    /// say a body it was sending when the answer came, ends there too). `answer_in`: plain HTTP on the near side, where the
    /// answer coming in completes the exchange (nothing more is read from the browser). An error: the near side's browser got nothing, and
    /// its connection is still open for the caller's answer.
    fn run(self, sock: TcpStream, rx: mpsc::Receiver<Chunk>, first: Vec<u8>, limit: Option<u64>, answer_in: bool) -> Result<(), CallError> {
        // Both directions use this very socket. SESSION-END-2: a clone of one that was just connected can think it is not connected yet
        // (Windows): its shutdown failed, and a closed window's desktop stayed open on the other computer for up to a minute.
        let unanswered = std::thread::scope(|scope| {
            let up = scope.spawn(|| self.upstream(&sock, &first, limit));
            let unanswered = self.downstream(&sock, rx);
            if answer_in || unanswered.is_some() {
                self.stream.dead.store(true, Ordering::SeqCst);
                self.stream.cv.notify_all();
            }
            let _ = up.join();
            unanswered
        });
        // TUNNEL-APPS-1: the browser may still be sending a body that was answered unread: its side is left open for the gateway to
        // read out, or the answer could be lost (`battalion-server` `http::drain`).
        if unanswered.is_none() {
            let _ = sock.shutdown(if answer_in { Shutdown::Write } else { Shutdown::Both });
        }
        self.stream.dead.store(true, Ordering::SeqCst);
        self.table.remove(self.mine, self.sid);
        let _ = self.out.send(ctl("reset", self.sid, self.mine, json!({"code": "closed", "error": "the stream is over"})));
        unanswered.map_or(Ok(()), Err)
    }
}

// ---- the near side: a browser connection becomes a stream ------------------------------------------------------------------------

/// The request a browser made on the tunnel origin, as the far gateway is to get it.
pub struct Head {
    pub method: String,
    /// The path and query (`/v1/ws?since=3`).
    pub target: String,
    /// Header names in lower case; the tunnel's own cookie already taken out.
    pub headers: Vec<(String, String)>,
    /// A WebSocket upgrade (the bytes then flow both ways until a side closes).
    pub upgrade: bool,
}

/// The browser's side of a stream, as the near gateway hands it over.
pub struct Carry {
    pub client: TcpStream,
    /// The bytes read past the request's head.
    pub first: Vec<u8>,
    /// The request body's length (plain HTTP; `None` for a socket).
    pub limit: Option<u64>,
    /// SESSION-END-2: true while the session that opened the other computer is locked, or this computer's own screen (FAR-LOCK-1): the
    /// stream stays open and nothing passes.
    pub held: Flag,
    /// True when that session is over: the stream ends, also while held.
    pub closed: Flag,
}

/// Something asked each time a piece of a stream is about to pass.
pub type Flag = Arc<dyn Fn() -> bool + Send + Sync>;

/// Near side: carry the browser connection `c` (its head `head`) to the far computer of the socket `out`/`table`, and the answer back.
/// An error before any byte went back to the browser is returned (the caller answers it); afterwards a failure just closes the
/// connection.
pub(crate) fn relay(table: &Table, out: Out, s: &Settings, head: &Head, c: Carry) -> Result<(), CallError> {
    let Carry { client, first, limit, held, closed } = c;
    if table.count(true) >= s.tunnel_max_streams.max(1) {
        return Err(CallError { code: "busy".into(), message: "too many connections to that computer are open at once. Close a window and try again".into() });
    }
    let sid = table.next.fetch_add(1, Ordering::SeqCst);
    let (stream, rx) = table.add(true, sid, s.tunnel_window_bytes.max(1));
    let h = json!({"method": head.method, "target": head.target, "headers": head.headers, "upgrade": head.upgrade});
    if out.send(Message::text(json!({"tun": "open", "sid": sid, "head": h}).to_string())).is_err() {
        table.remove(true, sid);
        return Err(CallError { code: "unreachable".into(), message: "that computer is offline".into() });
    }
    let until = Instant::now() + Duration::from_millis(s.call_timeout_ms.max(1));
    loop {
        match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Chunk::Ready) => break,
            Ok(Chunk::Reset(e)) => {
                table.remove(true, sid);
                return Err(e);
            }
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = out.send(ctl("reset", sid, true, json!({"code": "timeout", "error": "no answer"})));
                table.remove(true, sid);
                return Err(CallError { code: "timeout".into(), message: "that computer did not answer in time".into() });
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                table.remove(true, sid);
                return Err(CallError { code: "unreachable".into(), message: "that computer is offline".into() });
            }
        }
    }
    // SEC-REVIEW-2: from here on an ending without a byte used to close the browser's connection without a word.
    let pump = Pump { table, out, stream, mine: true, sid, s, held: Some(held), closed: Some(closed), told: AtomicU64::new(now_ms()), call: is_call(&head.target) || at_app_host(head.headers.iter().map(|(n, v)| (n.as_str(), v.as_str()))), left: AtomicBool::new(false), answered: AtomicBool::new(false) };
    pump.run(client, rx, first, limit, !head.upgrade).inspect_err(|e| {
        // Never the address: an app page's carries its token.
        crate::oslog::line(format!("peers: a {} through the link ended without an answer: {}", head.method, e.message));
    })
}

// ---- the far side: a stream becomes a connection to this computer's own gateway ---------------------------------------------

/// This computer's own gateway, as the far side of a tunnel reaches it: its address and the key its requests are marked with.
#[derive(Clone)]
pub struct Gateway {
    pub addr: SocketAddr,
    pub key: String,
}

impl Gateway {
    /// Where a loopback connection reaches it (a gateway listening on every address is reached on loopback).
    pub fn local_addr(&self) -> SocketAddr {
        let mut a = self.addr;
        if a.ip().is_unspecified() {
            a.set_ip(if a.is_ipv4() { std::net::Ipv4Addr::LOCALHOST.into() } else { std::net::Ipv6Addr::LOCALHOST.into() });
        }
        a
    }
}

fn token_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c)
}

/// The request head the far gateway gets: the near request's line and headers (checked: no line break, no hop-by-hop header, no
/// proxy header, never this tunnel's own marker), plus the marker with this gateway's key. `None` when the head is not well formed.
fn far_head(v: &Value, key: &str) -> Option<(String, bool)> {
    let method = v.get("method")?.as_str()?;
    let target = v.get("target")?.as_str()?;
    let upgrade = v.get("upgrade").and_then(Value::as_bool).unwrap_or(false);
    if method.is_empty() || !method.bytes().all(|c| c.is_ascii_uppercase()) || !target.starts_with('/') || target.bytes().any(|c| c <= b' ' || c == 0x7f) {
        return None;
    }
    let mut head = format!("{method} {target} HTTP/1.1\r\n");
    for h in v.get("headers")?.as_array()? {
        let (n, val) = (h.get(0)?.as_str()?.to_ascii_lowercase(), h.get(1)?.as_str()?);
        if n.is_empty() || !n.bytes().all(token_char) || val.contains(['\r', '\n', '\0']) {
            return None;
        }
        if DROPPED.contains(&n.as_str()) || (!upgrade && n == "upgrade") {
            continue;
        }
        head.push_str(&format!("{n}: {val}\r\n"));
    }
    head.push_str(&format!("{GATEWAY_HEADER}: {key}\r\n"));
    head.push_str(if upgrade { "connection: Upgrade\r\n\r\n" } else { "connection: close\r\n\r\n" });
    Some((head, upgrade))
}

/// Far side: serve the stream `sid` the near side opened (its `open` frame `v`), once the caller checked the grant and the person.
/// Registered before this returns, so its first bytes find it; the connection to this computer's gateway runs on its own thread.
pub(crate) fn serve_open(table: &Arc<Table>, out: Out, s: &Settings, gateway: Option<Gateway>, sid: u32, v: &Value, allowed: Result<(), CallError>) {
    let refuse = |code: &str, error: String| {
        let _ = out.send(ctl("reset", sid, false, json!({"code": code, "error": error})));
    };
    if let Err(e) = allowed {
        return refuse(&e.code, e.message);
    }
    if table.count(false) >= s.tunnel_max_streams.max(1) {
        return refuse("busy", "too many connections to that computer are open at once. Close a window and try again".into());
    }
    let Some(gw) = gateway else {
        return refuse("not_available", "Browser access is off on that computer, so its desktop is not served: turn it on there".into());
    };
    let call = v.pointer("/head/target").and_then(Value::as_str).is_some_and(is_call)
        || at_app_host(v.pointer("/head/headers").and_then(Value::as_array).into_iter().flatten().filter_map(|h| Some((h.get(0)?.as_str()?, h.get(1)?.as_str()?))));
    let Some((head, upgrade)) = v.get("head").and_then(|h| far_head(h, &gw.key)) else {
        return refuse("bad_frame", "the desktop request is not well formed".into());
    };
    let (stream, rx) = table.add(false, sid, s.tunnel_window_bytes.max(1));
    let (table2, s) = (table.clone(), s.clone());
    let spawned = std::thread::Builder::new().name("bos-peer-tunnel".into()).spawn(move || {
        let table = table2;
        let pump = Pump { table: &table, out: out.clone(), stream, mine: false, sid, s: &s, held: None, closed: None, told: AtomicU64::new(0), call, left: AtomicBool::new(false), answered: AtomicBool::new(false) };
        let refused = |pump: &Pump| {
            pump.fail("not_available", "that computer's desktop does not answer (its Browser access gateway)");
            pump.table.remove(false, sid);
        };
        let Ok(mut sock) = TcpStream::connect_timeout(&gw.local_addr(), Duration::from_millis(s.call_timeout_ms.max(1))) else { return refused(&pump) };
        let _ = sock.set_nodelay(true);
        if sock.write_all(head.as_bytes()).is_err() {
            return refused(&pump);
        }
        let _ = out.send(Message::text(json!({"tun": "ready", "sid": sid}).to_string()));
        // The gateway's answer goes back until it closes; the near side's bytes (a body, a socket's frames) come in as they arrive.
        // Here the answer goes OUT, so the request ending ends nothing.
        let _ = pump.run(sock, rx, Vec::new(), None, false);
    });
    if spawned.is_err() {
        // No thread for it: the near side hears nothing and times out; the slot is freed now.
        table.remove(false, sid);
    }
    let _ = upgrade;
}

// ---- the near side's sign-in: one-time enter tokens and the tunnel cookie ------------------------------------------------------

/// Who a tunnel sign-in is for: the near person, their browser session (its hash; `None` for the desktop's own window or login off)
/// and the pairing whose desktop it opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub uid: String,
    pub session: Option<String>,
    pub peer: String,
}

/// The near side's tunnel sign-ins, in memory (only hashes): one-time enter tokens (`peers.desktopTicketTtlMs`, at most
/// `peers.maxDesktopTickets`) and the cookies they were traded for (at most `peers.tunnelMaxCookies`, the oldest dropped first).
#[derive(Default)]
pub struct Tokens {
    enters: Mutex<Vec<(String, Entry, u64)>>,
    cookies: Mutex<Vec<Cookie>>,
}

/// One tunnel cookie kept: its hash, who it is for, and its [`app_key`].
struct Cookie {
    hash: String,
    entry: Entry,
    app_key: String,
}

/// TUNNEL-APPS-1: what the far computer makes the page addresses of this tunnel sign-in's apps from ([`app_token`]). Made from the
/// cookie, which cannot be had back from it.
pub fn app_key(cookie: &str) -> String {
    hash(&format!("bos-tunnel-app\0{}", cookie.trim()))
}

/// TUNNEL-APPS-1: the near side's half of an app page's address through the link: it lets a request with no cookie fetch the files of
/// `uid`'s app `app` there, and nothing else. An app's page is sandboxed, so its scripts and styles are asked for without a cookie.
/// The far side makes it, the near side makes it again to check it; neither keeps it.
pub fn app_token(key: &str, uid: &str, app: &str) -> String {
    hash(&format!("bos-tunnel-page\0{key}\0{uid}\0{app}"))
}

fn hash(t: &str) -> String {
    crate::pairing::hex(&crate::pairing::sha256(t.trim()))
}

fn new_token() -> String {
    crate::pairing::random_symbols(crate::pairing::SECRET_ALPHABET, crate::pairing::SECRET_SIZE)
}

impl Tokens {
    /// A one-time enter token for `e` and when it expires.
    pub fn mint_enter(&self, e: Entry, s: &Settings, now: u64) -> (String, u64) {
        let t = new_token();
        let expires = now.saturating_add(s.desktop_ticket_ttl_ms);
        let mut g = lock(&self.enters);
        g.retain(|x| x.2 > now);
        while g.len() >= s.max_desktop_tickets.max(1) {
            g.remove(0);
        }
        g.push((hash(&t), e, expires));
        (t, expires)
    }

    /// Spend enter token `t` (gone after its first try, right or not): who it was for, when it was alive.
    pub fn spend_enter(&self, t: &str, now: u64) -> Option<Entry> {
        if !crate::pairing::secret_shaped(t.trim()) {
            return None;
        }
        let h = hash(t);
        let mut g = lock(&self.enters);
        let i = g.iter().position(|x| crate::pairing::same(x.0.as_bytes(), h.as_bytes()))?;
        let (_, e, expires) = g.remove(i);
        (expires > now).then_some(e)
    }

    /// A tunnel cookie for `e`.
    pub fn mint_cookie(&self, e: Entry, s: &Settings) -> String {
        let t = new_token();
        let mut g = lock(&self.cookies);
        while g.len() >= s.tunnel_max_cookies.max(1) {
            g.remove(0);
        }
        g.push(Cookie { hash: hash(&t), entry: e, app_key: app_key(&t) });
        t
    }

    /// Who tunnel cookie `t` is for.
    pub fn cookie(&self, t: &str) -> Option<Entry> {
        if !crate::pairing::secret_shaped(t.trim()) {
            return None;
        }
        let h = hash(t);
        lock(&self.cookies).iter().find(|x| crate::pairing::same(x.hash.as_bytes(), h.as_bytes())).map(|x| x.entry.clone())
    }

    /// TUNNEL-APPS-1: who the tunnel sign-in is for that `token` ([`app_token`]) of `uid`'s app `app` on pairing `peer` was made from.
    pub fn app(&self, peer: &str, token: &str, uid: &str, app: &str) -> Option<Entry> {
        let of = |c: &&Cookie| c.entry.peer == peer && crate::pairing::same(app_token(&c.app_key, uid, app).as_bytes(), token.as_bytes());
        lock(&self.cookies).iter().find(of).map(|c| c.entry.clone())
    }

    /// Drop cookie `t` (its session ended or its person changed).
    pub fn drop_cookie(&self, t: &str) {
        let h = hash(t);
        lock(&self.cookies).retain(|x| x.hash != h);
    }

    /// SESSION-END-2: person `uid` signed out of this computer's own screen: the sign-ins its window opened go.
    pub fn forget_window(&self, uid: &str) {
        let theirs = |e: &Entry| e.session.is_none() && e.uid == uid;
        lock(&self.enters).retain(|x| !theirs(&x.1));
        lock(&self.cookies).retain(|x| !theirs(&x.entry));
    }

    /// Pairing `id` is gone: every sign-in for it goes.
    pub fn forget_peer(&self, id: &str) {
        lock(&self.enters).retain(|x| x.1.peer != id);
        lock(&self.cookies).retain(|x| x.entry.peer != id);
    }
}

/// Where the caller's page reached this computer's gateway, for the tunnel origin `scheme://peer-<id>.<base><port>` (`base`: the
/// host name app hosts hang under, `localhost` for a loopback address).
#[derive(Clone, Debug)]
pub struct Site {
    pub scheme: String,
    pub base: String,
    pub port: String,
}

/// The origin the near side serves pairing `id`'s desktop on, for a shell reached at `scheme://<base><port>`.
pub fn origin(scheme: &str, id: &str, base: &str, port: &str) -> String {
    format!("{scheme}://{LABEL_PREFIX}{id}.{base}{port}")
}

/// The pairing id a tunnel host's first label names (`peer-<id>`), or None.
pub fn label_peer(label: &str) -> Option<&str> {
    label.strip_prefix(LABEL_PREFIX).filter(|id| crate::peers::valid_id(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_frames_carry_their_stream() {
        let Message::Binary(b) = binary(true, 7, b"abc") else { panic!() };
        assert_eq!(split_binary(&b), Some((true, 7, &b"abc"[..])));
        assert_eq!(split_binary(&[0, 0, 0]), None);
    }

    #[test]
    fn the_far_head_keeps_the_request_and_drops_what_it_must() {
        let v = json!({"method": "GET", "target": "/v1/ws?since=2", "upgrade": true, "headers": [
            ["Host", "peer-p1.localhost:9"], ["origin", "http://peer-p1.localhost:9"], ["x-bos-peer-tunnel", "forged"],
            ["x-forwarded-for", "1.2.3.4"], ["upgrade", "websocket"], ["connection", "Upgrade"], ["cookie", "bos_sid=x"]]});
        let (h, up) = far_head(&v, "key1").unwrap();
        assert!(up);
        assert!(h.starts_with("GET /v1/ws?since=2 HTTP/1.1\r\nhost: peer-p1.localhost:9\r\n"), "{h}");
        assert!(h.contains("upgrade: websocket") && h.contains("cookie: bos_sid=x") && h.ends_with("x-bos-peer-tunnel: key1\r\nconnection: Upgrade\r\n\r\n"), "{h}");
        assert!(!h.contains("forged") && !h.contains("1.2.3.4"), "{h}");
        // A line break, a bad method or target: refused.
        assert!(far_head(&json!({"method": "GET", "target": "/", "headers": [["a", "b\r\nc: d"]]}), "k").is_none());
        assert!(far_head(&json!({"method": "G T", "target": "/", "headers": []}), "k").is_none());
        assert!(far_head(&json!({"method": "GET", "target": "http://x/", "headers": []}), "k").is_none());
        assert!(far_head(&json!({"method": "GET", "target": "/ x", "headers": []}), "k").is_none());
    }

    #[test]
    fn an_enter_token_works_once_and_expires() {
        let t = Tokens::default();
        let s = Settings { desktop_ticket_ttl_ms: 100, max_desktop_tickets: 2, tunnel_max_cookies: 2, ..Settings::default() };
        let e = Entry { uid: "owner".into(), session: None, peer: "p".into() };
        let (a, _) = t.mint_enter(e.clone(), &s, 1000);
        assert_eq!(t.spend_enter(&a, 1050), Some(e.clone()));
        assert_eq!(t.spend_enter(&a, 1050), None, "spent");
        let (b, _) = t.mint_enter(e.clone(), &s, 1000);
        assert_eq!(t.spend_enter(&b, 1200), None, "expired");
        // The cap drops the oldest cookie.
        let c1 = t.mint_cookie(e.clone(), &s);
        let c2 = t.mint_cookie(e.clone(), &s);
        let c3 = t.mint_cookie(e.clone(), &s);
        assert!(t.cookie(&c1).is_none() && t.cookie(&c2).is_some() && t.cookie(&c3).is_some());
        // An app page's token: good for that sign-in, pairing, person and app only.
        let token = app_token(&app_key(&c3), "bob", "cal");
        assert_eq!(t.app("p", &token, "bob", "cal"), Some(e.clone()));
        for (peer, tok, uid, app) in [("q", token.as_str(), "bob", "cal"), ("p", token.as_str(), "ann", "cal"), ("p", token.as_str(), "bob", "notes"), ("p", "", "bob", "cal"), ("p", c3.as_str(), "bob", "cal")] {
            assert_eq!(t.app(peer, tok, uid, app), None, "{peer} {uid} {app}");
        }
        assert!(t.cookie(&token).is_none() && t.app("p", &app_token(&app_key(&c1), "bob", "cal"), "bob", "cal").is_none());
        t.drop_cookie(&c3);
        assert!(t.app("p", &token, "bob", "cal").is_none(), "it ends with the sign-in");
        t.forget_peer("p");
        assert!(t.cookie(&c2).is_none());
    }

    #[test]
    fn a_tunnel_label_names_a_pairing() {
        assert_eq!(label_peer("peer-abcdef123456"), Some("abcdef123456"));
        assert_eq!(label_peer("peer-short"), None);
        assert_eq!(label_peer("cal--owner"), None);
    }

    /// SEC-REVIEW-2: the far side took the request, then the stream ended before a byte of the answer came (the link broke, its gateway
    /// closed): the browser is told, it does not just see its connection close. Once a byte went out, nothing is added to it.
    #[test]
    fn a_stream_that_ends_before_its_answer_is_told_to_the_browser() {
        use std::io::Read;
        for (what, upgrade, frames, want) in [
            ("the link broke", false, vec!["reset"], Some("unreachable")),
            ("the link broke", true, vec!["reset"], Some("unreachable")),
            ("its gateway closed", false, vec!["end", "reset"], Some("no_answer")),
            ("half an answer", false, vec!["data", "reset"], None),
            ("a whole answer", false, vec!["data", "end", "reset"], None),
        ] {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let mut browser = TcpStream::connect(l.local_addr().unwrap()).unwrap();
            browser.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut here = l.accept().unwrap().0;
            let table = Table::default();
            let (out, _link) = mpsc::channel();
            let s = Settings { poll_ms: 5, ..Settings::default() };
            let head = Head { method: "GET".into(), target: "/".into(), headers: Vec::new(), upgrade };
            let carry = Carry { client: here.try_clone().unwrap(), first: Vec::new(), limit: (!upgrade).then_some(0), held: Arc::new(|| false), closed: Arc::new(|| false) };
            let r = std::thread::scope(|scope| {
                let r = scope.spawn(|| relay(&table, out, &s, &head, carry));
                while table.count(true) == 0 {
                    std::thread::sleep(Duration::from_millis(1));
                }
                assert!(table.on_text(&json!({"tun": "ready", "sid": 0})));
                for f in &frames {
                    match *f {
                        "data" => table.on_binary(&[0, 0, 0, 0, 0, b'h', b'i']),
                        "end" => assert!(table.on_text(&json!({"tun": "end", "sid": 0, "o": false}))),
                        _ => table.reset_all(),
                    }
                }
                r.join().unwrap()
            });
            assert_eq!(r.as_ref().err().map(|e| e.code.as_str()), want, "{what}, upgrade {upgrade}");
            // The caller's answer still reaches the browser.
            if want.is_some() {
                here.write_all(b"why").unwrap();
            }
            drop(here);
            let mut got = String::new();
            browser.read_to_string(&mut got).unwrap();
            assert_eq!(got, if want.is_some() { "why" } else { "hi" }, "{what}, upgrade {upgrade}");
        }
    }

    /// SEC-REVIEW-2: the wait for a piece runs out, and before this thread looks again the whole answer and the stream's end arrive (a busy
    /// PC, about once in 5000 requests). The stream is over then, but its answer still waits to be read: the browser gets all of it.
    #[test]
    fn an_answer_that_came_whole_is_not_lost_when_the_stream_is_already_over() {
        use std::io::Read;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut browser = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        browser.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let client = l.accept().unwrap().0;
        let table = Table::default();
        let (out, _link) = mpsc::channel();
        let s = Settings { poll_ms: 5, ..Settings::default() };
        let head = Head { method: "GET".into(), target: "/".into(), headers: Vec::new(), upgrade: false };
        let carry = Carry { client, first: Vec::new(), limit: Some(0), held: Arc::new(|| false), closed: Arc::new(|| false) };
        std::thread::scope(|scope| {
            let r = scope.spawn(|| relay(&table, out, &s, &head, carry));
            let stream = loop {
                match table.get(true, 0) {
                    Some(x) => break x,
                    None => std::thread::sleep(Duration::from_millis(1)),
                }
            };
            stream.inbox.send(Chunk::Ready).unwrap();
            // What that thread sees first: over. The rest is read after it.
            stream.dead.store(true, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(60));
            for c in [Chunk::Data(b"hi".to_vec()), Chunk::End, Chunk::Reset(CallError { code: "closed".into(), message: "the stream is over".into() })] {
                let _ = stream.inbox.send(c);
            }
            assert!(r.join().unwrap().is_ok());
        });
        let mut got = String::new();
        browser.read_to_string(&mut got).unwrap();
        assert_eq!(got, "hi");
    }
}
