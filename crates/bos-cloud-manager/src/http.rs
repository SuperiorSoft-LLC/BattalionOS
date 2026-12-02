// SPDX-License-Identifier: MPL-2.0
//! The loopback HTTP API (design sections 3.1 and 5.1): `GET /v1/hello` and `POST /v1/cmd`.
//!
//! Where it listens ([`listen_policy`], [`bind`]):
//! - A plain process listens on loopback only and refuses any other address.
//! - In the image (`BOS_MANAGER_NETNS=container`, set by the Dockerfile) the process has its container's own network
//!   namespace. It listens on `0.0.0.0` there so the host can publish the port, and the host publishes it to its own
//!   loopback only (`-p 127.0.0.1:18995:18995`, design section 5.3). The only way in is the SSH tunnel's `direct-tcpip`
//!   channel to `127.0.0.1:18995` on the server.
//! - If the container was started on the host's network instead (`--network host`), a wildcard address would listen on
//!   every host interface: the manager sees the host's `docker0` bridge and falls back to loopback only.
//!
//! Also the small client the image uses as its health check (`bos-cloud-manager hello`): a distroless image has no
//! curl.

use crate::manager::Manager;
use battalion_services_api::command::{CommandRequest, CommandResult};
use battalion_services_api::Refusal;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tiny_http::{Header, Method, Response, Server};

/// The env var the image sets to say "this process has its own container network namespace".
pub const NETNS_ENV: &str = "BOS_MANAGER_NETNS";

/// What the process may listen on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListenPolicy {
    /// Loopback only (a plain process, or a container on the host network).
    LoopbackOnly,
    /// The container's own namespace: any address of it; the host decides what it publishes.
    ContainerNetns,
}

impl ListenPolicy {
    /// The address used when `--addr` is not given.
    pub fn default_ip(self) -> std::net::IpAddr {
        match self {
            ListenPolicy::LoopbackOnly => std::net::Ipv4Addr::LOCALHOST.into(),
            ListenPolicy::ContainerNetns => std::net::Ipv4Addr::UNSPECIFIED.into(),
        }
    }
}

/// `container_env`: the image's [`NETNS_ENV`] is `container`. `host_net_visible`: the host's `docker0` bridge is
/// visible, so this is the host's namespace whatever the env says.
pub fn listen_policy(container_env: bool, host_net_visible: bool) -> ListenPolicy {
    if container_env && !host_net_visible {
        ListenPolicy::ContainerNetns
    } else {
        ListenPolicy::LoopbackOnly
    }
}

/// The policy for this process.
pub fn detect_listen_policy() -> ListenPolicy {
    let env = std::env::var(NETNS_ENV).map(|v| v == "container").unwrap_or(false);
    listen_policy(env, std::path::Path::new("/sys/class/net/docker0").exists())
}

#[derive(Debug)]
pub enum BindError {
    /// Not a loopback address under [`ListenPolicy::LoopbackOnly`]: refused before any socket is opened.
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

pub fn bind(addr: SocketAddr, policy: ListenPolicy) -> Result<Server, BindError> {
    if policy == ListenPolicy::LoopbackOnly && !addr.ip().is_loopback() {
        return Err(BindError::NotLoopback(addr));
    }
    Server::http(addr).map_err(|e| BindError::Io(e.to_string()))
}

/// Serve until `stop` is set. One request at a time: the manager is a controller, its calls are short.
pub fn serve(server: &Server, manager: &Manager, max_body_bytes: usize, poll: Duration, stop: &AtomicBool) {
    while !stop.load(Ordering::Relaxed) {
        let mut rq = match server.recv_timeout(poll) {
            Ok(Some(rq)) => rq,
            Ok(None) => continue,
            Err(e) => {
                crate::log(&format!("accept failed: {e}"));
                continue;
            }
        };
        let (method, url, len) = (rq.method().clone(), rq.url().to_string(), rq.body_length());
        let (status, body) = route(manager, &method, &url, len, rq.as_reader(), max_body_bytes);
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
            if body.take(max as u64 + 1).read_to_end(&mut buf).is_err() || buf.len() > max {
                return refused(Refusal::BadRequest);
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

    #[test]
    fn bind_refuses_every_non_loopback_address() {
        for a in ["0.0.0.0:0", "[::]:0", "203.0.113.5:0", "198.51.100.1:0"] {
            assert!(matches!(bind(a.parse().unwrap(), ListenPolicy::LoopbackOnly), Err(BindError::NotLoopback(_))), "{a}");
        }
    }

    #[test]
    fn the_wildcard_is_only_for_the_containers_own_namespace() {
        assert_eq!(listen_policy(false, false), ListenPolicy::LoopbackOnly);
        assert_eq!(listen_policy(true, false), ListenPolicy::ContainerNetns);
        // --network host: the host's docker0 is visible, so loopback only even inside the image.
        assert_eq!(listen_policy(true, true), ListenPolicy::LoopbackOnly);
        assert_eq!(listen_policy(false, true), ListenPolicy::LoopbackOnly);
        assert!(ListenPolicy::LoopbackOnly.default_ip().is_loopback());
        assert!(ListenPolicy::ContainerNetns.default_ip().is_unspecified());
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
        let server = Arc::new(bind("127.0.0.1:0".parse().unwrap(), ListenPolicy::LoopbackOnly).unwrap());
        let addr = server.server_addr().to_ip().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let t = {
            let (m, server, stop) = (m.clone(), server.clone(), stop.clone());
            std::thread::spawn(move || serve(&server, &m, 1024, Duration::from_millis(20), &stop))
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
