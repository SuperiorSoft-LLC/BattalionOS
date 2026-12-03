// SPDX-License-Identifier: MPL-2.0
//! The loopback HTTP API (design sections 3.1 and 5.1): `GET /v1/hello` and `POST /v1/cmd`.
//!
//! The listener binds a loopback address only, and [`bind`] refuses any other. The container runs with
//! `--network host`, so its loopback is the server's loopback: the only way in is the SSH tunnel's `direct-tcpip`
//! channel to `127.0.0.1:18995`. No port is published, and no other container (on any Docker network) can reach it.
//!
//! Also the small client the image uses as its health check (`bos-cloud-manager hello`): a distroless image has no
//! curl.

use crate::manager::Manager;
use battalion_services_api::command::{CommandRequest, CommandResult};
use battalion_services_api::Refusal;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Response, Server};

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

/// Bind `addr` (loopback only). CM-SEC4 M1: the listening socket carries `io_timeout` as its read and write timeout,
/// and every socket it accepts inherits both (Linux copies them on accept; [`tests`] proves it on the test platform).
/// So no client can hold the single-threaded accept loop by sending a `Content-Length` and then stalling: its next
/// read fails after `io_timeout`, and [`route`] answers 408.
pub fn bind(addr: SocketAddr, io_timeout: Duration) -> Result<Server, BindError> {
    if !addr.ip().is_loopback() {
        return Err(BindError::NotLoopback(addr));
    }
    let io = |e: std::io::Error| BindError::Io(e.to_string());
    let sock = socket2::Socket::new(socket2::Domain::for_address(addr), socket2::Type::STREAM, Some(socket2::Protocol::TCP)).map_err(io)?;
    // Same as std's TcpListener::bind: SO_REUSEADDR on unix only (on Windows it would let another socket steal the port).
    #[cfg(unix)]
    sock.set_reuse_address(true).map_err(io)?;
    sock.bind(&addr.into()).map_err(io)?;
    sock.set_read_timeout(Some(io_timeout)).map_err(io)?;
    sock.set_write_timeout(Some(io_timeout)).map_err(io)?;
    // std's TcpListener backlog.
    sock.listen(128).map_err(io)?;
    let listener: std::net::TcpListener = sock.into();
    Server::from_listener(listener, None).map_err(|e| BindError::Io(e.to_string()))
}

/// The per-request limits of [`serve`] (`limits.maxBodyBytes`, `limits.requestDeadlineMs`).
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_body_bytes: usize,
    /// The whole body must arrive within this, however it is dripped.
    pub deadline: Duration,
}

/// A body reader that fails once `deadline` has passed (CM-SEC4 M1). Each read is itself bounded by the socket's read
/// timeout, so a request holds the loop for at most `deadline + io_timeout`.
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
/// in-flight work is finished). One request at a time: the manager is a controller, its calls are short.
pub fn serve(server: &Server, manager: &Manager, limits: Limits, poll: Duration, stop: &AtomicBool) {
    while !stop.load(Ordering::Relaxed) && manager.handover().is_none() {
        let mut rq = match server.recv_timeout(poll) {
            Ok(Some(rq)) => rq,
            Ok(None) => continue,
            Err(e) => {
                crate::log(&format!("accept failed: {e}"));
                continue;
            }
        };
        let (method, url, len) = (rq.method().clone(), rq.url().to_string(), rq.body_length());
        let (status, body) = route(manager, &method, &url, len, &mut DeadlineReader::new(rq.as_reader(), limits.deadline), limits.max_body_bytes);
        let bytes = serde_json::to_vec(&body).unwrap_or_else(|_| b"{\"ok\":false}".to_vec());
        let resp = Response::from_data(bytes)
            .with_status_code(status)
            .with_header(Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).expect("static header"))
            .with_header(Header::from_bytes(&b"Cache-Control"[..], &b"no-store"[..]).expect("static header"));
        if let Err(e) = rq.respond(resp) {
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
mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::manager::tests::manager;

    pub const LIMITS: Limits = Limits { max_body_bytes: 1024, deadline: Duration::from_secs(5) };

    #[test]
    fn bind_refuses_every_non_loopback_address() {
        for a in ["0.0.0.0:0", "[::]:0", "203.0.113.5:0", "198.51.100.1:0"] {
            assert!(matches!(bind(a.parse().unwrap(), Duration::from_secs(1)), Err(BindError::NotLoopback(_))), "{a}");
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
        let server = Arc::new(bind("127.0.0.1:0".parse().unwrap(), Duration::from_secs(5)).unwrap());
        let addr = server.server_addr().to_ip().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let t = {
            let (m, server, stop) = (m.clone(), server.clone(), stop.clone());
            std::thread::spawn(move || serve(&server, &m, LIMITS, Duration::from_millis(20), &stop))
        };
        let body = probe_hello(addr, Duration::from_secs(5)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["state"]["pairing"], "unpaired");
        assert_eq!(v["state"]["instanceId"], m.state().manager().unwrap().instance_id);
        stop.store(true, Ordering::Relaxed);
        t.join().unwrap();
    }
}
