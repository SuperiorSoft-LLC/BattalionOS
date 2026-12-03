// SPDX-License-Identifier: MPL-2.0
//! The loopback HTTP API (design sections 3.1 and 5.1): `GET /v1/hello` and `POST /v1/cmd`.
//!
//! The listener binds a loopback address only, and [`bind`] refuses any other. The container runs with
//! `--network host`, so its loopback is the server's loopback: the only way in is the SSH tunnel's `direct-tcpip`
//! channel to `127.0.0.1:18995`. No port is published, and no other container (on any Docker network) can reach it.
//!
//! Also the small client the image uses as its health check (`bos-cloud-manager hello`): a distroless image has no
//! curl.
//!
//! Shape (CM-BUG accept timeout): one accept thread on a listener that has NO timeout, one short-lived thread per
//! connection that sets the read and write timeouts on its own socket and reads one bounded request, and [`serve`],
//! which answers the complete requests one at a time. A timeout on the listening socket is not an option: on Linux
//! `SO_RCVTIMEO` on a listener also bounds `accept()`, which then fails with EAGAIN after every idle interval (tiny_http's
//! accept thread ended for good on that error, and the manager stopped answering).

use crate::manager::Manager;
use battalion_services_api::command::{CommandRequest, CommandResult};
use battalion_services_api::Refusal;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub enum BindError {
    /// Not a loopback address: refused before any socket is opened.
    NotLoopback(SocketAddr),
    Io(String),
}

impl std::fmt::Display for BindError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BindError::NotLoopback(a) => write!(f, "{a} is not a loopback address; the manager listens on loopback only"),
            BindError::Io(e) => write!(f, "cannot listen: {e}"),
        }
    }
}

/// The limits of the API (`manager.json` `settings.limits`, see [`crate::state::Settings`]).
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// The largest `POST /v1/cmd` body (`limits.maxBodyBytes`).
    pub max_body_bytes: usize,
    /// The largest request line plus headers (`limits.maxHeaderBytes`).
    pub max_header_bytes: usize,
    /// CM-SEC4 M1: the read and the write timeout of every accepted socket (`limits.readTimeoutMs`).
    pub io_timeout: Duration,
    /// CM-SEC4 M1: the whole request (headers and body) must arrive within this (`limits.requestDeadlineMs`).
    pub deadline: Duration,
    /// Connections read or waiting for an answer at once (`limits.maxConnections`); a connection over it is closed.
    pub max_connections: usize,
    /// How often [`serve`] checks for a stop, and how long the accept loop waits after an accept error (`limits.pollMs`).
    pub poll: Duration,
}

/// The request method. Only GET and POST are routed; the rest are named so a wrong method answers 405, not 400.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Method {
    Get,
    Head,
    Post,
    Put,
    Delete,
    Patch,
    Options,
    Other(String),
}

impl Method {
    fn parse(s: &str) -> Method {
        match s {
            "GET" => Method::Get,
            "HEAD" => Method::Head,
            "POST" => Method::Post,
            "PUT" => Method::Put,
            "DELETE" => Method::Delete,
            "PATCH" => Method::Patch,
            "OPTIONS" => Method::Options,
            other => Method::Other(other.to_string()),
        }
    }
}

/// Holds one of the `max_connections` places until the connection is answered and dropped.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// One complete request, read by its connection thread, waiting for [`serve`].
struct Incoming {
    method: Method,
    url: String,
    len: Option<usize>,
    body: Vec<u8>,
    stream: TcpStream,
    _slot: Slot,
}

/// The bound API. Dropping it closes the listener (the accept thread is woken and joined).
pub struct Server {
    addr: SocketAddr,
    limits: Limits,
    rx: Mutex<Receiver<Incoming>>,
    stop: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
}

