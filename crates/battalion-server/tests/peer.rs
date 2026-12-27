// SPDX-License-Identifier: MPL-2.0
//! PAIR-2: the link between two paired homes, in one process: a listener home behind a real gateway on port 0, a dialer home
//! with no gateway (it dials). The pairing route (right code, wrong code, one try, TTL, rate limit, Origin), the socket's
//! bearer and Origin rules, calls both ways over the one socket the dialer opened, grants enforced on the serving side, no
//! chaining, offline after missed pings, `unreachable` at once with no link, a call timeout, unpair closing the socket from
//! either side, a bearer the listener no longer knows, and the locked-vault default (the secret read while unlocked, then held).
//!
//! PAIR-3: the paired computer as a peer root in Files (`os_frame_fs` of an installed app, as a page calls it): listed only for
//! the person who paired, browse and read both ways, copy both ways (the host's cross-root copy), writes refused when the far
//! side's grant has changes off (and `writable` follows it), a watch whose changes come back over the link, offline with a
//! status event and `unreachable` at once, Retry, and the gateway's `/v1/files` and `/v1/upload` over a peer root.

#[path = "../../battalion-host/src/test_home.rs"]
mod test_home;

use battalion_host::keyvault::{KeyVault, VaultSettings};
use battalion_host::peerlink::Status;
use battalion_host::shell::{access, CoreParts, NoHooks, ShellApi, ShellCore, ShellCtx};
use battalion_host::{Paths, Principal, Transport};
use battalion_server::{Gateway, WebSettings};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PASS: &str = "correct horse battery";

/// The link settings of a test home: fast pings, short waits.
fn fast() -> Value {
    json!({"pingMs": 300, "callTimeoutMs": 2000, "reconnectMinMs": 50, "reconnectMaxMs": 300, "pollMs": 10, "pairCodeTtlMs": 600000, "pairAttemptsPerMinute": 5})
}

/// A shell on a temp home (login off, the owner signed in), its Files root in the temp dir, a cheap vault, `peers` settings.
fn shell_at(home: &std::path::Path, peers: Value) -> Arc<ShellApi> {
    let paths = Paths::new(home.join("os"));
    paths.ensure().unwrap();
    test_home::pin_files_root(&paths.os_json(), &home.join("owner-files"));
    let mut doc: Value = serde_json::from_slice(&std::fs::read(paths.os_json()).unwrap()).unwrap();
    doc["peers"] = peers;
    std::fs::write(paths.os_json(), doc.to_string()).unwrap();
    if !paths.users_json().exists() {
        let mut users = battalion_host::userreg::Users::default();
        users.users.push(battalion_host::userreg::UserRecord { id: "ann".into(), name: "Ann".into(), role: "user".into(), created: 0, login: None, auth: vec![] });
        battalion_host::userreg::save_users(&paths, &users).unwrap();
    }
    let sup = battalion_host::Supervisor::new(paths.clone());
    let sups = battalion_host::supervisor::Supervisors::new(sup.clone());
    let (who, login, _) = battalion_host::auth::start(&paths);
    let armory = Arc::new(battalion_host::armory::Armory::new(paths.clone(), sup.clone(), "0.2.0"));
    let vault = KeyVault::open_with(&paths, &VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..VaultSettings::default() });
    let core = ShellCore::new(CoreParts {
        paths: paths.clone(),
        sup,
        sups,
        session: battalion_host::Session::new(who),
        login,
        auth: battalion_host::auth::Providers::shipped(),
        armory,
        pc_repo: Arc::new(battalion_host::armory::pcrepo::PcRepo::new(paths.clone())),
        vault,
        cap_dispatch: None,
        net_grants: Arc::new(battalion_host::net::Grants::open(&paths)),
        openwith: battalion_host::modules::openwith_slot(&paths),
        catalog: battalion_host::modules::openwith_slot(&paths),
    });
    ShellApi::new(core, battalion_host::caps::Events::new(64), Box::new(NoHooks))
}

fn gateway(api: &Arc<ShellApi>) -> Gateway {
    Gateway::start(api.clone(), WebSettings { listen: "127.0.0.1:0".into(), ..WebSettings::default() }, false).unwrap()
}

fn owner() -> ShellCtx {
    ShellCtx { principal: Principal::owner(), label: access::MAIN.into(), transport: Transport::Local }
}

fn call(api: &ShellApi, cmd: &str, args: Value) -> Result<Value, String> {
    api.call(&owner(), cmd, args).map_err(|e| format!("{} [{}]", e.message, e.code))
}

/// One HTTP exchange: the status and the JSON body.
fn http(addr: SocketAddr, raw: &str) -> (u16, Value) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    s.write_all(raw.as_bytes()).unwrap();
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    let text = String::from_utf8_lossy(&out).to_string();
    let status = text.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let body = text.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
    (status, serde_json::from_str(&body).unwrap_or(Value::Null))
}

fn post_pair(addr: SocketAddr, code: &str, extra: &str) -> (u16, Value) {
    let b = json!({"v": 1, "code": code, "name": "dialer-pc"}).to_string();
    http(addr, &format!("POST /v1/peer/pair HTTP/1.1\r\nHost: {addr}\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{b}", b.len()))
}

/// The status line of a `GET /v1/peer` upgrade (the socket is dropped after).
fn upgrade_status(addr: SocketAddr, headers: &str) -> u16 {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let raw = format!("GET /v1/peer HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n{headers}\r\n");
    s.write_all(raw.as_bytes()).unwrap();
    let mut buf = [0u8; 64];
    let n = s.read(&mut buf).unwrap_or(0);
    String::from_utf8_lossy(&buf[..n]).split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0)
}

/// Wait (bounded) until `f` holds; false on the deadline.
fn until(limit: Duration, f: impl Fn() -> bool) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    f()
}

/// A listener (with a gateway) and a dialer paired through the real commands; the dialer's vault created (unlocked).
struct Pair {
    _dirs: (tempfile::TempDir, tempfile::TempDir),
    listener: Arc<ShellApi>,
    gw: Gateway,
    dialer: Arc<ShellApi>,
    id: String,
    dialer_home: std::path::PathBuf,
}

fn paired() -> Pair {
    paired_with(fast())
}

/// [`paired`] with the dialer's `peers` settings given.
fn paired_with(dialer_peers: Value) -> Pair {
    paired_both(fast(), dialer_peers)
}

