// SPDX-License-Identifier: MPL-2.0
//! WEB-2: `/v1/ws`, one WebSocket per shell client.
//!
//! - **Calls.** A text frame `{id, cmd, args}` runs `cmd` through the shell table on a thread of its own (a call may wait for the
//!   person, e.g. an origin prompt answered by a later call on the same socket), at most `web.maxCallsPerConnection` at once. The
//!   answer is `{id, ok: true, value}` or `{id, ok: false, code, error}`; `id` is the caller's, echoed as sent.
//! - **Events.** Every shell event this connection's window hears ([`battalion_host::caps::Event::for_shell`], the events the
//!   desktop's listener sends its webviews) is sent as `{event, seq, payload}`, in `seq` order. An event a call published is sent
//!   before that call's answer.
//! - **Resume.** `GET /v1/ws?since=<seq>` first sends the kept events after `seq` (the log keeps the newest `caps.maxEvents`); with
//!   no `since` the socket starts at the current `seq`. A `since` past the log's newest (the server restarted) starts at the newest.
//! - **WEB-3, a signed-in socket.** Each call is checked when it arrives ([`socket_ctx`]: the session alive, not locked, its
//!   person still in the registry). The socket closes when its session is signed out, ends, or its person is removed: at once
//!   on a sign-out or a removal seen by any request, else within `web.revalidateMs` (the socket's own check).

use crate::gateway::{answer, parse_call, run_call, socket_ctx, Shared, Who};
use crate::http::{Reply, Request};
use battalion_host::shell::{access, ShellError};
use serde_json::{json, Value};
use std::io::{self, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tungstenite::protocol::{Role, WebSocketConfig};
use tungstenite::{Message, WebSocket};

/// Answer the upgrade of `req` and serve the socket until it closes.
pub(crate) fn upgrade(mut stream: TcpStream, req: Request, shared: Arc<Shared>, who: Who) {
    let wants = req.header("upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket"))
        && req.header("connection").is_some_and(|c| c.split(',').any(|t| t.trim().eq_ignore_ascii_case("upgrade")))
        && req.header("sec-websocket-version") == Some("13");
    let key = req.header("sec-websocket-key").filter(|k| !k.is_empty());
    let (Some(key), true) = (key, wants) else {
        let _ = Reply::error("bad_request", "/v1/ws is a WebSocket (version 13)").write(&mut stream, false);
        return;
    };
    let since = match req.query("since").map(str::parse::<u64>) {
        None => None,
        Some(Ok(s)) => Some(s),
        Some(Err(_)) => {
            let _ = Reply::error("bad_request", "since is a sequence number").write(&mut stream, false);
            return;
        }
    };
    let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
    let head = format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n");
    if stream.write_all(head.as_bytes()).and_then(|_| stream.flush()).is_err() {
        return;
    }
    let s = &shared.settings;
    // Reads wait at most one poll, so the loop can send events and answers between them.
    let _ = stream.set_read_timeout(Some(Duration::from_millis(s.poll_ms.max(1))));
    let cfg = WebSocketConfig::default().max_message_size(Some(s.max_frame_bytes)).max_frame_size(Some(s.max_frame_bytes));
    let site = crate::apps::Site::of(&req);
    let ws = WebSocket::from_partially_read(stream, req.rest, Role::Server, Some(cfg));
    serve(ws, shared, who, since, site);
}

fn timed_out(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)
}

/// Close the socket: a close frame, then the end.
fn close(ws: &mut WebSocket<TcpStream>) {
    let _ = ws.close(None);
    let _ = ws.flush();
}

/// Does a signed-in socket still speak for a live session of a person in the registry? (Login off: always.)
fn still_signed_in(shared: &Shared, who: &Who) -> bool {
    let Who::Session { hash, uid, close } = who else { return true };
    if close.load(Ordering::SeqCst) {
        return false;
    }
    let Some(row) = shared.sessions.peek_hash(hash, crate::signin::now_ms()) else { return false };
    if crate::signin::resolve(shared, &row).is_none() {
        crate::signin::end_user(shared, uid);
        return false;
    }
    true
}

