// SPDX-License-Identifier: MPL-2.0
//! PEER-UPDATE-1 (docs/pairing.md section 14) over a real link in one process: a "server" home behind a gateway and a "desktop" home
//! that dials it. What runs there and what is newer here, the transfer (also cut in the middle), the server's own checks (signature,
//! platform, version), its grant, the outcome of the apply step (done, rolled back, never started), an app installed the same way,
//! and the pairing that stays. The apply step itself (`osapply`) has its own tests; here this test plays it.

#[path = "../../battalion-host/src/test_home.rs"]
mod test_home;

use base64::Engine;
use battalion_host::armory::osupdate::OsFeed;
use battalion_host::keyvault::{KeyVault, VaultSettings};
use battalion_host::osupdate::SERVER_PLATFORM_KEY;
use battalion_host::peerupdate::{self, ApplySeam, Begin, OsPackages, Phase, Run};
use battalion_host::shell::{access, CoreParts, HostKind, ShellApi, ShellCore, ShellCtx, ShellHooks};
use battalion_host::{Paths, Principal, Transport};
use battalion_server::{Gateway, WebSettings};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const HERE: &str = "1.0.0";
const NEW: &str = "1.1.0";

// ---- keys and packages ------------------------------------------------------------------------------------------------------

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}
struct Key(ed25519_dalek::SigningKey, u8);
impl Key {
    fn new(seed: u8) -> Key {
        Key(ed25519_dalek::SigningKey::from_bytes(&[seed; 32]), seed)
    }
    fn line(&self) -> String {
        let mut b = b"Ed".to_vec();
        b.extend([self.1; 8]);
        b.extend(self.0.verifying_key().to_bytes());
        b64(&b)
    }
    /// As `tauri.conf.json` holds it.
    fn conf(&self) -> String {
        b64(format!("untrusted comment: test\n{}\n", self.line()).as_bytes())
    }
    fn minisig(&self, data: &[u8]) -> String {
        use blake2::Digest;
        use ed25519_dalek::Signer;
        let sig = self.0.sign(&blake2::Blake2b512::digest(data)).to_bytes();
        let mut bin = b"ED".to_vec();
        bin.extend([self.1; 8]);
        bin.extend(sig);
        let mut g = sig.to_vec();
        g.extend(b"t");
        format!("untrusted comment: test\n{}\ntrusted comment: t\n{}\n", b64(&bin), b64(&self.0.sign(&g).to_bytes()))
    }
}
fn file_url(p: &Path) -> String {
    let s = p.display().to_string().replace('\\', "/");
    if s.starts_with('/') { format!("file://{s}") } else { format!("file:///{s}") }
}

// ---- two homes --------------------------------------------------------------------------------------------------------------

struct Hooks(HostKind, Option<OsPackages>);
impl ShellHooks for Hooks {
    fn host_kind(&self) -> HostKind {
        self.0
    }
    fn os_packages(&self) -> Option<OsPackages> {
        self.1.clone()
    }
}

fn shell_at(home: &Path, kind: HostKind, peers: Value, sources: Vec<String>, os: Option<OsPackages>) -> Arc<ShellApi> {
    let paths = Paths::new(home.join("os"));
    paths.ensure().unwrap();
    test_home::pin_files_root(&paths.os_json(), &home.join("owner-files"));
    let mut doc: Value = serde_json::from_slice(&std::fs::read(paths.os_json()).unwrap()).unwrap();
    doc["peers"] = peers;
    doc["armory"]["sources"] = json!(sources);
    std::fs::write(paths.os_json(), doc.to_string()).unwrap();
    battalion_host::userreg::save_users(&paths, &battalion_host::userreg::Users::default()).unwrap();
    let sup = battalion_host::Supervisor::new(paths.clone());
    let sups = battalion_host::supervisor::Supervisors::new(sup.clone());
    let (who, login, _) = battalion_host::auth::start(&paths);
    let armory = Arc::new(battalion_host::armory::Armory::new(paths.clone(), sup.clone(), "0.2.0"));
    if let Some(o) = &os {
        armory.trust_os_key(&o.feed.pubkey);
    }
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
    ShellApi::new(core, battalion_host::caps::Events::new(64), Box::new(Hooks(kind, os)))
}

