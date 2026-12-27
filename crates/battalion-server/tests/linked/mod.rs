// SPDX-License-Identifier: MPL-2.0
//! Two paired homes in one process, each behind a real gateway, and a browser's walk through the link (tests/switch2.rs,
//! tests/far_lock.rs).
#![allow(dead_code)]

#[path = "../../../battalion-host/src/test_home.rs"]
mod test_home;

pub use battalion_host::auth::{self, Credential, Providers, PASSWORD};
pub use battalion_host::keyvault::{KeyVault, VaultSettings};
pub use battalion_host::shell::{access, CoreParts, HostKind, ShellApi, ShellCore, ShellCtx, ShellHooks};
pub use battalion_host::{Paths, Principal, Transport, UserId};
pub use battalion_server::{Gateway, WebSettings};
pub use serde_json::{json, Value};
pub use std::io::{Read, Write};
pub use std::net::{SocketAddr, TcpStream};
pub use std::sync::Arc;
pub use std::time::{Duration, Instant};

pub const MAX_BODY: u64 = 4096;
pub const PAGE: &str = "<!doctype html><title>far desktop</title><script src=\"/app.js\"></script>";

pub fn peers_settings(extra: Value) -> Value {
    // A ping of a few seconds: with 300 ms a PC that stood still for 0.6 s, as a busy one does, took the link down mid-test (SESSION-END-2).
    let mut v = json!({"pingMs": 5000, "callTimeoutMs": 10000, "reconnectMinMs": 50, "reconnectMaxMs": 300, "pollMs": 10, "tunnelMaxBodyBytes": MAX_BODY, "tunnelWindowBytes": 8192, "tunnelChunkBytes": 1024});
    if let (Some(m), Value::Object(e)) = (v.as_object_mut(), extra) {
        m.extend(e);
    }
    v
}

pub struct Kind(pub HostKind);
impl ShellHooks for Kind {
    fn host_kind(&self) -> HostKind {
        self.0
    }
    /// A desktop has a sign-in window of its own, so its screen can be locked.
    fn show_login(&self, _cover: bool) -> Result<(), String> {
        if self.0 == HostKind::Desktop { Ok(()) } else { Err("no screen".into()) }
    }
}

/// A shell on a temp home (as tests/switch.rs). `login`: the owner gets a password and login is on.
pub fn shell_at(home: &std::path::Path, kind: HostKind, login: bool, peers: &Value) -> Arc<ShellApi> {
    let paths = Paths::new(home.join("os"));
    paths.ensure().unwrap();
    test_home::pin_files_root(&paths.os_json(), &home.join("owner-files"));
    let mut doc: Value = serde_json::from_slice(&std::fs::read(paths.os_json()).unwrap()).unwrap();
    doc["peers"] = peers.clone();
    std::fs::write(paths.os_json(), doc.to_string()).unwrap();
    battalion_host::userreg::save_users(&paths, &battalion_host::userreg::Users::default()).unwrap();
    if login {
        let ps = Providers::shipped();
        auth::enroll(&paths, &ps, &UserId::owner(), PASSWORD, &Credential::secret("owner-secret-1")).unwrap();
        auth::set_login(&paths, &ps, true).unwrap();
    }
    // The worker of an app's program is the bos-server program itself, as on a server.
    let sup = battalion_host::Supervisor::with_worker_exe(paths.clone(), battalion_host::supervisor::Settings::default(), env!("CARGO_BIN_EXE_bos-server").into());
    let sups = battalion_host::supervisor::Supervisors::new(sup.clone());
    let (who, login_lock, _) = auth::start(&paths);
    let armory = Arc::new(battalion_host::armory::Armory::new(paths.clone(), sup.clone(), "0.2.0"));
    let vault = KeyVault::open_with(&paths, &VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..VaultSettings::default() });
    let core = ShellCore::new(CoreParts {
        paths: paths.clone(),
        sup,
        sups,
        session: battalion_host::Session::new(who),
        login: login_lock,
        auth: Providers::shipped(),
        armory,
        pc_repo: Arc::new(battalion_host::armory::pcrepo::PcRepo::new(paths.clone())),
        vault,
        cap_dispatch: None,
        net_grants: Arc::new(battalion_host::net::Grants::open(&paths)),
        openwith: battalion_host::modules::openwith_slot(&paths),
        catalog: battalion_host::modules::openwith_slot(&paths),
    });
    ShellApi::new(core, battalion_host::caps::Events::new(64), Box::new(Kind(kind)))
}