fn paired_both(listener_peers: Value, dialer_peers: Value) -> Pair {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let listener = shell_at(a.path(), listener_peers);
    let gw = gateway(&listener);
    let dialer = shell_at(b.path(), dialer_peers);
    dialer.core.vault.create(PASS).unwrap();
    let start = call(&listener, "os_peer_pair_start", json!({"url": format!("http://{}", gw.addr())})).unwrap();
    let view = call(&dialer, "os_peer_add", json!({"link": start["link"]})).unwrap();
    let id = view["id"].as_str().unwrap().to_string();
    let dialer_home = b.path().to_path_buf();
    assert!(until(Duration::from_secs(10), || dialer.core.peer_links.is_online(&id) && listener.core.peer_links.is_online(&id)), "the link comes up: dialer {:?}, listener {:?}", dialer.core.peer_links.status(&id), listener.core.peer_links.status(&id));
    Pair { _dirs: (a, b), listener, gw, dialer, id, dialer_home }
}

/// SESSION-END-2: a side that itself stood still for longer than two pings (a busy machine, one that slept) has heard nothing because it
/// did not listen: it asks before it calls the other side gone, and the link and what runs on it stay.
#[test]
fn a_side_that_stood_still_does_not_drop_the_link() {
    let mut slow = fast();
    slow["pingMs"] = json!(10_000);
    let p = paired_both(slow, fast());
    let links = p.dialer.core.peer_links.clone();
    let w = links.call(&p.id, "os_fs_watch", json!({"path": ""})).unwrap()["watch"].as_str().unwrap().to_string();
    // Changes are handed on by the link's own thread: this holds it for more than two pings (300 ms each).
    let (tx, stood) = std::sync::mpsc::channel();
    let hold = move |_| {
        std::thread::sleep(Duration::from_millis(1500));
        let _ = tx.send(());
    };
    links.subscribe(&p.id, &w, Arc::new(hold)).unwrap();
    let before = links.socket_of(&p.id);
    std::fs::write(files_of(&p.listener).join("new.txt"), "x").unwrap();
    stood.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(links.call(&p.id, "os_fs_list", json!({"path": ""})).is_ok());
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!((links.socket_of(&p.id), before.is_some()), (before, true), "the same socket all along");
}

/// A real-shaped pairing id and secret that no listener in the test knows (made by a throwaway store).
fn stranger() -> battalion_host::peers::Accepted {
    let d = tempfile::tempdir().unwrap();
    let p = battalion_host::peers::Peers::open(&Paths::new(d.path()));
    let (code, _) = p.start_pair("owner", now());
    p.accept(&code, "x", now()).unwrap()
}

fn files_of(api: &ShellApi) -> std::path::PathBuf {
    battalion_host::fs::open_for(&api.core.paths).unwrap().root().to_path_buf()
}

#[test]
fn the_pair_route_spends_a_code_per_try_and_refuses_browsers() {
    let a = tempfile::tempdir().unwrap();
    let api = shell_at(a.path(), json!({"pairCodeTtlMs": 300, "pairAttemptsPerMinute": 5}));
    let gw = gateway(&api);
    let addr = gw.addr();
    let peers = &api.core.peers;
    // A wrong code: 401 with the listener's text, and the live code is spent.
    let (code, _) = peers.start_pair("owner", now());
    let (st, v) = post_pair(addr, "WRONG-CODE", "");
    assert_eq!(st, 401, "{v}");
    assert!(v["error"].as_str().unwrap().contains("wrong pairing code"), "{v}");
    let (st, v) = post_pair(addr, &code, "");
    assert_eq!(st, 401, "the wrong try spent it: {v}");
    // A right code: the id and the secret; only the hash is kept here.
    let (code, _) = peers.start_pair("owner", now());
    let (st, v) = post_pair(addr, &code, "");
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["v"], 1);
    let (id, secret) = (v["id"].as_str().unwrap(), v["secret"].as_str().unwrap());
    let text = std::fs::read_to_string(api.core.paths.peers_dir().join("peers.json")).unwrap();
    assert!(text.contains(id) && !text.contains(secret));
    assert_eq!(peers.list("owner")[0].name, "dialer-pc");
    // A browser (any Origin, even this one) is refused before the code is looked at.
    let (code, _) = peers.start_pair("owner", now());
    let (st, _) = post_pair(addr, &code, &format!("Origin: http://{addr}\r\n"));
    assert_eq!(st, 403);
    // The TTL: a code older than peers.pairCodeTtlMs is expired.
    std::thread::sleep(Duration::from_millis(400));
    let (st, v) = post_pair(addr, &code, "");
    assert_eq!(st, 401);
    assert!(v["error"].as_str().unwrap().contains("expired"), "{v}");
    // The rate limit: five tries a minute, then 429.
    let mut last = 0;
    for _ in 0..3 {
        peers.start_pair("owner", now());
        last = post_pair(addr, "WRONG-CODE", "").0;
    }
    assert_eq!(last, 429, "the sixth try in a minute is refused");
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

#[test]
fn the_link_socket_takes_a_known_bearer_and_no_origin() {
    let a = tempfile::tempdir().unwrap();
    let api = shell_at(a.path(), fast());
    let gw = gateway(&api);
    let addr = gw.addr();
    let (code, _) = api.core.peers.start_pair("owner", now());
    let acc = api.core.peers.accept(&code, "pc", now()).unwrap();
    let good = format!("Authorization: Bearer {}.{}\r\n", acc.id, acc.secret);
    assert_eq!(upgrade_status(addr, ""), 401, "no bearer");
    assert_eq!(upgrade_status(addr, &format!("Authorization: Bearer {}.{}\r\n", acc.id, "A".repeat(acc.secret.len()))), 401, "a wrong secret");
    assert_eq!(upgrade_status(addr, &format!("Authorization: Bearer {}\r\n", acc.secret)), 401, "a secret without its id");
    assert_eq!(upgrade_status(addr, &format!("{good}Origin: http://{addr}\r\n")), 403, "a browser, even of this origin");
    assert_eq!(upgrade_status(addr, &good), 101, "the paired computer");
}