fn call(api: &ShellApi, cmd: &str, args: Value) -> Result<Value, String> {
    let ctx = ShellCtx { principal: Principal::owner(), label: access::MAIN.into(), transport: Transport::Local };
    api.call(&ctx, cmd, args).map_err(|e| format!("{} [{}]", e.message, e.code))
}

fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out: {what}");
}

/// The desktop (`near`) and the server (`far`), paired; the update feed and catalog the desktop reads.
struct World {
    tmp: tempfile::TempDir,
    near: Arc<ShellApi>,
    far: Arc<ShellApi>,
    gw: Option<Gateway>,
    id: String,
}

impl World {
    fn new(far_key: &Key) -> World {
        World::with(far_key, json!({}), true)
    }

    fn with(far_key: &Key, near_extra: Value, far_applies: bool) -> World {
        let tmp = tempfile::tempdir().unwrap();
        // A ping of a few seconds: with 300 ms a PC that stood still for 0.6 s, as a busy one does, took the link down mid-test (SESSION-END-2).
        let fast = json!({"pingMs": 5000, "callTimeoutMs": 10000, "reconnectMinMs": 20, "reconnectMaxMs": 100, "pollMs": 5, "updatePollMs": 20, "updateChunkBytes": 4096, "updateResumeMs": 10000, "updateWaitMs": 10000, "name": "srv"});
        let mut near_peers = fast.clone();
        near_peers.as_object_mut().unwrap().extend(near_extra.as_object().unwrap().clone());
        let packages = |key: &Key, platform: &str, apply: bool| OsPackages {
            version: HERE.into(),
            feed: OsFeed { url: file_url(&tmp.path().join("latest.json")), pubkey: key.conf(), platform: platform.into() },
            prerelease_list: None,
            apply: apply.then(|| ApplySeam { state_file: tmp.path().join("update-state.json") }),
            how: if apply { "installer" } else { "image" },
        };
        let far = shell_at(&tmp.path().join("far"), HostKind::Server, fast, vec![], Some(packages(far_key, SERVER_PLATFORM_KEY, far_applies)));
        let gw = Gateway::start(far.clone(), WebSettings { listen: "127.0.0.1:0".into(), ..WebSettings::default() }, false).unwrap();
        let near = shell_at(&tmp.path().join("near"), HostKind::Desktop, near_peers, vec![file_url(&tmp.path().join("catalog.json"))], Some(packages(&Key::new(7), "windows-x86_64", false)));
        near.core.vault.create("correct horse battery").unwrap();
        let start = call(&far, "os_peer_pair_start", json!({"url": format!("http://{}", gw.addr())})).unwrap();
        let id = call(&near, "os_peer_add", json!({"link": start["link"]})).unwrap()["id"].as_str().unwrap().to_string();
        until("the link comes up", || near.core.peer_links.is_online(&id) && far.core.peer_links.is_online(&id));
        World { tmp, near, far, gw: Some(gw), id }
    }

