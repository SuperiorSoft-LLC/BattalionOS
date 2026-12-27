// SPDX-License-Identifier: MPL-2.0
//! PAIR-1: the `os_peer_*` commands through `ShellApi`, as the desktop and the gateway call them. Two homes pair over a stand-in
//! for PAIR-2's `POST /v1/peer/pair` (tiny_http on port 0): owner-only right, the keystore gate, no secret in any answer, both
//! sides listed, rename and grants, unpair from either side.

mod common;

use battalion_host::shell::{access, CoreParts, HostKind, ShellApi, ShellCore, ShellCtx, ShellHooks};
use battalion_host::{Paths, Principal, Transport, UserId};
use serde_json::{json, Value};
use std::sync::Arc;

struct Kind(HostKind);
impl ShellHooks for Kind {
    fn host_kind(&self) -> HostKind {
        self.0
    }
}

fn shell(paths: &Paths, kind: HostKind) -> Arc<ShellApi> {
    common::test_home::pin_files_root(&paths.os_json(), &paths.root().parent().unwrap().join("owner-files"));
    let sup = battalion_host::Supervisor::new(paths.clone());
    let sups = battalion_host::supervisor::Supervisors::new(sup.clone());
    let (who, login, _) = battalion_host::auth::start(paths);
    let armory = Arc::new(battalion_host::armory::Armory::new(paths.clone(), sup.clone(), "0.2.0"));
    let cheap = battalion_host::keyvault::VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..Default::default() };
    let core = ShellCore::new(CoreParts {
        paths: paths.clone(),
        sup,
        sups,
        session: battalion_host::Session::new(who),
        login,
        auth: battalion_host::auth::Providers::shipped(),
        armory,
        pc_repo: Arc::new(battalion_host::armory::pcrepo::PcRepo::new(paths.clone())),
        vault: battalion_host::keyvault::KeyVault::open_with(paths, &cheap),
        cap_dispatch: None,
        net_grants: Arc::new(battalion_host::net::Grants::open(paths)),
        openwith: battalion_host::modules::openwith_slot(paths),
        catalog: battalion_host::modules::openwith_slot(paths),
    });
    ShellApi::new(core, battalion_host::caps::Events::new(64), Box::new(Kind(kind)))
}

fn home(d: &common::TestDir, name: &str) -> Paths {
    let p = Paths::new(d.join(name));
    p.ensure().unwrap();
    battalion_host::userreg::save_users(&p, &battalion_host::userreg::Users::default()).unwrap();
    p
}

fn owner() -> ShellCtx {
    ShellCtx { principal: Principal::owner(), label: access::MAIN.into(), transport: Transport::Local }
}

fn with(rights: &[&str]) -> ShellCtx {
    ShellCtx {
        principal: Principal { uid: UserId::new("pat").unwrap(), role: "custom".into(), rights: rights.iter().map(|r| r.to_string()).collect(), method: "test".into() },
        label: access::MAIN.into(),
        transport: Transport::Remote,
    }
}

const CMDS: &[&str] = &["os_peer_pair_start", "os_peer_pair_cancel", "os_peer_add", "os_peer_list", "os_peer_set", "os_peer_remove"];

/// Owner decision 2: only the owner may pair. The shipped admin role does not hold `os.peers.manage`; a person without it is
/// refused with the right named; an app window is refused whatever it holds.
#[test]
fn only_the_owner_holds_the_pairing_right() {
    let d = common::TestDir::new("bos-pair1-right");
    let api = shell(&home(&d, "home"), HostKind::Desktop);
    assert!(Principal::owner().holds("os.peers.manage"));
    let roles = battalion_host::userreg::Roles::default();
    for role in ["admin", "user", "guest"] {
        assert!(!roles.roles[role].iter().any(|r| r == "os.peers.manage"), "{role} must not pair by default");
    }
    let admin = with(&roles.roles["admin"].iter().map(String::as_str).collect::<Vec<_>>());
    for cmd in CMDS {
        let e = api.call(&admin, cmd, json!({"id": "p1", "link": "x"})).unwrap_err();
        assert!(e.message.contains("os.peers.manage"), "{cmd}: {e:?}");
        let app = ShellCtx { label: "app-my-app".into(), ..owner() };
        assert!(api.call(&app, cmd, json!({"id": "p1"})).is_err(), "{cmd} is for the shell only");
    }
    // The right alone is enough (role data can give it later).
    assert!(api.call(&with(&["os.peers.manage"]), "os_peer_list", Value::Null).is_ok());
}