impl Server {
    /// The bound address (the real port when `addr` asked for port 0).
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Wake the blocking accept so the loop sees the flag and closes the listener before we return (a takeover
        // binds the same port next). If the wake-up cannot connect, the thread is left to end on its next accept.
        let woke = TcpStream::connect_timeout(&self.addr, self.limits.io_timeout).is_ok();
        if let Some(t) = self.accept.take() {
            if woke {
                let _ = t.join();
            }
        }
    }
}

/// Bind `addr` (loopback only) and start accepting. CM-SEC4 M1 holds per connection: every accepted socket gets
/// `limits.io_timeout` as its read and write timeout, and its whole request must arrive within `limits.deadline`, so
/// no client can hold [`serve`] by stalling or dripping; a client that does is answered 408 by its own thread. The
/// listener itself has no timeout, so an idle manager keeps accepting.
pub fn bind(addr: SocketAddr, limits: Limits) -> Result<Server, BindError> {
    if !addr.ip().is_loopback() {
        return Err(BindError::NotLoopback(addr));
    }
    let io = |e: std::io::Error| BindError::Io(e.to_string());
    // std sets SO_REUSEADDR on unix only (on Windows it would let another socket steal the port).
    let listener = TcpListener::bind(addr).map_err(io)?;
    let addr = listener.local_addr().map_err(io)?;
    let (tx, rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let accept = {
        let stop = stop.clone();
        std::thread::Builder::new().name("http-accept".into()).spawn(move || accept_loop(listener, limits, tx, &stop)).map_err(io)?
    };
    Ok(Server { addr, limits, rx: Mutex::new(rx), stop, accept: Some(accept) })
}

fn accept_loop(listener: TcpListener, limits: Limits, tx: Sender<Incoming>, stop: &AtomicBool) {
    let active = Arc::new(AtomicUsize::new(0));
    let mut last_error: Option<String> = None;
    loop {
        let accepted = listener.accept();
        if stop.load(Ordering::Acquire) {
            return;
        }
        let stream = match accepted {
            Ok((s, _)) => {
                last_error = None;
                s
            }
            Err(e) => {
                // Never end the loop on an accept error (EMFILE, ECONNABORTED, ...): log a new error once, wait, retry.
                let e = e.to_string();
                if last_error.as_deref() != Some(e.as_str()) {
                    crate::log(&format!("accept failed: {e}; still accepting"));
                    last_error = Some(e);
                }
                std::thread::sleep(limits.poll);
                continue;
            }
        };
        // Only this thread adds to `active`, so the check and the add cannot race.
        if active.load(Ordering::Acquire) >= limits.max_connections {
            drop(stream);
            continue;
        }
        active.fetch_add(1, Ordering::AcqRel);
        let slot = Slot(active.clone());
        let tx = tx.clone();
        // If the spawn fails the closure is dropped, and with it the stream and the slot.
        let _ = std::thread::Builder::new().name("http-conn".into()).spawn(move || connection(stream, limits, slot, &tx));
    }
}

/// One connection: set its timeouts, read one request, hand it to [`serve`], or answer a bad one here.
fn connection(mut stream: TcpStream, limits: Limits, slot: Slot, tx: &Sender<Incoming>) {
    let t = Some(limits.io_timeout.max(Duration::from_millis(1)));
    if stream.set_read_timeout(t).and_then(|_| stream.set_write_timeout(t)).is_err() {
        return;
    }
    let _ = stream.set_nodelay(true);
    match read_request(&mut stream, &limits) {
        Ok(Some((method, url, len, body))) => {
            // Fails only when the server is gone; the stream is then dropped (closed).
            let _ = tx.send(Incoming { method, url, len, body, stream, _slot: slot });
        }
        Ok(None) => {}
        Err(status) => {
            let _ = respond(&mut stream, status, &CommandResult::refused(Refusal::BadRequest, None));
            // Let the client read the answer before the close: unread input would turn the close into a reset.
            let mut sink = [0u8; 1024];
            let mut rd = DeadlineReader::new(&mut stream, limits.io_timeout);
            while matches!(rd.read(&mut sink), Ok(n) if n > 0) {}
        }
    }
}

type Parsed = (Method, String, Option<usize>, Vec<u8>);

fn timed_out(e: &std::io::Error) -> bool {
    matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock)
}