/// A server with sign-in on, for [`shell_at`]'s home (whose Files are in its own folder).
pub fn serve(shell: &Arc<ShellApi>) -> Gateway {
    Gateway::start(shell.clone(), WebSettings { listen: "127.0.0.1:0".into(), ..WebSettings::default() }, true).unwrap()
}

pub fn owner() -> ShellCtx {
    ShellCtx { principal: Principal::owner(), label: access::MAIN.into(), transport: Transport::Local }
}

pub fn call(api: &ShellApi, cmd: &str, args: Value) -> Result<Value, String> {
    api.call(&owner(), cmd, args).map_err(|e| format!("{} [{}]", e.message, e.code))
}

pub fn until(limit: Duration, f: impl Fn() -> bool) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    f()
}

pub struct Pair {
    pub dirs: (tempfile::TempDir, tempfile::TempDir),
    pub far: Option<Arc<ShellApi>>,
    pub far_gw: Option<Gateway>,
    pub near: Arc<ShellApi>,
    pub near_gw: Gateway,
    pub id: String,
}

/// The far home dials the near one: the near side has no address for it.
pub fn paired(extra: Value) -> Pair {
    paired_with(extra, false)
}

/// [`paired`]; `near_login`: the near side asks for a sign-in too.
pub fn paired_with(extra: Value, near_login: bool) -> Pair {
    paired_as(extra, near_login, true)
}

/// [`paired_with`]; `far_login`: whether the far side asks for a sign-in.
pub fn paired_as(extra: Value, near_login: bool, far_login: bool) -> Pair {
    paired_on(extra, near_login, far_login, WebSettings::default())
}

/// [`paired_as`] with a near computer that serves no app addresses of their own (one from before REMOTE-APPS-1, or `web.linkAppHosts`
/// off): the far apps are `sandbox` pages below a path.
pub fn paired_by_path(extra: Value, near_login: bool, far_login: bool) -> Pair {
    paired_on(extra, near_login, far_login, WebSettings { link_app_hosts: false, ..WebSettings::default() })
}

/// [`paired_as`]; `near_web`: the near gateway's settings.
pub fn paired_on(extra: Value, near_login: bool, far_login: bool, near_web: WebSettings) -> Pair {
    let peers = peers_settings(extra);
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let near = shell_at(b.path(), HostKind::Desktop, near_login, &peers);
    let near_gw = Gateway::start(near.clone(), WebSettings { listen: "127.0.0.1:0".into(), ..near_web }, near_login).unwrap();
    let far = shell_at(a.path(), HostKind::Server, far_login, &peers);
    let root = a.path().join("web");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("index.html"), PAGE).unwrap();
    std::fs::write(root.join("app.js"), "x".repeat(50_000)).unwrap();
    let far_gw = Gateway::start(far.clone(), WebSettings { listen: "127.0.0.1:0".into(), root: root.to_string_lossy().into(), ..WebSettings::default() }, far_login).unwrap();
    far.core.vault.create("correct horse battery").unwrap();
    let start = call(&near, "os_peer_pair_start", json!({"url": format!("http://{}", near_gw.addr())})).unwrap();
    let view = call(&far, "os_peer_add", json!({"link": start["link"]})).unwrap();
    let id = view["id"].as_str().unwrap().to_string();
    assert!(until(Duration::from_secs(10), || near.core.peer_links.is_online(&id) && far.core.peer_links.is_online(&id)), "the link comes up");
    Pair { dirs: (a, b), far: Some(far), far_gw: Some(far_gw), near, near_gw, id }
}

impl Pair {
    pub fn host(&self) -> String {
        format!("peer-{}.localhost:{}", self.id, self.near_gw.addr().port())
    }
    pub fn origin(&self) -> String {
        format!("http://{}", self.host())
    }
}