#[test]
fn calls_cross_one_socket_both_ways_and_grants_are_enforced_where_they_are_served() {
    let p = paired();
    let (l, d, id) = (&p.listener, &p.dialer, p.id.as_str());
    std::fs::write(files_of(l).join("on-server.txt"), "server").unwrap();
    std::fs::write(files_of(d).join("on-pc.txt"), "pc").unwrap();
    // The dialer browses the listener...
    let v = d.core.peer_links.call(id, "os_fs_list", json!({"path": ""})).unwrap();
    assert!(v.to_string().contains("on-server.txt") && !v.to_string().contains("on-pc.txt"), "{v}");
    // ...and the listener browses the dialer over the same socket (it has no address to dial: a PC behind NAT).
    assert!(l.core.peers.get(id).unwrap().url.is_none());
    let v = l.core.peer_links.call(id, "os_fs_list", json!({"path": ""})).unwrap();
    assert!(v.to_string().contains("on-pc.txt") && !v.to_string().contains("on-server.txt"), "{v}");
    let v = l.core.peer_links.call(id, "os_fs_read", json!({"path": "on-pc.txt"})).unwrap();
    assert!(v.to_string().contains("pc"), "{v}");
    // Both sides list the other as online.
    for api in [l, d] {
        let list = call(api, "os_peer_list", json!({})).unwrap();
        assert_eq!(list["peers"][0]["status"], "online", "{list}");
    }
    // A write with changes allowed lands on the far side, in the pairing person's own Files.
    d.core.peer_links.call(id, "os_fs_write", json!({"path": "from-pc.txt", "data": "hi"})).unwrap();
    assert_eq!(std::fs::read_to_string(files_of(l).join("from-pc.txt")).unwrap(), "hi");
    // No chaining, no other command, no way out of the root.
    let code = |r: Result<Value, battalion_host::peerlink::CallError>| r.unwrap_err().code;
    assert_eq!(code(d.core.peer_links.call(id, "os_fs_list", json!({"path": "", "root": "r1"}))), "permission");
    assert_eq!(code(d.core.peer_links.call(id, "os_fs_copy", json!({"path": "on-server.txt", "to": "x", "toRoot": "r1"}))), "permission");
    assert_eq!(code(d.core.peer_links.call(id, "os_fs_roots", json!({}))), "unsupported");
    for cmd in ["os_peer_list", "os_settings_get", "os_install_app", "os_terminal_open"] {
        assert_eq!(code(d.core.peer_links.call(id, cmd, json!({}))), "unsupported", "{cmd}");
        // PEER-OLD-SERVER: a command the other computer does not know is said in plain words, never by its name.
        let e = d.core.peer_links.call(id, cmd, json!({})).unwrap_err();
        assert_eq!(e.message, battalion_host::peerlink::OLDER_COMPUTER, "{cmd}");
    }
    let out = code(d.core.peer_links.call(id, "os_fs_read", json!({"path": "../os/os.json"})));
    assert!(out == "bad_path" || out == "leaves_root", "{out}");
    // The listener turns changes off for this computer: reads still work, writes answer permission (checked where served).
    call(l, "os_peer_set", json!({"id": id, "grants": {"files": {"on": true, "write": false}}})).unwrap();
    assert_eq!(code(d.core.peer_links.call(id, "os_fs_write", json!({"path": "x.txt", "data": "no"}))), "permission");
    assert!(!files_of(l).join("x.txt").exists());
    assert!(d.core.peer_links.call(id, "os_fs_list", json!({"path": ""})).is_ok());
    // Files off: nothing.
    call(l, "os_peer_set", json!({"id": id, "grants": {"files": {"on": false, "write": false}}})).unwrap();
    assert_eq!(code(d.core.peer_links.call(id, "os_fs_list", json!({"path": ""}))), "permission");
    // The dialer's own grants still let the listener in (each side decides for itself).
    assert!(l.core.peer_links.call(id, "os_fs_list", json!({"path": ""})).is_ok());
}

#[test]
fn a_pairing_of_a_person_without_the_right_or_no_longer_here_is_refused() {
    let a = tempfile::tempdir().unwrap();
    let api = shell_at(a.path(), fast());
    let peers = &api.core.peers;
    // The code carries the person who opened it; the pairing's calls run as them.
    let (code, _) = peers.start_pair("owner", now());
    let mine = peers.accept(&code, "pc", now()).unwrap();
    std::fs::write(files_of(&api).join("owner.txt"), "x").unwrap();
    assert!(battalion_host::peerlink::serve_call(&api, &mine.id, "os_fs_list", json!({"path": ""})).unwrap().to_string().contains("owner.txt"));
    // Ann is a user (role user: no os.peers.manage): her pairing is refused even though files is granted.
    let (code, _) = peers.start_pair("ann", now());
    let ann = peers.accept(&code, "pc", now()).unwrap();
    let e = battalion_host::peerlink::serve_call(&api, &ann.id, "os_fs_list", json!({"path": ""})).unwrap_err();
    assert_eq!(e.code, "permission", "{e}");
    // A person no longer in the registry.
    let (code, _) = peers.start_pair("gone", now());
    let gone = peers.accept(&code, "pc", now()).unwrap();
    let e = battalion_host::peerlink::serve_call(&api, &gone.id, "os_fs_list", json!({"path": ""})).unwrap_err();
    assert_eq!(e.code, "permission", "{e}");
    assert!(e.message.contains("no longer on this computer"), "{e}");
    // An id this computer does not know.
    assert_eq!(battalion_host::peerlink::serve_call(&api, "pnosuchpeer0", "os_fs_list", json!({})).unwrap_err().code, "unpaired");
}

#[test]
fn unpair_on_the_listener_closes_the_socket_at_once_and_the_dialer_stops() {
    let p = paired();
    let (l, d, id) = (&p.listener, &p.dialer, p.id.as_str());
    let t = Instant::now();
    call(l, "os_peer_remove", json!({"id": id})).unwrap();
    assert!(until(Duration::from_secs(3), || d.core.peer_links.status(id) == Status::Unpaired), "the dialer hears bye: {:?}", d.core.peer_links.status(id));
    assert!(t.elapsed() < Duration::from_secs(3));
    assert!(!l.core.peer_links.is_online(id));
    let e = d.core.peer_links.call(id, "os_fs_list", json!({})).unwrap_err();
    assert_eq!(e.code, "unreachable");
    // It does not dial again (the record stays listed on the dialer as unpaired by the other computer).
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(d.core.peer_links.status(id), Status::Unpaired);
    assert_eq!(call(d, "os_peer_list", json!({})).unwrap()["peers"][0]["status"], "unpaired");
}

#[test]
fn a_gateway_that_stops_closes_its_peer_sockets_but_keeps_the_pairing() {
    let p = paired();
    let (l, d, id) = (&p.listener, &p.dialer, p.id.as_str());
    drop(p.gw);
    assert!(until(Duration::from_secs(3), || !l.core.peer_links.is_online(id) && !d.core.peer_links.is_online(id)), "both sides see it go");
    assert_ne!(d.core.peer_links.status(id), Status::Unpaired, "no bye: the dialer keeps retrying");
    assert!(l.core.peers.get(id).is_some() && d.core.peers.get(id).is_some());
    assert_eq!(d.core.peer_links.call(id, "os_fs_list", json!({})).unwrap_err().code, "unreachable");
}