    /// Publish a server package of `size` bytes, signed by the desktop's key, under `platform` in the desktop's feed.
    fn publish(&self, version: &str, platform: &str, size: usize) -> Vec<u8> {
        let bytes: Vec<u8> = (0..size).map(|i| (i * 31 % 251) as u8).collect();
        let f = self.tmp.path().join("bundle.tar.gz");
        std::fs::write(&f, &bytes).unwrap();
        let entry = json!({"url": file_url(&f), "signature": b64(Key::new(7).minisig(&bytes).as_bytes())});
        std::fs::write(self.tmp.path().join("latest.json"), json!({"version": version, "notes": "n", "platforms": {platform: entry}}).to_string()).unwrap();
        bytes
    }
    /// Publish a page-only app signed by `key` in the desktop's catalog, for the platform this test runs on.
    fn publish_app(&self, version: &str, key: &Key) {
        let src = self.tmp.path().join(format!("app-{version}"));
        std::fs::create_dir_all(src.join("ui")).unwrap();
        std::fs::write(src.join("ui/index.html"), "<!doctype html>").unwrap();
        std::fs::write(src.join("app.json"), json!({"manifest": 1, "id": "site-tool", "name": "Site Tool", "version": version, "contract": {"min": 1, "max": 1}, "ui": {"entry": "ui/index.html"}}).to_string()).unwrap();
        let pkg = self.tmp.path().join("site-tool.bosapp");
        battalion_host::armory::pack::write_zip(&battalion_host::armory::pack::app_files(&src, None, 100, 1 << 20).unwrap(), &pkg, 0).unwrap();
        let b = std::fs::read(&pkg).unwrap();
        let feed = self.tmp.path().join("feed.json");
        std::fs::write(&feed, json!({"version": version, "contract": 1, "platforms": {battalion_host::supervisor::platform_key(): {"url": file_url(&pkg), "signature": key.minisig(&b), "sha256": battalion_host::armory::sha256_hex(&b), "size": b.len()}}}).to_string()).unwrap();
        std::fs::write(self.tmp.path().join("catalog.json"), json!({"schema": 2, "apps": [{"id": "site-tool", "name": "Site Tool", "publicKey": key.line(), "contract": {"min": 1, "max": 1}, "channels": {"stable": file_url(&feed)}}]}).to_string()).unwrap();
    }

    fn state(&self, check: bool) -> Value {
        call(&self.near, "os_peer_update", json!({"id": self.id, "step": "state", "apps": ["site-tool"], "check": check})).unwrap()
    }
    fn start(&self, app: Option<&str>) -> Result<Value, String> {
        call(&self.near, "os_peer_update", json!({"id": self.id, "step": "start", "app": app}))
    }
    fn job(&self) -> Value {
        serde_json::to_value(self.near.core.peer_updates.near.job(&self.id)).unwrap()
    }
    fn ended(&self) -> Value {
        until("the job ends", || ["done", "failed"].contains(&self.job()["step"].as_str().unwrap_or("")));
        self.job()
    }
    fn inbox(&self) -> PathBuf {
        peerupdate::dir(&self.far.core.paths)
    }
    /// The apply step of the server, played by the test: take the request, answer `end`.
    fn applied(&self, phase: Phase, text: &str, rolled_back: bool) -> Begin {
        let req = self.inbox().join(peerupdate::REQUEST_FILE);
        until("the request", || req.is_file() && battalion_host::store::read_json::<Begin>(&req).is_ok());
        let b: Begin = battalion_host::store::read_json(&req).unwrap().unwrap();
        let run = Run { id: b.sha256.clone(), version: b.version.clone(), from: HERE.into(), phase, text: text.into(), rolled_back };
        battalion_host::store::write_json(&self.tmp.path().join("update-state.json"), &run).unwrap();
        std::fs::remove_file(req).unwrap();
        b
    }
    fn far_call(&self, cmd: &str, args: Value) -> Result<Value, battalion_host::peerlink::CallError> {
        self.near.core.peer_links.call(&self.id, cmd, args)
    }
    fn paired_still(&self) {
        assert!(self.near.core.peers.get(&self.id).is_some() && self.far.core.peers.get(&self.id).is_some());
        until("the link is up", || self.near.core.peer_links.is_online(&self.id));
        assert!(self.far_call("os_fs_list", json!({"path": ""})).is_ok());
    }
}

fn begin_of(bytes: &[u8], version: &str, platform: &str, key: &Key) -> Value {
    json!({"what": {"kind": "os"}, "version": version, "platform": platform, "size": bytes.len(), "sha256": battalion_host::armory::sha256_hex(bytes), "sigs": {"signature": b64(key.minisig(bytes).as_bytes())}})
}

// ---- the tests --------------------------------------------------------------------------------------------------------------