/// One HTTP exchange with `addr` naming `host`: the status, the raw head and the body.
pub fn http(addr: SocketAddr, host: &str, method: &str, path: &str, headers: &[(&str, String)], body: &[u8]) -> (u16, String, Vec<u8>) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let extra: String = headers.iter().map(|(n, v)| format!("{n}: {v}\r\n")).collect();
    let len = if body.is_empty() && method == "GET" { String::new() } else { format!("Content-Length: {}\r\n", body.len()) };
    s.write_all(format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\n{extra}{len}\r\n").as_bytes()).unwrap();
    let _ = s.write_all(body);
    let mut out = Vec::new();
    let (t, r) = (Instant::now(), s.read_to_end(&mut out));
    if out.is_empty() {
        eprintln!("no answer to {method} {path} after {:?}: {r:?}", t.elapsed());
    }
    let i = out.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4).unwrap_or(out.len());
    let head = String::from_utf8_lossy(&out[..i]).to_string();
    let status = head.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    (status, head, out[i..].to_vec())
}

pub fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    let want = format!("{}: ", name.to_ascii_lowercase());
    head.lines().find(|l| l.to_ascii_lowercase().starts_with(&want)).map(|l| &l[want.len()..])
}

pub fn set_cookie(head: &str, name: &str) -> Option<String> {
    head.lines().filter(|l| l.to_ascii_lowercase().starts_with("set-cookie: ")).find_map(|l| l["set-cookie: ".len()..].strip_prefix(&format!("{name}="))).map(|v| v.split(';').next().unwrap_or("").to_string())
}

/// The browser's walk in: `os_peer_open`, the enter link (the tunnel cookie), the far ticket (the far session). Returns
/// (tunnel cookie, far session cookie).
pub fn walk_in(p: &Pair) -> (String, String) {
    walk_in_from(p, call(&p.near, "os_peer_open", json!({"id": p.id})).unwrap())
}

/// [`walk_in`] with the answer `open` of `os_peer_open`.
pub fn walk_in_from(p: &Pair, open: Value) -> (String, String) {
    assert_eq!(open["tunnel"], true, "{open}");
    let url = open["url"].as_str().unwrap();
    let path = url.strip_prefix(&p.origin()).unwrap_or_else(|| panic!("{url} is not on the tunnel host {}", p.origin()));
    assert!(path.starts_with("/_bos/peer/enter?t="), "{url}");
    let addr = p.near_gw.addr();
    let (st, head, body) = http(addr, &p.host(), "GET", path, &[], b"");
    assert_eq!(st, 302, "{head}{}", String::from_utf8_lossy(&body));
    let tun = set_cookie(&head, "bos_tun").expect("the tunnel cookie");
    let set = head.lines().find(|l| l.contains("bos_tun=")).unwrap();
    for part in ["HttpOnly", "Secure", "SameSite=None", "Partitioned", "Path=/"] {
        assert!(set.contains(part), "{set}");
    }
    let next = header(&head, "location").unwrap().to_string();
    assert!(next.starts_with("/?ticket="), "{next}");
    // The enter link works once.
    let (st, _, body) = http(addr, &p.host(), "GET", path, &[], b"");
    assert_eq!(st, 401, "{}", String::from_utf8_lossy(&body));
    // The far gateway trades its ticket (through the link) for its own session.
    let (st, head, body) = http(addr, &p.host(), "GET", &next, &[("Cookie", format!("bos_tun={tun}"))], b"");
    assert_eq!(st, 302, "{head}{}", String::from_utf8_lossy(&body));
    assert_eq!(header(&head, "location"), Some("/"));
    let sid = set_cookie(&head, "bos_sid").expect("the far session cookie");
    (tun, sid)
}

pub fn cookies(tun: &str, sid: &str) -> (&'static str, String) {
    ("Cookie", format!("bos_sid={sid}; bos_tun={tun}"))
}