/// Read one request: `Ok(None)` when the peer closed before sending anything; `Err(status)` for a request to refuse
/// (408 stalled or dripped past the deadline, 431 headers too large, 411 a body without `Content-Length`, 400 the rest).
/// A body over `max_body_bytes` is not read: `route` refuses it from its length.
fn read_request(stream: &mut TcpStream, limits: &Limits) -> Result<Option<Parsed>, u16> {
    let mut rd = DeadlineReader::new(stream, limits.deadline);
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        if buf.len() > limits.max_header_bytes {
            return Err(431);
        }
        let n = match rd.read(&mut chunk) {
            Ok(n) => n,
            Err(e) if timed_out(&e) => return Err(408),
            Err(_) => return Err(400),
        };
        if n == 0 {
            return if buf.is_empty() { Ok(None) } else { Err(400) };
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    if head_end > limits.max_header_bytes {
        return Err(431);
    }
    // Every header takes a line of its own, so the line count bounds the header count.
    let lines = buf[..head_end].windows(2).filter(|w| w == b"\r\n").count();
    let mut headers = vec![httparse::EMPTY_HEADER; lines];
    let mut req = httparse::Request::new(&mut headers);
    match req.parse(&buf[..head_end]) {
        Ok(httparse::Status::Complete(_)) => {}
        _ => return Err(400),
    }
    let method = Method::parse(req.method.unwrap_or(""));
    let url = req.path.unwrap_or("").to_string();
    let mut len: Option<usize> = None;
    for h in req.headers.iter() {
        if h.name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(411);
        }
        if h.name.eq_ignore_ascii_case("content-length") {
            let v: usize = std::str::from_utf8(h.value).ok().and_then(|s| s.trim().parse().ok()).ok_or(400u16)?;
            if len.is_some_and(|l| l != v) {
                return Err(400);
            }
            len = Some(v);
        }
    }
    let want = len.filter(|l| *l <= limits.max_body_bytes).unwrap_or(0);
    let mut body = buf.split_off(head_end);
    body.truncate(want);
    while body.len() < want {
        let room = (want - body.len()).min(chunk.len());
        let n = match rd.read(&mut chunk[..room]) {
            Ok(n) => n,
            Err(e) if timed_out(&e) => return Err(408),
            Err(_) => return Err(400),
        };
        if n == 0 {
            return Err(400);
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Ok(Some((method, url, len, body)))
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        _ => "Status",
    }
}

/// Write one JSON answer and close the write side (every answer is `Connection: close`).
fn respond(stream: &mut TcpStream, status: u16, body: &CommandResult) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(body).unwrap_or_else(|_| b"{\"ok\":false}".to_vec());
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        reason(status),
        bytes.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&bytes)?;
    stream.flush()?;
    let _ = stream.shutdown(Shutdown::Write);
    Ok(())
}

/// A reader that fails once `deadline` has passed (CM-SEC4 M1). Each read is itself bounded by the socket's read
/// timeout, so a connection thread lives at most `deadline + io_timeout`.
pub struct DeadlineReader<'a> {
    inner: &'a mut dyn Read,
    deadline: Instant,
}

impl<'a> DeadlineReader<'a> {
    pub fn new(inner: &'a mut dyn Read, within: Duration) -> DeadlineReader<'a> {
        DeadlineReader { inner, deadline: Instant::now() + within }
    }
}

impl Read for DeadlineReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if Instant::now() >= self.deadline {
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "request deadline passed"));
        }
        self.inner.read(buf)
    }
}