#[test]
fn a_server_is_offered_the_newer_version_takes_it_whole_and_stays_paired() {
    let w = World::new(&Key::new(7));
    // Nothing published: versions are shown, nothing is offered.
    let s = w.state(true);
    assert_eq!((&s["version"], &s["canUpdate"], &s["offer"], &s["old"]), (&json!(HERE), &json!(true), &Value::Null, &json!(false)), "{s}");
    assert!(w.start(None).unwrap_err().ends_with("[no_offer]"));
    // A feed with only the desktop's own builds (the AppImage's key too) offers a server nothing.
    w.publish(NEW, "linux-x86_64", 10);
    let s = w.state(true);
    assert!(s["offer"].is_null() && s["note"].as_str().unwrap().contains(SERVER_PLATFORM_KEY), "{s}");
    // Its own package: offered, sent, handed to the apply step exactly as published.
    let bytes = w.publish(NEW, SERVER_PLATFORM_KEY, 50_000);
    assert!(w.state(false)["offer"].is_null(), "a plain state reads no source");
    assert_eq!(w.state(true)["offer"]["version"], NEW);
    w.start(None).unwrap();
    let b = w.applied(Phase::Done, "BattalionOS 1.1.0 runs.", false);
    assert_eq!((b.version.as_str(), b.platform.as_str()), (NEW, SERVER_PLATFORM_KEY));
    assert_eq!(std::fs::read(w.inbox().join(peerupdate::PACKAGE_FILE)).unwrap(), bytes);
    let j = w.ended();
    assert_eq!((&j["step"], &j["text"], &j["name"]), (&json!("done"), &json!("BattalionOS 1.1.0 runs."), &json!("BattalionOS")), "{j}");
    w.paired_still();
    // Not newer: nothing to offer.
    w.publish(HERE, SERVER_PLATFORM_KEY, 10);
    assert!(w.state(true)["offer"].is_null());
}

#[test]
fn a_version_that_was_rolled_back_is_said_and_the_pairing_stays() {
    let w = World::new(&Key::new(7));
    w.publish(NEW, SERVER_PLATFORM_KEY, 9_000);
    w.state(true);
    w.start(None).unwrap();
    w.applied(Phase::Failed, "BattalionOS 1.0.0 runs again with its data as it was before.", true);
    let j = w.ended();
    assert_eq!((&j["step"], &j["rolledBack"]), (&json!("failed"), &json!(true)), "{j}");
    assert!(j["text"].as_str().unwrap().contains("runs again"), "{j}");
    w.paired_still();
    // It may be tried again.
    assert_eq!(w.state(true)["offer"]["version"], NEW);
}

#[test]
fn a_package_signed_by_a_key_the_server_does_not_trust_is_refused_and_deleted() {
    // The desktop trusts key 7 and sends; the server trusts key 8 only.
    let w = World::new(&Key::new(8));
    w.publish(NEW, SERVER_PLATFORM_KEY, 9_000);
    w.state(true);
    w.start(None).unwrap();
    let j = w.ended();
    assert_eq!(j["step"], "failed");
    assert!(j["text"].as_str().unwrap().contains("not signed by a key that computer trusts") && j["text"].as_str().unwrap().contains("nothing was changed"), "{j}");
    assert!(!w.inbox().join(peerupdate::PACKAGE_FILE).exists() && !w.inbox().join(peerupdate::REQUEST_FILE).exists());
    w.paired_still();
}

#[test]
fn the_server_refuses_a_wrong_platform_an_older_version_bad_names_and_unknown_calls_itself() {
    let w = World::new(&Key::new(7));
    let k = Key::new(7);
    let code = |v: Value| w.far_call(peerupdate::BEGIN, v).unwrap_err().code;
    assert_eq!(code(begin_of(b"x", NEW, "linux-x86_64", &k)), "wrong_platform");
    assert_eq!(code(begin_of(b"x", NEW, "windows-x86_64", &k)), "wrong_platform");
    assert_eq!(code(begin_of(b"x", HERE, SERVER_PLATFORM_KEY, &k)), "not_newer");
    assert_eq!(code(begin_of(b"x", "../../etc", SERVER_PLATFORM_KEY, &k)), "bad_args");
    let mut big = begin_of(b"x", NEW, SERVER_PLATFORM_KEY, &k);
    big["size"] = json!(u64::MAX);
    assert_eq!(code(big), "too_large");
    let mut app = begin_of(b"x", NEW, &battalion_host::supervisor::platform_key(), &k);
    app["what"] = json!({"kind": "app", "app": "../x"});
    assert_eq!(code(app), "bad_args");
    assert_eq!(code(json!({"path": "/etc/passwd"})), "bad_args");
    assert_eq!(w.far_call(peerupdate::APPLY, json!({"id": "nope"})).unwrap_err().code, "no_transfer");
    // Nothing else lives under the prefix.
    assert_eq!(w.far_call("os_peerupdate_run", json!({"cmd": "id"})).unwrap_err().code, "unsupported");
    assert!(!w.inbox().join(peerupdate::REQUEST_FILE).exists());
}