#[test]
fn two_homes_pair_list_rename_and_unpair_through_the_commands() {
    let d = common::TestDir::new("bos-pair1-e2e");
    let server_home = home(&d, "server");
    let pc_home = home(&d, "pc");
    let server = shell(&server_home, HostKind::Server);
    let pc = shell(&pc_home, HostKind::Desktop);
    let me = owner();

    // The listener's pairing route, as PAIR-2 will serve it.
    let http = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let port = http.server_addr().to_ip().unwrap().port();
    let s = server.clone();
    let route = std::thread::spawn(move || {
        let mut rq = http.recv().unwrap();
        let mut body = String::new();
        rq.as_reader().read_to_string(&mut body).unwrap();
        let v: Value = serde_json::from_str(&body).unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        let a = s.core.peers.accept(v["code"].as_str().unwrap(), v["name"].as_str().unwrap(), now).unwrap();
        rq.respond(tiny_http::Response::from_string(json!({"v": 1, "id": a.id, "secret": a.secret, "name": "droplet-1"}).to_string())).unwrap();
    });

    let start = server.call(&me, "os_peer_pair_start", json!({"url": format!("http://127.0.0.1:{port}")})).unwrap();
    let link = start["link"].as_str().unwrap().to_string();
    assert!(link.starts_with("battalion://peer?v=1&e="), "{start}");
    assert!(server.call(&me, "os_peer_list", Value::Null).unwrap()["pairingUntil"].is_u64());
    assert_eq!(server.call(&me, "os_peer_pair_start", json!({"url": "http://example.com"})).unwrap_err().code, "bad_args", "plain http off loopback");

    // No keystore on the PC yet: refused before the code is tried (it stays live).
    assert_eq!(pc.call(&me, "os_peer_add", json!({"link": link})).unwrap_err().code, "no_vault");
    pc.call(&me, "os_keystore_create", json!({"passphrase": "correct horse battery"})).unwrap();
    let added = pc.call(&me, "os_peer_add", json!({"link": link})).unwrap();
    route.join().unwrap();
    let id = added["id"].as_str().unwrap().to_string();
    assert_eq!((added["side"].as_str(), added["name"].as_str()), (Some("dialer"), Some("droplet-1")));
    assert_eq!(added["grants"], json!({"files": {"on": true, "write": true}}), "files only, changes on: this one is a desktop (SEC-LAND-1)");
    assert!(added.get("hash").is_none() && added.get("secret").is_none());

    // Both sides list the other; neither answer nor file on the PC carries a secret.
    let on_server = server.call(&me, "os_peer_list", Value::Null).unwrap();
    assert_eq!(on_server["peers"][0]["id"], id.as_str());
    assert_eq!(on_server["peers"][0]["side"], "listener");
    assert!(on_server["peers"][0].get("hash").is_none(), "the hash stays on disk");
    // `onWhenMissing` is a server's here; on the desktop nothing is on without a row (SEC-LAND-1).
    assert!(pc.call(&me, "os_peer_list", Value::Null).unwrap()["capabilities"].as_array().unwrap().iter().all(|c| c["onWhenMissing"] == false));
    // SWITCH-1 added `desktop` (on unless turned off); `files` is still off for a pairing with no row for it.
    // SITE-3 added `services` after `desktop` (off until turned on, like `files`): the list is files, desktop, services.
    // SERVER-SETUP-1 added `setup`, PEER-UPDATE-1 `update`: both on unless turned off, like `desktop`.
    assert_eq!(
        on_server["capabilities"],
        json!([{"id": "files", "available": true, "onWhenMissing": false}, {"id": "desktop", "available": true, "onWhenMissing": true}, {"id": "services", "available": true, "onWhenMissing": false}, {"id": "setup", "available": true, "onWhenMissing": true}, {"id": "update", "available": true, "onWhenMissing": true}])
    );
    assert!(on_server["pairingUntil"].is_null(), "the code was spent");
    let bearer = pc.core.peers.dialer_bearer(&pc.core.vault, &id).unwrap();
    let secret = bearer.split_once('.').unwrap().1.to_string();
    for f in [pc_home.os_json(), pc_home.peers_dir().join("peers.json"), server_home.peers_dir().join("peers.json")] {
        assert!(!std::fs::read_to_string(&f).unwrap_or_default().contains(&secret), "{} holds the secret", f.display());
    }
    assert!(!pc.call(&me, "os_peer_list", Value::Null).unwrap().to_string().contains(&secret));
    assert!(server.core.peers.authenticate(&bearer, 1).is_some());

    // Rename and grants on this side only; an unknown capability is refused.
    let v = pc.call(&me, "os_peer_set", json!({"id": id, "name": "Server", "grants": {"files": {"on": true, "write": false}}})).unwrap();
    assert_eq!((v["name"].as_str(), v["grants"]["files"]["write"].as_bool()), (Some("Server"), Some(false)));
    assert_eq!(pc.call(&me, "os_peer_set", json!({"id": id, "grants": {"apps": {"on": true, "write": false}}})).unwrap_err().code, "bad_args");
    assert_eq!(server.call(&me, "os_peer_list", Value::Null).unwrap()["peers"][0]["grants"]["files"]["write"], true);

    // Unpair from the listener: its bearer is refused at once. Unpair from the dialer: its secret is gone.
    assert_eq!(server.call(&me, "os_peer_remove", json!({"id": id})).unwrap(), json!({"removed": true, "secretRemoved": true}));
    assert!(server.core.peers.authenticate(&bearer, 2).is_none());
    assert_eq!(pc.call(&me, "os_peer_remove", json!({"id": id})).unwrap(), json!({"removed": true, "secretRemoved": true}));
    assert_eq!(pc.core.peers.dialer_bearer(&pc.core.vault, &id).unwrap_err().code, "not_found");
    assert!(pc.call(&me, "os_peer_list", Value::Null).unwrap()["peers"].as_array().unwrap().is_empty());
    assert_eq!(pc.call(&me, "os_peer_remove", json!({"id": id})).unwrap()["removed"], false);
}