/// A WebSocket to `/v1/ws` through the tunnel.
pub fn ws(p: &Pair, tun: &str, sid: &str) -> tungstenite::WebSocket<TcpStream> {
    let s = TcpStream::connect(p.near_gw.addr()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mut req = tungstenite::client::IntoClientRequest::into_client_request(format!("ws://{}/v1/ws", p.host())).unwrap();
    req.headers_mut().insert("Origin", p.origin().parse().unwrap());
    req.headers_mut().insert("Cookie", format!("bos_sid={sid}; bos_tun={tun}").parse().unwrap());
    tungstenite::client::client(req, s).map(|(w, _)| w).unwrap_or_else(|e| panic!("the socket opens through the tunnel: {e}"))
}

/// Send call `id` on the socket and read until its answer (events in between are skipped).
pub fn ws_call(w: &mut tungstenite::WebSocket<TcpStream>, id: u64, cmd: &str) -> Value {
    w.send(tungstenite::Message::text(json!({"id": id, "cmd": cmd, "args": {}}).to_string())).unwrap();
    loop {
        match w.read().unwrap() {
            tungstenite::Message::Text(t) => {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                if v["id"] == id {
                    return v;
                }
            }
            _ => continue,
        }
    }
}

/// App `id` with a page and a script, installed for everyone on the home of `paths` (as tests/switch.rs).
pub fn install_app(paths: &Paths, id: &str) {
    let v = paths.content_dir(id, "1.0.0").unwrap();
    std::fs::create_dir_all(v.join("ui")).unwrap();
    std::fs::write(v.join("app.json"), format!(r#"{{"manifest":1,"id":"{id}","name":"App {id}","version":"1.0.0","contract":{{"min":1,"max":1}},"ui":{{"entry":"ui/index.html"}}}}"#)).unwrap();
    std::fs::write(v.join("ui/index.html"), "<!doctype html><title>app</title><script type=module src=./app.js></script>").unwrap();
    std::fs::write(v.join("ui/app.js"), format!("// script of {id}")).unwrap();
    let cur = battalion_host::Current { version: "1.0.0".into(), previous: None, state: battalion_host::AppState::Stopped, public_key: String::new(), owner: None };
    let cj = paths.current_json(id).unwrap();
    std::fs::create_dir_all(cj.parent().unwrap()).unwrap();
    std::fs::write(&cj, serde_json::to_vec(&cur).unwrap()).unwrap();
}

/// A POST of the far desktop's page through the tunnel, as the session of (tunnel cookie, far session cookie).
pub fn far_post(p: &Pair, w: &(String, String), path: &str, body: Value) -> Value {
    let (addr, c) = (p.near_gw.addr(), cookies(&w.0, &w.1));
    let (_, _, b) = http(addr, &p.host(), "GET", "/v1/session", std::slice::from_ref(&c), b"");
    let csrf = serde_json::from_slice::<Value>(&b).unwrap()["value"]["csrf"].as_str().unwrap_or_default().to_string();
    let h = [c, ("Origin", p.origin()), ("x-bos-csrf", csrf), ("Content-Type", "application/json".into())];
    let (_, _, b) = http(addr, &p.host(), "POST", path, &h, body.to_string().as_bytes());
    serde_json::from_slice(&b).unwrap()
}

/// The path of app `id`'s page in that far desktop.
pub fn app_path(p: &Pair, w: &(String, String), id: &str) -> String {
    let v = far_post(p, w, "/v1/call", json!({"cmd": "os_app_page", "args": {"id": id}}));
    let url = v["value"]["url"].as_str().unwrap_or_else(|| panic!("{v}"));
    url.strip_prefix(&p.origin()).unwrap_or_else(|| panic!("{url}")).to_string()
}

/// What a sandboxed page's browser sends for a script: no cookie, an opaque origin.
pub fn bare(p: &Pair, method: &str, path: &str) -> (u16, String, String) {
    let (st, head, body) = http(p.near_gw.addr(), &p.host(), method, path, &[("Origin", "null".into())], b"");
    (st, head, String::from_utf8_lossy(&body).into_owned())
}

/// Nothing comes on the socket for `ms`, not its end either.
pub fn quiet(w: &mut tungstenite::WebSocket<TcpStream>, ms: u64) {
    w.get_ref().set_read_timeout(Some(Duration::from_millis(ms))).unwrap();
    match w.read() {
        // 997: a Windows read that ended while still waiting (`sockwait`).
        Err(tungstenite::Error::Io(e)) if battalion_host::sockwait::timed_out(&e) || e.raw_os_error() == Some(997) => {}
        other => panic!("something passed while locked: {other:?}"),
    }
    w.get_ref().set_read_timeout(Some(Duration::from_secs(10))).unwrap();
}

/// Send a call and do not wait for its answer.
pub fn ask(w: &mut tungstenite::WebSocket<TcpStream>, id: u64) {
    w.send(tungstenite::Message::text(json!({"id": id, "cmd": "os_peer_list", "args": {}}).to_string())).unwrap();
}