#[test]
fn the_servers_owner_turns_it_off() {
    let w = World::new(&Key::new(7));
    w.publish(NEW, SERVER_PLATFORM_KEY, 10);
    w.state(true);
    call(&w.far, "os_peer_set", json!({"id": w.id, "grants": {"update": {"on": false, "write": false}}})).unwrap();
    let e = call(&w.near, "os_peer_update", json!({"id": w.id, "step": "state"})).unwrap_err();
    assert!(e.ends_with("[permission]") && e.contains("Can update this computer"), "{e}");
    for cmd in [peerupdate::BEGIN, peerupdate::CHUNK, peerupdate::APPLY] {
        assert_eq!(w.far_call(cmd, begin_of(b"x", NEW, SERVER_PLATFORM_KEY, &Key::new(7))).unwrap_err().code, "permission", "{cmd}");
    }
    w.start(None).unwrap();
    w.ended();
    // The other grants are their own.
    assert!(call(&w.near, "os_peer_setup", json!({"id": w.id, "step": "check"})).is_ok());
    call(&w.far, "os_peer_set", json!({"id": w.id, "grants": {"update": {"on": true, "write": false}}})).unwrap();
    let j = w.ended();
    assert!(j["step"] == "failed" && j["text"].as_str().unwrap().contains("does not let this computer update it"), "{j}");
}

/// SEC-LAND-1: the way back. A server somebody broke into reaches the desktop's Files as before and nothing else, until the person
/// at the desktop turns a switch on; the desktop opens, sets up and updates the server without touching one.
#[test]
fn a_paired_server_cannot_open_set_up_or_update_the_desktop_until_its_owner_says_so() {
    let w = World::new(&Key::new(7));
    let k = Key::new(7);
    let back = |cmd: &str, args: Value| w.far.core.peer_links.call(&w.id, cmd, args);
    let mut app = begin_of(b"x", NEW, &battalion_host::supervisor::platform_key(), &k);
    app["what"] = json!({"kind": "app", "app": "site-tool"});
    let refused = |cmds: &[&str]| {
        for cmd in cmds {
            assert_eq!(back(cmd, app.clone()).unwrap_err().code, "permission", "{cmd}");
        }
    };
    let (update, setup, desktop) = ([peerupdate::STATE, peerupdate::BEGIN, peerupdate::CHUNK, peerupdate::APPLY], ["os_setup_check", "os_setup_install", "os_setup_grant"], ["os_desktop_ticket"]);
    refused(&update);
    refused(&setup);
    refused(&desktop);
    assert!(back("os_fs_list", json!({"path": ""})).is_ok());
    let on = |api: &ShellApi| {
        let l = call(api, "os_peer_list", json!({})).unwrap();
        ["files", "desktop", "setup", "update", "services"].map(|c| l["peers"][0]["grants"][c]["on"].as_bool().unwrap())
    };
    assert_eq!((on(&w.near), on(&w.far)), ([true, false, false, false, false], [true, true, true, true, false]), "what Settings shows on each");
    // Desktop to server: all three work.
    assert!(w.far_call(peerupdate::STATE, json!({})).is_ok() && w.far_call("os_setup_check", json!({})).is_ok());
    assert!(call(&w.near, "os_peer_open", json!({"id": w.id})).is_ok());
    // The desktop's owner turns one on: that one, no other.
    call(&w.near, "os_peer_set", json!({"id": w.id, "grants": {"update": {"on": true, "write": false}}})).unwrap();
    assert_eq!(back(peerupdate::BEGIN, app.clone()).unwrap()["have"], 0);
    refused(&setup);
    refused(&desktop);
}