#[test]
fn unpair_on_the_dialer_says_bye_and_forgets_the_secret() {
    let p = paired();
    let (l, d, id) = (&p.listener, &p.dialer, p.id.as_str());
    // PAIR-QA: Files on the dialer listed the roots, so it hears the unpair.
    install_files_app(d);
    let heard = fs_events(d);
    assert_eq!(root_entry(d, id).unwrap()["kind"], "peer");
    let r = call(d, "os_peer_remove", json!({"id": id})).unwrap();
    assert_eq!(r, json!({"removed": true, "secretRemoved": true}));
    assert!(heard.lock().unwrap().iter().any(|e| e["id"] == FILES_APP && e["root"] == id && e["status"] == "unpaired"), "{:?}", heard.lock().unwrap());
    assert!(root_entry(d, id).is_none(), "gone from the roots");
    // PAIR-FU (docs/pairing.md): the listener hears bye and drops its record at once (no "unpaired on the other side" row).
    assert!(until(Duration::from_secs(3), || l.core.peers.get(id).is_none()), "the listener drops its record on bye");
    assert_eq!(call(l, "os_peer_list", json!({})).unwrap()["peers"].as_array().unwrap().len(), 0);
    assert_eq!(l.core.peer_links.call(id, "os_fs_list", json!({})).unwrap_err().code, "unreachable");
    assert!(!d.core.peer_links.is_online(id));
}

#[test]
fn a_live_link_keeps_last_seen_fresh_on_both_sides_and_saves_it_throttled() {
    let p = paired();
    let (l, d, id) = (&p.listener, &p.dialer, p.id.as_str());
    // Frames (the hello, then pings) mark each side's record seen without a call.
    assert!(until(Duration::from_secs(3), || d.core.peers.get(id).is_some_and(|x| x.last_seen.is_some())), "the dialer's record is seen");
    let first = l.core.peers.get(id).unwrap().last_seen.unwrap();
    std::thread::sleep(Duration::from_millis(30));
    l.core.peers.touch_seen(id, first + 10);
    assert_eq!(l.core.peers.get(id).unwrap().last_seen, Some(first + 10), "kept in memory at every frame");
    // The disk write is throttled (peers.lastSeenSaveMs): a touch right after the first write does not rewrite the file.
    let file = p._dirs.0.path().join("os").join("peers").join("peers.json");
    assert!(file.is_file(), "{file:?}");
    l.core.peers.touch_seen(id, first + 20);
    let saved = std::fs::read_to_string(&file).unwrap();
    l.core.peers.touch_seen(id, first + 30);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), saved);
    assert_eq!(call(l, "os_peer_list", json!({})).unwrap()["peers"][0]["lastSeen"], json!(first + 30));
}

#[test]
fn a_bearer_the_listener_does_not_know_is_refused_and_the_dialer_stops() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let l = shell_at(a.path(), fast());
    let gw = gateway(&l);
    let d = shell_at(b.path(), fast());
    d.core.vault.create(PASS).unwrap();
    // A pairing the listener never made (or unpaired while this computer was off): its bearer is refused with 401.
    let acc = stranger();
    d.core.peers.add_dialer(&d.core.vault, "owner", &format!("http://{}", gw.addr()), &acc, "server", true, now()).unwrap();
    d.dial_peers();
    assert!(until(Duration::from_secs(5), || d.core.peer_links.status(&acc.id) == Status::Unpaired), "{:?}", d.core.peer_links.status(&acc.id));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(d.core.peer_links.status(&acc.id), Status::Unpaired, "it stops dialing");
    assert!(!l.core.peer_links.is_online(&acc.id));
}

/// A listener that answers the upgrade and then never reads (so never pongs) or answers: a computer that hung.
fn silent_listener() -> (SocketAddr, std::thread::JoinHandle<()>) {
    let srv = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = srv.local_addr().unwrap();
    let t = std::thread::spawn(move || {
        let (s, _) = srv.accept().unwrap();
        drop(srv);
        let ws = tungstenite::accept(s).unwrap();
        std::thread::sleep(Duration::from_secs(3));
        drop(ws);
    });
    (addr, t)
}

#[test]
fn a_silent_computer_times_calls_out_then_goes_offline_and_calls_answer_at_once() {
    let b = tempfile::tempdir().unwrap();
    let d = shell_at(b.path(), json!({"pingMs": 400, "callTimeoutMs": 300, "reconnectMinMs": 50, "reconnectMaxMs": 200, "pollMs": 10}));
    d.core.vault.create(PASS).unwrap();
    let (addr, t) = silent_listener();
    let acc = stranger();
    d.core.peers.add_dialer(&d.core.vault, "owner", &format!("http://{addr}"), &acc, "hung", true, now()).unwrap();
    // No link yet: unreachable at once.
    let t0 = Instant::now();
    assert_eq!(d.core.peer_links.call(&acc.id, "os_fs_list", json!({})).unwrap_err().code, "unreachable");
    assert!(t0.elapsed() < Duration::from_millis(100));
    d.dial_peers();
    assert!(until(Duration::from_secs(5), || d.core.peer_links.is_online(&acc.id)));
    // Online but silent: a call times out at peers.callTimeoutMs.
    let t0 = Instant::now();
    assert_eq!(d.core.peer_links.call(&acc.id, "os_fs_list", json!({})).unwrap_err().code, "timeout");
    assert!(t0.elapsed() >= Duration::from_millis(250) && t0.elapsed() < Duration::from_millis(1500), "{:?}", t0.elapsed());
    // Two missed pings: offline (well before the silent side lets go at 3 s), and a call answers at once.
    let t0 = Instant::now();
    assert!(until(Duration::from_millis(2000), || !d.core.peer_links.is_online(&acc.id)), "offline after two missed pings");
    assert!(t0.elapsed() < Duration::from_millis(1500));
    let t1 = Instant::now();
    assert_eq!(d.core.peer_links.call(&acc.id, "os_fs_list", json!({})).unwrap_err().code, "unreachable");
    assert!(t1.elapsed() < Duration::from_millis(100));
    t.join().unwrap();
}