/// Serve until `stop` is set, or until a `manager.update` asks this manager to let go (after its answer is sent: the
/// in-flight work is finished). One request at a time: the manager is a controller, its calls are short. Requests
/// reach this loop complete, so a slow client never holds it.
pub fn serve(server: &Server, manager: &Manager, stop: &AtomicBool) {
    let rx = server.rx.lock().unwrap_or_else(|e| e.into_inner());
    while !stop.load(Ordering::Relaxed) && manager.handover().is_none() {
        let mut rq = match rx.recv_timeout(server.limits.poll) {
            Ok(rq) => rq,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                crate::log("the accept loop ended; no request can arrive");
                return;
            }
        };
        let (status, body) = route(manager, &rq.method, &rq.url, rq.len, &mut &rq.body[..], server.limits.max_body_bytes);
        if let Err(e) = respond(&mut rq.stream, status, &body) {
            crate::log(&format!("respond failed: {e}"));
        }
    }
}

fn refused(r: Refusal) -> (u16, CommandResult) {
    (r.status(), CommandResult::refused(r, None))
}

/// The status code of a result: 200, or the refusal's own status.
fn answer(res: CommandResult) -> (u16, CommandResult) {
    let status = res.refusal().map(|r| r.status()).unwrap_or(if res.ok { 200 } else { 500 });
    (status, res)
}

pub fn route(manager: &Manager, method: &Method, url: &str, len: Option<usize>, body: &mut dyn Read, max: usize) -> (u16, CommandResult) {
    let path = url.split('?').next().unwrap_or("");
    match (method, path) {
        (Method::Get, "/v1/hello") => {
            let req = CommandRequest { op: "hello".into(), subject: String::new(), args: serde_json::Value::Null, plan_sha256: None, proof: battalion_services_api::Proof::None };
            answer(manager.handle(&req))
        }
        (Method::Post, "/v1/cmd") => {
            if len.is_some_and(|l| l > max) {
                return refused(Refusal::BadRequest);
            }
            let mut buf = Vec::new();
            // Read one byte past the limit to tell "exactly max" from "too long" when no length was sent.
            match body.take(max as u64 + 1).read_to_end(&mut buf) {
                // A stalled or dripping client (socket read timeout or request deadline, CM-SEC4 M1).
                Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => {
                    return (408, CommandResult::refused(Refusal::BadRequest, None));
                }
                Err(_) => return refused(Refusal::BadRequest),
                Ok(_) if buf.len() > max => return refused(Refusal::BadRequest),
                Ok(_) => {}
            }
            match serde_json::from_slice::<CommandRequest>(&buf) {
                Ok(req) => answer(manager.handle(&req)),
                Err(_) => refused(Refusal::BadRequest),
            }
        }
        (_, "/v1/hello") | (_, "/v1/cmd") => (405, CommandResult::refused(Refusal::BadRequest, None)),
        _ => (404, CommandResult::refused(Refusal::BadRequest, None)),
    }
}

/// `POST /v1/cmd` with a JSON body; answers (status, body). The test client's transport.
#[cfg(feature = "test-client")]
pub fn post_cmd(addr: SocketAddr, body: &[u8], timeout: Duration) -> Result<(u16, String), String> {
    let mut s = TcpStream::connect_timeout(&addr, timeout).map_err(|e| format!("cannot connect to {addr}: {e}"))?;
    s.set_read_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    s.set_write_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    write!(s, "POST /v1/cmd HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).map_err(|e| e.to_string())?;
    s.write_all(body).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).map_err(|e| format!("read failed: {e}"))?;
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text.split_once("\r\n\r\n").ok_or("no HTTP answer")?;
    let status = head.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    Ok((status, body.trim().to_string()))
}