/// SEC-LAND-1 (O6): a package nobody finishes sending is deleted after `peers.updateKeepMs`; one still in use is not.
#[test]
fn an_unfinished_package_goes_after_a_day() {
    let w = World::new(&Key::new(7));
    let data = vec![7u8; 1000];
    let b = begin_of(&data, NEW, SERVER_PLATFORM_KEY, &Key::new(7));
    w.far_call(peerupdate::BEGIN, b.clone()).unwrap();
    w.far_call(peerupdate::CHUNK, json!({"id": b["sha256"], "offset": 0, "data": b64(&data[..400])})).unwrap();
    let (package, incoming, request) = (w.inbox().join(peerupdate::PACKAGE_FILE), w.inbox().join(peerupdate::INCOMING_FILE), w.inbox().join(peerupdate::REQUEST_FILE));
    let cut_off = w.inbox().join("site-tool.bosapp");
    std::fs::write(&cut_off, "x").unwrap();
    let aged = |f: &Path, hours: u64| std::fs::File::options().write(true).open(f).unwrap().set_modified(std::time::SystemTime::now() - Duration::from_secs(hours * 3600)).unwrap();
    let look = || peerupdate::far::drop_stale(&w.far);
    for f in [&package, &incoming, &cut_off] {
        aged(f, 23);
    }
    look();
    assert!(package.exists() && incoming.exists() && cut_off.exists(), "23 hours: it may still go on");
    // Taken up again after two days: the pieces that arrived count.
    aged(&package, 48);
    w.far_call(peerupdate::BEGIN, b.clone()).unwrap();
    look();
    assert_eq!(std::fs::metadata(&package).unwrap().len(), 400);
    // Waiting for the apply step: that step's.
    battalion_host::store::write_json(&request, &b).unwrap();
    aged(&incoming, 25);
    look();
    assert!(package.exists());
    std::fs::remove_file(&request).unwrap();
    aged(&cut_off, 25);
    // The loop a server's boot starts looks on every round (20 ms here).
    w.far.start_peer_links();
    until("the server deletes them by itself", || !package.exists() && !incoming.exists() && !cut_off.exists());
    assert_eq!(w.far_call(peerupdate::BEGIN, b).unwrap()["have"], 0, "the same package starts over");
}

#[test]
fn an_interrupted_transfer_goes_on_where_it_stopped() {
    let w = World::new(&Key::new(7));
    let k = Key::new(7);
    // By hand: the pieces already there survive a new socket, a lost answer is seen, another package starts over.
    let data: Vec<u8> = (0..1000u32).map(|i| i as u8).collect();
    let b = begin_of(&data, NEW, SERVER_PLATFORM_KEY, &k);
    let id = b["sha256"].clone();
    assert_eq!(w.far_call(peerupdate::BEGIN, b.clone()).unwrap()["have"], 0);
    assert_eq!(w.far_call(peerupdate::CHUNK, json!({"id": id, "offset": 0, "data": b64(&data[..400])})).unwrap()["have"], 400);
    let before = w.near.core.peer_links.socket_of(&w.id);
    w.near.core.peer_links.reconnect(&w.id);
    until("a new socket", || w.near.core.peer_links.is_online(&w.id) && w.near.core.peer_links.socket_of(&w.id) != before);
    assert_eq!(w.far_call(peerupdate::BEGIN, b.clone()).unwrap()["have"], 400);
    assert_eq!(w.far_call(peerupdate::CHUNK, json!({"id": id, "offset": 0, "data": b64(&data[..400])})).unwrap_err().code, "offset");
    assert_eq!(w.far_call(peerupdate::APPLY, json!({"id": id})).unwrap_err().code, "incomplete");
    assert_eq!(w.far_call(peerupdate::CHUNK, json!({"id": id, "offset": 400, "data": b64(&[0u8; 700])})).unwrap_err().code, "too_large");
    assert_eq!(w.far_call(peerupdate::BEGIN, begin_of(b"other", NEW, SERVER_PLATFORM_KEY, &k)).unwrap()["have"], 0);

    // The job: the link is cut again and again while it sends, and the package still arrives whole.
    let bytes = w.publish(NEW, SERVER_PLATFORM_KEY, 600_000);
    w.state(true);
    w.start(None).unwrap();
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(150));
        w.near.core.peer_links.reconnect(&w.id);
    }
    w.applied(Phase::Done, "ok", false);
    assert_eq!(std::fs::read(w.inbox().join(peerupdate::PACKAGE_FILE)).unwrap(), bytes);
    assert_eq!(w.ended()["step"], "done");
}