#[test]
fn after_a_restart_the_link_waits_locked_until_the_keystore_is_unlocked_then_holds_the_secret() {
    let p = paired();
    let (l, id) = (&p.listener, p.id.clone());
    // Restart the dialer: a new host on the same home, its vault locked.
    let home = p.dialer_home.clone();
    drop(p.dialer);
    assert!(until(Duration::from_secs(3), || !l.core.peer_links.is_online(&id)), "the old host's link ends with it");
    let d = shell_at(&home, fast());
    assert!(!d.core.vault.status().unlocked);
    d.start_peer_links();
    assert!(until(Duration::from_secs(3), || d.core.peer_links.status(&id) == Status::Locked), "{:?}", d.core.peer_links.status(&id));
    std::thread::sleep(Duration::from_millis(300));
    assert!(!l.core.peer_links.is_online(&id), "no secret, no link");
    assert_eq!(call(&d, "os_peer_list", json!({})).unwrap()["peers"][0]["status"], "locked");
    // Unlocked: it connects.
    d.core.vault.unlock(PASS).unwrap();
    assert!(until(Duration::from_secs(5), || d.core.peer_links.is_online(&id) && l.core.peer_links.is_online(&id)));
    // Locked again: the secret stays in memory, so a dropped link comes back without the vault.
    d.core.vault.lock();
    let first = l.core.peer_links.socket_of(&id).unwrap();
    assert!(l.core.peer_links.reconnect(&id), "the listener drops the socket (no bye)");
    assert!(
        until(Duration::from_secs(5), || d.core.peer_links.is_online(&id) && l.core.peer_links.socket_of(&id).is_some_and(|n| n != first)),
        "a new socket, opened with the held secret: {:?}",
        d.core.peer_links.status(&id)
    );
    assert!(!d.core.vault.status().unlocked);
    // Nothing stored the secret anywhere but the vault.
    let bearer_files = [d.core.paths.os_json(), d.core.paths.peers_dir().join("peers.json")];
    let held = d.core.vault.clone();
    held.unlock(PASS).unwrap();
    let secret = d.core.peers.dialer_bearer(&held, &id).unwrap();
    let secret = secret.split_once('.').unwrap().1.to_string();
    for f in bearer_files {
        assert!(!std::fs::read_to_string(&f).unwrap_or_default().contains(&secret), "{}", f.display());
    }
}

// ---- PAIR-3: the peer root in Files -------------------------------------------------------------------------------------------

/// The app a page of Files would be: installed (stopped), with files.read and files.write.
const FILES_APP: &str = "files-probe";

fn install_files_app(api: &ShellApi) {
    let paths = &api.core.paths;
    let vdir = paths.version_dir(FILES_APP, "1.0.0").unwrap();
    std::fs::create_dir_all(vdir.join("ui")).unwrap();
    std::fs::write(vdir.join("ui/index.html"), "<!doctype html>").unwrap();
    let manifest = json!({
        "manifest": 1, "id": FILES_APP, "name": "Files Probe", "version": "1.0.0", "contract": {"min": 1, "max": 1},
        "ui": {"entry": "ui/index.html"}, "permissions": ["files.read", "files.write"]
    });
    std::fs::write(vdir.join("app.json"), manifest.to_string()).unwrap();
    let cur = battalion_host::Current { version: "1.0.0".into(), previous: None, state: battalion_host::AppState::Stopped, public_key: String::new(), owner: None };
    battalion_host::store::write_json(&paths.current_json(FILES_APP).unwrap(), &cur).unwrap();
}

/// A file call of the Files app's page (`os_frame_fs`), as the owner.
fn fs(api: &ShellApi, cmd: &str, args: Value) -> Result<Value, String> {
    call(api, "os_frame_fs", json!({"id": FILES_APP, "cmd": cmd, "args": args}))
}

/// The root `id` of `os_fs_roots`.
fn root_entry(api: &ShellApi, id: &str) -> Option<Value> {
    fs(api, "os_fs_roots", json!({})).unwrap().as_array().unwrap().iter().find(|r| r["id"] == id).cloned()
}

/// The Files events the owner's shell hears (`os://frame-fs-changed` payloads).
fn fs_events(api: &ShellApi) -> Arc<std::sync::Mutex<Vec<Value>>> {
    let heard: Arc<std::sync::Mutex<Vec<Value>>> = Arc::default();
    let h = heard.clone();
    api.events().listen(Arc::new(move |e: &battalion_host::caps::Event| {
        if e.kind == battalion_host::shell::events::FRAME_FS_CHANGED && e.for_shell_user(access::MAIN, Some("owner")) {
            h.lock().unwrap().push(e.data.clone());
        }
    }));
    heard
}

#[test]
fn a_paired_computer_is_its_own_root_in_files_browsed_read_and_copied_both_ways() {
    let p = paired();
    let (l, d, id) = (&p.listener, &p.dialer, p.id.as_str());
    install_files_app(l);
    install_files_app(d);
    std::fs::create_dir_all(files_of(l).join("docs")).unwrap();
    std::fs::write(files_of(l).join("docs/on-server.txt"), "server").unwrap();
    std::fs::write(files_of(d).join("on-pc.txt"), "pc").unwrap();
    // The dialer's Files lists the server as its own computer: kind peer, the name it has here, online, changes allowed.
    let name = call(d, "os_peer_list", json!({})).unwrap()["peers"][0]["name"].clone();
    let r = root_entry(d, id).expect("the peer root is listed");
    assert_eq!((r["kind"].as_str(), r["status"].as_str(), r["writable"].as_bool(), r["trash"].as_bool()), (Some("peer"), Some("online"), Some(true), Some(false)), "{r}");
    assert_eq!(r["label"], name);
    // Renamed on this side: the root's label follows.
    let heard = fs_events(d);
    call(d, "os_peer_set", json!({"id": id, "name": "Droplet"})).unwrap();
    assert_eq!(root_entry(d, id).unwrap()["label"], "Droplet");
    // PAIR-QA: and an open Files is told (same status), so its sidebar reads the roots again and shows the new name.
    assert!(until(Duration::from_secs(2), || heard.lock().unwrap().iter().any(|e| e["root"] == id && e["status"] == "online")), "{:?}", heard.lock().unwrap());
    // Browse and read the server from the PC...
    let v = fs(d, "os_fs_list", json!({"root": id, "path": "docs"})).unwrap();
    assert!(v.to_string().contains("on-server.txt"), "{v}");
    let v = fs(d, "os_fs_read", json!({"root": id, "path": "docs/on-server.txt"})).unwrap();
    assert_eq!(v["data"], "server", "{v}");
    // ...and the PC from the server, over the same socket (the server lists the PC as a peer root too).
    assert_eq!(root_entry(l, id).unwrap()["kind"], "peer");
    let v = fs(l, "os_fs_read", json!({"root": id, "path": "on-pc.txt"})).unwrap();
    assert_eq!(v["data"], "pc", "{v}");
    // Copy local -> peer and peer -> local (the host's cross-root copy, with a job), and a move.
    fs(d, "os_fs_copy", json!({"from": "on-pc.txt", "to": "docs/from-pc.txt", "toRoot": id, "job": "j1"})).unwrap();
    assert_eq!(std::fs::read_to_string(files_of(l).join("docs/from-pc.txt")).unwrap(), "pc");
    fs(d, "os_fs_copy", json!({"root": id, "from": "docs", "to": "server-docs", "toRoot": "local"})).unwrap();
    assert_eq!(std::fs::read_to_string(files_of(d).join("server-docs/on-server.txt")).unwrap(), "server");
    fs(l, "os_fs_rename", json!({"from": "docs/from-pc.txt", "to": "back.txt", "toRoot": id})).unwrap();
    assert!(!files_of(l).join("docs/from-pc.txt").exists());
    assert_eq!(std::fs::read_to_string(files_of(d).join("back.txt")).unwrap(), "pc");
    // A copy inside the peer root is its own one-step call on the far side; a write and a delete land there.
    fs(d, "os_fs_copy", json!({"root": id, "from": "docs/on-server.txt", "to": "docs/copy.txt", "toRoot": id})).unwrap();
    assert!(files_of(l).join("docs/copy.txt").exists());
    fs(d, "os_fs_write", json!({"root": id, "path": "w.txt", "data": "hi"})).unwrap();
    assert_eq!(std::fs::read_to_string(files_of(l).join("w.txt")).unwrap(), "hi");
    fs(d, "os_fs_delete", json!({"root": id, "path": "w.txt"})).unwrap();
    assert!(!files_of(l).join("w.txt").exists());
    // The far side's rules hold: no way out of the person's Files, no trash on a peer root.
    let e = fs(d, "os_fs_read", json!({"root": id, "path": "../os/os.json"})).unwrap_err();
    assert!(e.contains("[bad_path]") || e.contains("[leaves_root]"), "{e}");
    assert!(fs(d, "os_fs_trash", json!({"root": id, "path": "docs/copy.txt"})).unwrap_err().contains("[unsupported]"));
}