/// `GET /v1/hello` against `addr`. Ok with the body on 200; Err with a one-line reason otherwise.
pub fn probe_hello(addr: SocketAddr, timeout: Duration) -> Result<String, String> {
    let mut s = TcpStream::connect_timeout(&addr, timeout).map_err(|e| format!("cannot connect to {addr}: {e}"))?;
    s.set_read_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    s.set_write_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    write!(s, "GET /v1/hello HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).map_err(|e| format!("read failed: {e}"))?;
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text.split_once("\r\n\r\n").ok_or("no HTTP answer")?;
    let status = head.split_whitespace().nth(1).unwrap_or("");
    if status == "200" {
        Ok(body.trim().to_string())
    } else {
        Err(format!("hello answered {status}"))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::manager::tests::manager;

    pub const LIMITS: Limits = Limits {
        max_body_bytes: 1024,
        max_header_bytes: 16 * 1024,
        io_timeout: Duration::from_secs(5),
        deadline: Duration::from_secs(5),
        max_connections: 8,
        poll: Duration::from_millis(20),
    };

    #[test]
    fn bind_refuses_every_non_loopback_address() {
        for a in ["0.0.0.0:0", "[::]:0", "203.0.113.5:0", "198.51.100.1:0"] {
            assert!(matches!(bind(a.parse().unwrap(), LIMITS), Err(BindError::NotLoopback(_))), "{a}");
        }
    }

    #[test]
    fn routes() {
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path());
        let (s, r) = route(&m, &Method::Get, "/v1/hello", None, &mut std::io::empty(), 100);
        assert_eq!((s, r.ok), (200, true));
        let body = br#"{"op":"status"}"#;
        let (s, r) = route(&m, &Method::Post, "/v1/cmd", Some(body.len()), &mut &body[..], 100);
        assert_eq!((s, r.refusal()), (401, Some(Refusal::NoSession)));
        let (s, _) = route(&m, &Method::Post, "/v1/cmd", None, &mut &b"not json"[..], 100);
        assert_eq!(s, 400);
        let big = vec![b' '; 101];
        let (s, _) = route(&m, &Method::Post, "/v1/cmd", None, &mut &big[..], 100);
        assert_eq!(s, 400);
        let (s, _) = route(&m, &Method::Post, "/v1/cmd", Some(101), &mut std::io::empty(), 100);
        assert_eq!(s, 400);
        assert_eq!(route(&m, &Method::Delete, "/v1/cmd", None, &mut std::io::empty(), 100).0, 405);
        assert_eq!(route(&m, &Method::Get, "/state/manager.json", None, &mut std::io::empty(), 100).0, 404);
    }

    #[test]
    fn hello_over_a_real_loopback_socket() {
        let dir = tempfile::tempdir().unwrap();
        let m = Arc::new(manager(dir.path()));
        let server = Arc::new(bind("127.0.0.1:0".parse().unwrap(), LIMITS).unwrap());
        let addr = server.local_addr();
        let stop = Arc::new(AtomicBool::new(false));
        let t = {
            let (m, server, stop) = (m.clone(), server.clone(), stop.clone());
            std::thread::spawn(move || serve(&server, &m, &stop))
        };
        let body = probe_hello(addr, Duration::from_secs(5)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["state"]["pairing"], "unpaired");
        assert_eq!(v["state"]["instanceId"], m.state().manager().unwrap().instance_id);
        stop.store(true, Ordering::Relaxed);
        t.join().unwrap();
    }
    /// A served manager on its own thread, with `limits`.
    fn served(dir: &std::path::Path, limits: Limits) -> (SocketAddr, Arc<AtomicBool>, std::thread::JoinHandle<()>) {
        let m = manager(dir);
        let server = bind("127.0.0.1:0".parse().unwrap(), limits).unwrap();
        let addr = server.local_addr();
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        (addr, stop, std::thread::spawn(move || serve(&server, &m, &s2)))
    }

    /// Send `req` as is and answer the status of the reply ("" when the connection closed without one).
    fn raw(addr: SocketAddr, req: &[u8]) -> String {
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        s.write_all(req).unwrap();
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        String::from_utf8_lossy(&out).split_whitespace().nth(1).unwrap_or("").to_string()
    }

    /// CM-BUG: on Linux a read timeout on the listener also timed out accept(), and tiny_http's accept thread ended on
    /// that EAGAIN: after `readTimeoutMs` with no new connection the manager answered nothing again.
    #[test]
    fn an_idle_listener_still_answers_after_more_than_the_read_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let limits = Limits { io_timeout: Duration::from_millis(200), ..LIMITS };
        let (addr, stop, t) = served(dir.path(), limits);
        for _ in 0..2 {
            std::thread::sleep(Duration::from_millis(700));
            let hello = probe_hello(addr, Duration::from_secs(5));
            assert!(hello.is_ok(), "{hello:?}");
        }
        stop.store(true, Ordering::Relaxed);
        t.join().unwrap();
    }

    #[test]
    fn a_silent_connection_does_not_hold_the_serving_loop() {
        let dir = tempfile::tempdir().unwrap();
        let limits = Limits { io_timeout: Duration::from_secs(5), ..LIMITS };
        let (addr, stop, t) = served(dir.path(), limits);
        let _silent = TcpStream::connect(addr).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let started = Instant::now();
        assert!(probe_hello(addr, Duration::from_secs(5)).is_ok());
        assert!(started.elapsed() < Duration::from_secs(2), "hello waited {:?} behind a silent client", started.elapsed());
        stop.store(true, Ordering::Relaxed);
        t.join().unwrap();
    }

    #[test]
    fn a_connection_over_the_cap_is_closed_and_the_place_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let limits = Limits { io_timeout: Duration::from_millis(300), max_connections: 1, ..LIMITS };
        let (addr, stop, t) = served(dir.path(), limits);
        let mut silent = TcpStream::connect(addr).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(probe_hello(addr, Duration::from_secs(5)).is_err(), "a second connection was served over the cap");
        // The silent one is answered 408 after the read timeout, which frees its place.
        silent.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut out = Vec::new();
        let _ = silent.read_to_end(&mut out);
        assert!(String::from_utf8_lossy(&out).starts_with("HTTP/1.1 408"), "{}", String::from_utf8_lossy(&out));
        // Its thread drains it until it closes (so the 408 is not lost to a reset), then gives the place back.
        drop(silent);
        std::thread::sleep(Duration::from_millis(100));
        assert!(probe_hello(addr, Duration::from_secs(5)).is_ok());
        stop.store(true, Ordering::Relaxed);
        t.join().unwrap();
    }

    #[test]
    fn malformed_requests_are_refused_by_the_connection_thread() {
        let dir = tempfile::tempdir().unwrap();
        let limits = Limits { max_header_bytes: 256, ..LIMITS };
        let (addr, stop, t) = served(dir.path(), limits);
        assert_eq!(raw(addr, b"POST /v1/cmd HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"), "411");
        let big = format!("GET /v1/hello HTTP/1.1\r\nX-Pad: {}\r\n\r\n", "a".repeat(400));
        assert_eq!(raw(addr, big.as_bytes()), "431");
        assert_eq!(raw(addr, b"POST /v1/cmd HTTP/1.1\r\nContent-Length: 2\r\nContent-Length: 3\r\n\r\n{}"), "400");
        assert_eq!(raw(addr, b"NOT HTTP\r\n\r\n"), "400");
        // Longer than maxBodyBytes: refused from its length, the body is never read.
        let long = format!("POST /v1/cmd HTTP/1.1\r\nContent-Length: {}\r\n\r\n", LIMITS.max_body_bytes + 1);
        assert_eq!(raw(addr, long.as_bytes()), "400");
        assert_eq!(raw(addr, b"DELETE /v1/cmd HTTP/1.1\r\nConnection: close\r\n\r\n"), "405");
        assert!(probe_hello(addr, Duration::from_secs(5)).is_ok());
        stop.store(true, Ordering::Relaxed);
        t.join().unwrap();
    }

    #[test]
    fn dropping_the_server_frees_the_port() {
        let server = bind("127.0.0.1:0".parse().unwrap(), LIMITS).unwrap();
        let addr = server.local_addr();
        drop(server);
        assert!(bind(addr, LIMITS).is_ok(), "the port was still held after drop");
    }
}