fn serve(mut ws: WebSocket<TcpStream>, shared: Arc<Shared>, who: Who, since: Option<u64>, site: crate::apps::Site) {
    let events = shared.shell.events().clone();
    // WEB-FIX-3: a signed-in socket hears its own person's events and the machine-wide ones (live and on resume).
    let who_uid: Option<String> = match &who {
        Who::Session { uid, .. } => Some(uid.clone()),
        Who::Start => None,
    };
    let newest = events.seq();
    let mut seq = since.filter(|s| *s <= newest).unwrap_or(newest);
    let (tx, rx) = mpsc::channel::<Value>();
    let inflight = Arc::new(AtomicUsize::new(0));
    let ping = Duration::from_millis(shared.settings.ping_ms);
    let mut last_ping = Instant::now();
    let revalidate = Duration::from_millis(shared.settings.revalidate_ms);
    let mut last_check = Instant::now();
    loop {
        // 0. A signed-out or removed session's socket closes: at once when told, else at the next check.
        if let Who::Session { close: flag, .. } = &who {
            if flag.load(Ordering::SeqCst) {
                return close(&mut ws);
            }
            if last_check.elapsed() >= revalidate {
                last_check = Instant::now();
                if !still_signed_in(&shared, &who) {
                    return close(&mut ws);
                }
            }
        }
        // 1. The events published since the last round (before the answers: a call's own events go first).
        let (_, evs) = events.since(seq, Duration::ZERO);
        for e in evs {
            seq = seq.max(e.seq);
            // UNIFY-WEB-2: never the host's own screen's events (the desktop's native windows, when the gateway runs inside it).
            if e.for_shell_user(access::MAIN, who_uid.as_deref()) && e.for_transport(battalion_host::Transport::Remote) && send(&mut ws, &json!({"event": e.kind, "seq": e.seq, "payload": e.data})).is_err() {
                return;
            }
        }
        // 2. The answers of the calls that finished.
        while let Ok(a) = rx.try_recv() {
            if send(&mut ws, &a).is_err() {
                return;
            }
        }
        // 3. A ping now and then: a peer that went away without closing is found by the failed write.
        if last_ping.elapsed() >= ping {
            last_ping = Instant::now();
            if ws.send(Message::Ping(Default::default())).is_err() {
                return;
            }
        }
        // 4. The next frame, waiting at most one poll.
        match ws.read() {
            Ok(Message::Text(t)) => {
                if let Some((a, end)) = take_call(t.as_str(), &shared, &who, &site, &tx, &inflight) {
                    if send(&mut ws, &a).is_err() {
                        return;
                    }
                    if end {
                        return close(&mut ws);
                    }
                }
            }
            Ok(Message::Binary(_)) => {
                if send(&mut ws, &with_id(Value::Null, Err(ShellError::new("bad_frame", "calls are text frames of JSON")))).is_err() {
                    return;
                }
            }
            Ok(Message::Close(_)) => {
                // tungstenite queued the close reply; flush it and end.
                let _ = ws.flush();
                return;
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) if timed_out(&e) => {
                if ws.flush().is_err_and(|e| !matches!(&e, tungstenite::Error::Io(io) if timed_out(io))) {
                    return;
                }
            }
            Err(_) => return,
        }
    }
}

fn send(ws: &mut WebSocket<TcpStream>, v: &Value) -> Result<(), tungstenite::Error> {
    ws.send(Message::text(v.to_string()))
}

/// `{id, ...answer}`.
fn with_id(id: Value, r: Result<Value, ShellError>) -> Value {
    let mut a = answer(r);
    if let Some(o) = a.as_object_mut() {
        o.insert("id".into(), id);
    }
    a
}

/// Start the call in text frame `text` on a thread of its own; `Some((answer, close))` when it is answered at once (not a call,
/// too many running, the session refused it; `close`: the session ended, the socket closes after the answer).
fn take_call(text: &str, shared: &Arc<Shared>, who: &Who, site: &crate::apps::Site, tx: &mpsc::Sender<Value>, inflight: &Arc<AtomicUsize>) -> Option<(Value, bool)> {
    let v: Value = match serde_json::from_str(text) {
        Ok(v @ Value::Object(_)) => v,
        _ => return Some((with_id(Value::Null, Err(ShellError::new("bad_frame", "a call is a JSON object {id, cmd, args}"))), false)),
    };
    let id = v.get("id").cloned().unwrap_or(Value::Null);
    let (cmd, args) = match parse_call(&v) {
        Ok(c) => c,
        Err(e) => return Some((with_id(id, Err(e)), false)),
    };
    let ctx = match socket_ctx(shared, who) {
        Ok(c) => c,
        Err(n) => return Some((with_id(id, Err(n.error)), n.close)),
    };
    if inflight.fetch_add(1, Ordering::SeqCst) >= shared.settings.max_calls_per_connection {
        inflight.fetch_sub(1, Ordering::SeqCst);
        return Some((with_id(id, Err(ShellError::new("busy", "too many calls at once on this connection (web.maxCallsPerConnection)"))), false));
    }
    // UNIFY-4: the session a call speaks for (its hash), for the calls the gateway answers itself (`os_lock`).
    let session = match who {
        Who::Session { hash, .. } => Some(hash.clone()),
        Who::Start => None,
    };
    let spawned = std::thread::Builder::new().name("bos-gateway-call".into()).spawn({
        let (shared, tx, inflight, id, site) = (shared.clone(), tx.clone(), inflight.clone(), id.clone(), site.clone());
        move || {
            let out = run_call(&shared, &ctx, &site, session.as_deref(), &cmd, args);
            inflight.fetch_sub(1, Ordering::SeqCst);
            let _ = tx.send(with_id(id, out));
        }
    });
    match spawned {
        Ok(_) => None,
        Err(_) => {
            inflight.fetch_sub(1, Ordering::SeqCst);
            Some((with_id(id, Err(ShellError::new("busy", "the server could not start the call"))), false))
        }
    }
}