#[test]
fn a_peer_root_is_listed_only_for_the_person_who_paired() {
    let p = paired();
    let (d, id) = (&p.dialer, p.id.as_str());
    let core = &d.core;
    let mine = battalion_host::roots::Roots::load(&core.paths).with_peers(&core.peers, &core.peer_links, "owner");
    assert!(mine.peer(id).is_some());
    let anns = battalion_host::roots::Roots::load(&core.paths).with_peers(&core.peers, &core.peer_links, "ann");
    assert!(anns.peers.is_empty() && !anns.list().to_string().contains(id), "{}", anns.list());
    assert_eq!(anns.target(&json!({"root": id})).err().unwrap().code, "no_root");
}

#[test]
fn with_changes_off_on_the_far_side_writes_are_refused_and_the_root_is_not_writable() {
    let p = paired();
    let (l, d, id) = (&p.listener, &p.dialer, p.id.as_str());
    install_files_app(d);
    std::fs::write(files_of(l).join("keep.txt"), "x").unwrap();
    // PAIR-QA: Files listed the roots (so it hears their events) while changes were on.
    let heard = fs_events(d);
    assert_eq!(root_entry(d, id).unwrap()["writable"], true);
    call(l, "os_peer_set", json!({"id": id, "grants": {"files": {"on": true, "write": false}}})).unwrap();
    // The far side's new hello reaches the PC at once: its root is shown read-only.
    assert!(until(Duration::from_secs(5), || root_entry(d, id).unwrap()["writable"] == false), "{:?}", root_entry(d, id));
    // PAIR-QA: and the app that listed roots is told (the same status, online), so it reads them again without a reopen.
    assert!(until(Duration::from_secs(5), || heard.lock().unwrap().iter().any(|e| e["root"] == id && e["status"] == "online")), "{:?}", heard.lock().unwrap());
    for (cmd, args) in [("os_fs_write", json!({"root": id, "path": "x.txt", "data": "no"})), ("os_fs_mkdir", json!({"root": id, "path": "dir"})), ("os_fs_delete", json!({"root": id, "path": "keep.txt"}))] {
        let e = fs(d, cmd, args).unwrap_err();
        assert!(e.contains("[permission]"), "{cmd}: {e}");
    }
    // A copy onto it is refused too, and leaves nothing behind.
    std::fs::write(files_of(d).join("a.txt"), "a").unwrap();
    assert!(fs(d, "os_fs_copy", json!({"from": "a.txt", "to": "a.txt", "toRoot": id})).unwrap_err().contains("[permission]"));
    assert_eq!(std::fs::read_dir(files_of(l)).unwrap().count(), 1, "only keep.txt");
    // Reads still work; changes back on, writes work again.
    assert!(fs(d, "os_fs_read", json!({"root": id, "path": "keep.txt"})).is_ok());
    call(l, "os_peer_set", json!({"id": id, "grants": {"files": {"on": true, "write": true}}})).unwrap();
    assert!(until(Duration::from_secs(5), || root_entry(d, id).unwrap()["writable"] == true));
    fs(d, "os_fs_write", json!({"root": id, "path": "x.txt", "data": "yes"})).unwrap();
}

#[test]
fn a_watch_on_a_peer_root_hears_the_far_sides_changes_over_the_link() {
    let p = paired();
    let (l, d, id) = (&p.listener, &p.dialer, p.id.as_str());
    install_files_app(d);
    // The far side's poll every 100 ms (its Files settings), so the test does not wait the default second.
    let mut doc: Value = serde_json::from_slice(&std::fs::read(l.core.paths.os_json()).unwrap()).unwrap();
    doc["fs"]["watchPollMs"] = json!(100);
    std::fs::write(l.core.paths.os_json(), doc.to_string()).unwrap();
    std::fs::create_dir_all(files_of(l).join("inbox")).unwrap();
    let heard = fs_events(d);
    let w = fs(d, "os_fs_watch", json!({"root": id, "path": "inbox"})).unwrap()["watch"].as_str().unwrap().to_string();
    std::fs::write(files_of(l).join("inbox/new.txt"), "n").unwrap();
    let got = |h: &[Value]| h.iter().any(|e| e["id"] == FILES_APP && e["watch"] == w && e["root"] == id && e["path"].as_str().is_some_and(|p| p.contains("new.txt")));
    assert!(until(Duration::from_secs(10), || got(&heard.lock().unwrap())), "{:?}", heard.lock().unwrap());
    // Unwatch: no more changes come.
    fs(d, "os_fs_unwatch", json!({"root": id, "watch": w})).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    heard.lock().unwrap().clear();
    std::fs::write(files_of(l).join("inbox/later.txt"), "l").unwrap();
    std::thread::sleep(Duration::from_millis(600));
    assert!(!heard.lock().unwrap().iter().any(|e| e["watch"] == w), "{:?}", heard.lock().unwrap());
}