#[test]
fn a_link_that_stays_down_ends_the_job_with_nothing_changed() {
    let mut w = World::with(&Key::new(7), json!({"updateResumeMs": 200, "updateChunkBytes": 64}), true);
    w.publish(NEW, SERVER_PLATFORM_KEY, 200_000);
    w.state(true);
    w.start(None).unwrap();
    until("pieces arrive", || std::fs::metadata(w.inbox().join(peerupdate::PACKAGE_FILE)).is_ok_and(|m| m.len() > 0));
    drop(w.gw.take());
    until("the job ends", || w.near.core.peer_updates.near.job(&w.id).is_some_and(|j| j.step.ended()));
    let text = w.near.core.peer_updates.near.job(&w.id).unwrap().text;
    assert!(text.contains("Nothing was changed there") && text.contains("where it stopped"), "{text}");
    assert!(!w.inbox().join(peerupdate::REQUEST_FILE).exists());
}

#[test]
fn a_server_without_the_apply_step_says_so_and_takes_nothing() {
    let w = World::with(&Key::new(7), json!({}), false);
    w.publish(NEW, SERVER_PLATFORM_KEY, 10);
    let s = w.state(true);
    assert_eq!((&s["canUpdate"], &s["how"], &s["version"]), (&json!(false), &json!("image"), &json!(HERE)), "{s}");
    assert_eq!(w.far_call(peerupdate::BEGIN, begin_of(b"x", NEW, SERVER_PLATFORM_KEY, &Key::new(7))).unwrap_err().code, "not_available");
}

#[test]
fn an_app_is_installed_and_updated_there_from_this_computers_catalog() {
    let w = World::new(&Key::new(7));
    let os_key = Key::new(7);
    let there = |w: &World| w.far.core.armory.installed().unwrap().into_iter().find(|a| a.id == "site-tool").map(|a| a.version);
    w.publish_app("1.0.0", &os_key);
    let s = w.state(true);
    assert_eq!(s["apps"][0], json!({"id": "site-tool", "installed": false, "version": null, "offer": {"version": "1.0.0", "name": "Site Tool"}}), "{s}");
    // The far computer's own catalogs do not list it; that is the point.
    assert!(w.far.core.armory.find("site-tool").is_err());
    w.start(Some("site-tool")).unwrap();
    let j = w.ended();
    assert_eq!((j["step"].as_str(), there(&w).as_deref()), (Some("done"), Some("1.0.0")), "{j}");
    // Newer: an update.
    w.publish_app("1.2.0", &os_key);
    assert_eq!(w.state(true)["apps"][0]["offer"]["version"], "1.2.0");
    w.start(Some("site-tool")).unwrap();
    let j = w.ended();
    assert_eq!((j["step"].as_str(), there(&w).as_deref()), (Some("done"), Some("1.2.0")), "{j}");
    // Another publisher's key: the server trusts neither it nor this computer's catalog.
    w.publish_app("1.3.0", &Key::new(9));
    w.state(true);
    w.start(Some("site-tool")).unwrap();
    let j = w.ended();
    assert!(j["step"] == "failed" && j["text"].as_str().unwrap().contains("not signed by a key that computer trusts"), "{j}");
    assert_eq!(there(&w).as_deref(), Some("1.2.0"));
    w.paired_still();
}