#[test]
fn offline_is_told_at_once_answers_at_once_and_retry_reconnects() {
    // A long backoff, so only Retry brings the link back quickly.
    let mut slow = fast();
    slow["reconnectMaxMs"] = json!(60000);
    let p = paired_with(slow);
    let Pair { _dirs, listener: l, gw, dialer: d, id, .. } = p;
    install_files_app(d.as_ref());
    let heard = fs_events(&d);
    assert_eq!(root_entry(&d, &id).unwrap()["status"], "online");
    // Online: Retry drops the socket and the dialer opens a new one.
    let before = d.core.peer_links.socket_of(&id);
    fs(&d, "os_fs_roots", json!({"retry": id})).unwrap();
    assert!(until(Duration::from_secs(5), || d.core.peer_links.is_online(&id) && d.core.peer_links.socket_of(&id) != before));
    assert!(fs(&d, "os_fs_roots", json!({"retry": "nosuchpeer"})).unwrap_err().contains("[no_root]"));
    // The server goes away: the PC's Files hears Offline (an event for the app that listed roots), and calls answer at once.
    let addr = gw.addr();
    drop(gw);
    assert!(until(Duration::from_secs(5), || heard.lock().unwrap().iter().any(|e| e["id"] == FILES_APP && e["root"] == id.as_str() && e["status"] == "offline")), "{:?}", heard.lock().unwrap());
    let t = Instant::now();
    let e = fs(&d, "os_fs_list", json!({"root": id, "path": ""})).unwrap_err();
    assert!(e.contains("[unreachable]") && t.elapsed() < Duration::from_millis(500), "{e} in {:?}", t.elapsed());
    assert!(fs(&d, "os_fs_watch", json!({"root": id, "path": ""})).unwrap_err().contains("[unreachable]"));
    assert_ne!(root_entry(&d, &id).unwrap()["status"], "online");
    // Let the backoff grow past what the test waits, bring the server back on the same address, and Retry: online now.
    std::thread::sleep(Duration::from_secs(3));
    let gw2 = Gateway::start(l.clone(), WebSettings { listen: addr.to_string(), ..WebSettings::default() }, false).unwrap();
    heard.lock().unwrap().clear();
    let t = Instant::now();
    fs(&d, "os_fs_roots", json!({"retry": id})).unwrap();
    assert!(until(Duration::from_secs(2), || d.core.peer_links.is_online(&id)), "Retry dials at once ({:?}): {:?}", t.elapsed(), d.core.peer_links.status(&id));
    assert!(until(Duration::from_secs(2), || heard.lock().unwrap().iter().any(|e| e["root"] == id.as_str() && e["status"] == "online")));
    assert!(fs(&d, "os_fs_list", json!({"root": id, "path": ""})).is_ok());
    drop(gw2);
}

/// One raw HTTP exchange: the status and the body bytes.
fn http_raw(addr: SocketAddr, raw: &[u8]) -> (u16, Vec<u8>) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    s.write_all(raw).unwrap();
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    let head_end = out.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4).unwrap_or(out.len());
    let status = String::from_utf8_lossy(&out[..head_end]).split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    (status, out[head_end..].to_vec())
}

#[test]
fn the_gateways_file_routes_reach_a_peer_root() {
    let p = paired();
    let (l, d, id) = (&p.listener, &p.dialer, p.id.as_str());
    let addr = p.gw.addr();
    std::fs::write(files_of(d).join("pc.bin"), b"pc-bytes").unwrap();
    // A browser on the server downloads from the PC and lists its root...
    let (st, body) = http_raw(addr, format!("GET /v1/files/pc.bin?root={id} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes());
    assert_eq!((st, body.as_slice()), (200, b"pc-bytes".as_slice()), "{}", String::from_utf8_lossy(&body));
    let (st, v) = http(addr, &format!("GET /v1/files/?root={id} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"));
    assert_eq!(st, 200, "{v}");
    assert!(v.to_string().contains("pc.bin"), "{v}");
    // ...and uploads to it (chunks into a temp name there, renamed in).
    let mut req = format!("POST /v1/upload?root={id}&path=up.txt HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nX-BOS-CSRF: 1\r\nContent-Type: application/octet-stream\r\nContent-Length: 5\r\nConnection: close\r\n\r\n").into_bytes();
    req.extend_from_slice(b"hello");
    let (st, body) = http_raw(addr, &req);
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&body));
    assert_eq!(std::fs::read_to_string(files_of(d).join("up.txt")).unwrap(), "hello");
    // Unknown root: no_root, never another person's computer.
    let (_, v) = http(addr, &format!("GET /v1/files/?root=nosuchpeer HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"));
    assert_eq!(v["code"], "no_root", "{v}");
    let _ = l;
}

/// PAIR-QA (ticket d4f56b90): with the shipped ping (15 s) and poll, a call answers at once both ways. In the real
/// two-OS run every peer call took one ping (15 s): an answer waited in the queue until the next frame woke the socket loop.
#[test]
fn a_call_answers_at_once_with_the_shipped_ping() {
    let shipped = json!({"pairCodeTtlMs": 600000, "pairAttemptsPerMinute": 5});
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let listener = shell_at(a.path(), shipped.clone());
    let gw = gateway(&listener);
    let dialer = shell_at(b.path(), shipped);
    dialer.core.vault.create(PASS).unwrap();
    let start = call(&listener, "os_peer_pair_start", json!({"url": format!("http://{}", gw.addr())})).unwrap();
    let id = call(&dialer, "os_peer_add", json!({"link": start["link"]})).unwrap()["id"].as_str().unwrap().to_string();
    assert!(until(Duration::from_secs(10), || dialer.core.peer_links.is_online(&id) && listener.core.peer_links.is_online(&id)));
    // Let both sides' first hello and ping pass, so the next call does not ride on them.
    std::thread::sleep(Duration::from_millis(500));
    let mut took = Vec::new();
    for (who, side) in [("listener", &listener), ("dialer", &dialer), ("listener", &listener), ("dialer", &dialer)] {
        let t = Instant::now();
        side.core.peer_links.call(&id, "os_fs_list", json!({"path": ""})).unwrap();
        took.push((who, t.elapsed()));
    }
    assert!(took.iter().all(|(_, t)| *t < Duration::from_secs(2)), "each call answers at once (one ping is 15 s): {took:?}");
    drop(gw);
}

/// SITE-3: `services` is off for a new pairing; turned on, a call goes to the app that serves it here (none in this home:
/// `not_available`, said plainly). The grant is the serving side's: the other side's grant changes nothing.
#[test]
fn services_is_off_until_granted_and_is_served_by_an_app() {
    let p = paired();
    let (l, d, id) = (&p.listener, &p.dialer, p.id.as_str());
    let code = |r: Result<Value, battalion_host::peerlink::CallError>| r.unwrap_err();
    let e = code(d.core.peer_links.call(id, "os_services_list", json!({"target": "this-pc"})));
    assert_eq!(e.code, "permission", "{e}");
    assert!(l.core.peers.get(id).unwrap().grants.get("services").is_none_or(|g| !g.on));
    call(d, "os_peer_set", json!({"id": id, "grants": {"services": {"on": true, "write": true}}})).unwrap();
    assert_eq!(code(d.core.peer_links.call(id, "os_services_list", json!({}))).code, "permission");
    call(l, "os_peer_set", json!({"id": id, "grants": {"services": {"on": true, "write": false}}})).unwrap();
    let e = code(d.core.peer_links.call(id, "os_services_plan", json!({"target": "this-pc", "op": "new-site"})));
    assert_eq!(e.code, "not_available", "{e}");
    assert!(e.message.contains("no app on this computer serves services"), "{e}");
    // Files grants are untouched by it.
    assert!(d.core.peer_links.call(id, "os_fs_list", json!({"path": ""})).is_ok());
}

/// SERVER-SETUP-1: the `setup` capability (docs/pairing.md section 13): on unless the far side turns it off; the check reports what
/// it was asked about (never guessing a port it cannot read); a grant turns on only an app-served capability, for that pairing; an
/// app no catalog there knows is said plainly; `call` passes only an app-served capability's calls.
#[test]
fn setup_checks_installs_and_grants_on_the_paired_computer() {
    let p = paired();
    let (l, d, id) = (&p.listener, &p.dialer, p.id.as_str());
    let port = p.gw.addr().port();
    let v = call(d, "os_peer_setup", json!({"id": id, "step": "check", "apps": ["services"], "ports": [port]})).unwrap();
    assert_eq!(v["apps"], json!([{"id": "services", "installed": false}]), "{v}");
    assert_eq!(v["ports"][0]["port"], json!(port), "{v}");
    if let Some(used) = v["ports"][0].get("inUse") {
        assert_eq!(used, &json!(true), "the far gateway listens on its own port: {v}");
    }
    assert_eq!(v["grants"]["setup"]["on"], json!(true), "{v}");
    assert_eq!(v["grants"]["services"]["on"], json!(false), "{v}");
    assert_eq!(v["keystore"]["exists"], json!(false), "{v}");
    assert!(v["os"].is_string() && v["name"].is_string(), "{v}");
    assert!(call(d, "os_peer_setup", json!({"id": id, "step": "check", "apps": ["../x"]})).unwrap_err().contains("not an app id"));

    // Only an app-served capability is turned on from here, and only for this pairing.
    let e = call(d, "os_peer_setup", json!({"id": id, "step": "grant", "capability": "files", "write": true})).unwrap_err();
    assert!(e.ends_with("[permission]"), "{e}");
    let g = call(d, "os_peer_setup", json!({"id": id, "step": "grant", "capability": "services", "write": true})).unwrap();
    assert_eq!(g, json!({"capability": "services", "on": true, "write": true}));
    assert_eq!(l.core.peers.get(id).unwrap().grants.get("services").map(|g| (g.on, g.write)), Some((true, true)));
    // With it on, the call reaches the far side's app (none here) and says so.
    let e = call(d, "os_peer_setup", json!({"id": id, "step": "call", "cmd": "os_services_list", "args": {"target": "this-pc"}})).unwrap_err();
    assert!(e.contains("no app on this computer serves services"), "{e}");
    let e = call(d, "os_peer_setup", json!({"id": id, "step": "call", "cmd": "os_fs_list", "args": {"path": ""}})).unwrap_err();
    assert!(e.ends_with("[bad_args]"), "{e}");

    // An app no catalog there knows.
    let e = call(d, "os_peer_setup", json!({"id": id, "step": "install", "app": "services"})).unwrap_err();
    assert!(e.ends_with("[not_found]") && e.contains("catalogs"), "{e}");
    assert!(call(d, "os_peer_setup", json!({"id": id, "step": "nope"})).unwrap_err().ends_with("[bad_args]"));
    assert!(call(d, "os_peer_setup", json!({"id": "pnosuchpeer0", "step": "check"})).unwrap_err().ends_with("[not_found]"));

    // The far side turns it off: every step answers permission, in plain words.
    call(l, "os_peer_set", json!({"id": id, "grants": {"setup": {"on": false, "write": false}}})).unwrap();
    let e = call(d, "os_peer_setup", json!({"id": id, "step": "check"})).unwrap_err();
    assert!(e.ends_with("[permission]") && e.contains("Can set this computer up"), "{e}");
}

/// FS-PRIVATE-1: a paired computer with file sharing and changes on gets nothing from a folder apps can't see, and a watch on the folder
/// above it stays silent.
#[test]
fn a_paired_computer_does_not_reach_a_private_folder() {
    let p = paired();
    let files = files_of(&p.listener);
    std::fs::create_dir_all(files.join("Dev/work")).unwrap();
    std::fs::write(files.join("Dev/work/code.rs"), "secret text").unwrap();
    let far = |cmd: &str, args: Value| p.dialer.core.peer_links.call(&p.id, cmd, args);
    for (cmd, args) in [
        ("os_fs_list", json!({"path": "Dev/work"})),
        ("os_fs_stat", json!({"path": "Dev/work"})),
        ("os_fs_read", json!({"path": "Dev/work/code.rs"})),
        ("os_fs_write", json!({"path": "Dev/work/code.rs", "data": "evil"})),
        ("os_fs_copy", json!({"from": "Dev/work", "to": "out"})),
        ("os_fs_copy", json!({"from": "Dev", "to": "out"})),
        ("os_fs_rename", json!({"from": "Dev", "to": "out"})),
        ("os_fs_rename", json!({"from": "Dev/work/code.rs", "to": "out"})),
        ("os_fs_trash", json!({"path": "Dev"})),
        ("os_fs_delete", json!({"path": "Dev", "recursive": true})),
        ("os_fs_watch", json!({"path": "Dev/work"})),
    ] {
        assert_eq!(far(cmd, args.clone()).unwrap_err().code, "private", "{cmd} {args}");
    }
    assert!(!files.join("out").exists());
    assert_eq!(std::fs::read_to_string(files.join("Dev/work/code.rs")).unwrap(), "secret text");
    let list = far("os_fs_list", json!({"path": "Dev"})).unwrap();
    assert_eq!((list["entries"].as_array().unwrap().len(), &list["hidden"]), (0, &json!(1)), "{list}");
    let w = far("os_fs_watch", json!({"path": "Dev"})).unwrap()["watch"].as_str().unwrap().to_string();
    let (tx, told) = std::sync::mpsc::channel();
    p.dialer.core.peer_links.subscribe(&p.id, &w, Arc::new(move |c: Value| drop(tx.send(c.to_string())))).unwrap();
    std::fs::write(files.join("Dev/work/more.rs"), "x").unwrap();
    std::fs::write(files.join("Dev/seen.txt"), "x").unwrap();
    let mut got = told.recv_timeout(Duration::from_secs(10)).unwrap();
    while let Ok(c) = told.recv_timeout(Duration::from_millis(1500)) {
        got.push_str(&c);
    }
    assert!(got.contains("seen.txt") && !got.contains("work"), "{got}");
}
