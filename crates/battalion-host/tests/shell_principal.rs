// SPDX-License-Identifier: MPL-2.0
//! WEB-FIX-2: every shell body resolves the person from `ShellCtx.principal` (the caller of THAT call), never from the host's
//! session. Two web people (alice, bob) on one `ShellApi` whose host session is the owner: the keystore, the sync status and an
//! fs watch each act on the caller's own data. Plus the grep guard over `src/shell`.

mod common;

use battalion_host::shell::{access, CoreParts, NoHooks, ShellApi, ShellCore, ShellCtx};
use battalion_host::{Paths, Principal, Transport, UserId};
use serde_json::{json, Value};
use std::sync::Arc;

const APP: &str = "my-app";

/// The owner's Files root is pinned next to the home, in the test's temp dir (WEB-FIX-13).
fn shell(paths: &Paths) -> Arc<ShellApi> {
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
    ShellApi::new(core, battalion_host::caps::Events::new(64), Box::new(NoHooks))
}

fn person(uid: &str) -> ShellCtx {
    let p = Principal { uid: UserId::new(uid).unwrap(), ..Principal::owner() };
    ShellCtx { principal: p, label: access::MAIN.into(), transport: Transport::Local }
}

fn home(d: &common::TestDir) -> Paths {
    let p = Paths::new(d.join("home"));
    p.ensure().unwrap();
    battalion_host::userreg::save_users(&p, &battalion_host::userreg::Users::default()).unwrap();
    let vdir = p.version_dir(APP, "1.0.0").unwrap();
    std::fs::create_dir_all(&vdir).unwrap();
    let m = json!({ "manifest": 1, "id": APP, "name": APP, "version": "1.0.0", "publisher": "Test", "contract": { "min": 1, "max": 1 }, "ui": { "entry": "index.html" }, "permissions": ["files.read", "files.write"] });
    std::fs::write(vdir.join("app.json"), m.to_string()).unwrap();
    let cur = battalion_host::state::Current { version: "1.0.0".into(), previous: None, state: battalion_host::state::AppState::Stopped, public_key: String::new(), owner: None };
    battalion_host::store::write_json(&p.current_json(APP).unwrap(), &cur).unwrap();
    p
}

#[test]
fn keystore_status_and_create_act_on_the_callers_vault() {
    let d = common::TestDir::new("bos-webfix2-vault");
    let api = shell(&home(&d));
    let (alice, bob) = (person("alice"), person("bob"));
    assert_eq!(api.call(&alice, "os_keystore_create", json!({"passphrase": "alice passphrase ok"})).unwrap()["exists"], true);
    assert_eq!(api.call(&alice, "os_keystore_status", Value::Null).unwrap()["exists"], true);
    assert_eq!(api.call(&bob, "os_keystore_status", Value::Null).unwrap()["exists"], false, "bob has no vault");
    assert_eq!(api.call(&person("owner"), "os_keystore_status", Value::Null).unwrap()["exists"], false);
    // The event after alice's create carries HER state (the host session is the owner, whose vault does not exist).
    let (_, ev) = api.events().since(0, std::time::Duration::from_millis(0));
    let ks: Vec<_> = ev.iter().filter(|e| e.kind == "os://keystore").collect();
    assert!(!ks.is_empty() && ks.iter().all(|e| e.data["exists"] == true), "{ks:?}");
    api.call(&bob, "os_keystore_create", json!({"passphrase": "bob passphrase ok!"})).unwrap();
    api.call(&alice, "os_keystore_lock", Value::Null).unwrap();
}

#[test]
fn sync_status_is_the_callers_instance() {
    let d = common::TestDir::new("bos-webfix2-sync");
    let api = shell(&home(&d));
    // Same call, two callers: each answers from its own principal's slot, and neither fails because the host session differs.
    for who in ["alice", "bob"] {
        api.call(&person(who), "os_sync_status", Value::Null).unwrap();
    }
    let bus_a = api.core.sync_bus_for(&UserId::new("alice").unwrap());
    let bus_b = api.core.sync_bus_for(&UserId::new("bob").unwrap());
    let (a, b) = (bus_a.call("sync.status", json!({"registry": []})), bus_b.call("sync.status", json!({"registry": []})));
    assert_eq!(a.is_ok(), b.is_ok());
}

#[test]
fn an_fs_watch_reads_the_callers_own_files_root() {
    let d = common::TestDir::new("bos-webfix2-fs");
    let paths = home(&d);
    let api = shell(&paths);
    let (alice, bob) = (person("alice"), person("bob"));
    let watch = |c: &ShellCtx| api.call(c, "os_frame_fs", json!({"id": APP, "cmd": "os_fs_watch", "args": {"path": ""}})).unwrap();
    watch(&alice);
    watch(&bob);
    // A file in alice's Files root only: only a watch of hers may report it.
    let root = |u: &str| battalion_host::fs::open_for(&person(u).principal.scoped(&paths)).unwrap().root().to_path_buf();
    let (ra, rb) = (root("alice"), root("bob"));
    assert_ne!(ra, rb, "two people, two Files roots");
    std::fs::create_dir_all(&ra).unwrap();
    std::fs::write(ra.join("alice-only.txt"), "a").unwrap();
    let mut seen = Vec::new();
    let t = std::time::Instant::now();
    let mut after = 0;
    while t.elapsed() < std::time::Duration::from_secs(5) {
        let (n, ev) = api.events().since(after, std::time::Duration::from_millis(300));
        after = n;
        seen.extend(ev.into_iter().filter(|e| e.kind == "os://frame-fs-changed"));
        if !seen.is_empty() {
            break;
        }
    }
    assert!(!seen.is_empty(), "alice's watch reports her file");
    assert!(!rb.join("alice-only.txt").exists());
    // Let two more rounds pass: bob's watch (his own, empty root) must stay silent, so exactly alice's one change arrived.
    let (_, more) = api.events().since(after, std::time::Duration::from_millis(2500));
    seen.extend(more.into_iter().filter(|e| e.kind == "os://frame-fs-changed"));
    assert_eq!(seen.len(), 2, "alice's dir change and her new file, nothing from bob's root: {seen:?}");
    assert_eq!(seen.iter().filter(|e| e.data["path"] == "alice-only.txt").count(), 1);
}

/// The guard: a body under `battalion_host::shell` never reads the host session's principal. `mod.rs` defines the accessors,
/// `boot.rs` wires the host's signed-in closure; neither is a body.
#[test]
fn no_shell_body_reads_the_host_session_principal() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/shell");
    let banned = [".core.principal()", "core.my_vault()", ".my_vault()", ".core.sync_bus()", "core.user_paths()", "self.principal()", "session.lock()"];
    let mut hits = Vec::new();
    let mut seen = 0;
    for e in std::fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        if p.extension().is_none_or(|x| x != "rs") || name == "mod.rs" || name == "boot.rs" {
            continue;
        }
        seen += 1;
        let text = std::fs::read_to_string(&p).unwrap();
        let body = text.split("#[cfg(test)]").next().unwrap_or("");
        for (n, l) in body.lines().enumerate() {
            let code = l.split("//").next().unwrap_or("");
            if banned.iter().any(|b| code.contains(b)) {
                hits.push(format!("{name}:{}: {}", n + 1, l.trim()));
            }
        }
    }
    assert!(seen >= 5, "the scan found {seen} files: src/shell moved?");
    assert!(hits.is_empty(), "read ctx.principal, not the host session: {hits:#?}");
}

/// WEB-7: the System view's commands. Reading needs `os.telemetry.read`; switching and clearing need `os.settings`. The owner holds
/// both; a plain user holds neither and is refused with the right named.
#[test]
fn telemetry_commands_need_their_rights() {
    let d = common::TestDir::new("bos-web7-rights");
    let api = shell(&home(&d));
    let with = |rights: &[&str]| ShellCtx {
        principal: Principal { uid: UserId::new("pat").unwrap(), role: "custom".into(), rights: rights.iter().map(|r| r.to_string()).collect(), method: "test".into() },
        label: access::MAIN.into(),
        transport: Transport::Remote,
    };
    let (none, reader, admin) = (with(&[]), with(&["os.telemetry.read"]), with(&["os.telemetry.read", "os.settings"]));
    for cmd in ["os_telemetry_get", "os_telemetry_range", "os_telemetry_set", "os_telemetry_clear"] {
        let e = api.call(&none, cmd, json!({"enabled": true})).unwrap_err();
        assert!(e.message.contains("os.telemetry.read") || e.message.contains("os.settings"), "{cmd}: {e:?}");
    }
    assert_eq!(api.call(&reader, "os_telemetry_get", Value::Null).unwrap()["canChange"], false);
    assert!(api.call(&reader, "os_telemetry_range", json!({"from": 0, "to": 60})).unwrap()["lines"].as_array().unwrap().is_empty());
    assert!(api.call(&reader, "os_telemetry_set", json!({"enabled": true})).is_err(), "a reader may not switch it");
    assert!(api.call(&reader, "os_telemetry_clear", Value::Null).is_err());
    // An admin switches it; a bad key or type is refused; os.json keeps every other key.
    api.call(&admin, "os_telemetry_set", json!({"enabled": true, "retainDays": 3})).unwrap();
    assert_eq!(api.call(&admin, "os_telemetry_get", Value::Null).unwrap()["settings"]["retainDays"], 3);
    assert_eq!(api.call(&admin, "os_telemetry_set", json!({"sampleMs": 1})).unwrap_err().code, "bad_args", "only the editable keys");
    api.call(&admin, "os_telemetry_set", json!({"enabled": null, "maxMb": 9})).unwrap();
    assert_eq!(api.call(&admin, "os_telemetry_get", Value::Null).unwrap()["settings"]["maxMb"], 9, "an absent (null) key is left as it was");
    assert_eq!(api.call(&admin, "os_telemetry_set", json!({"retainDays": "x"})).unwrap_err().code, "bad_args");
    api.call(&admin, "os_telemetry_clear", Value::Null).unwrap();
}

/// Ticket 2435b368: what this computer shares with its paired phones is the whole computer's choice (`os.trust`, the owner's, like
/// pairing itself). A plain user and an admin are refused, and the switch stays as it was.
#[test]
fn sharing_with_paired_phones_is_the_owners_to_switch() {
    let d = common::TestDir::new("bos-sync-share-right");
    let api = shell(&home(&d));
    let roles = battalion_host::userreg::Roles::default();
    let as_role = |role: &str| ShellCtx {
        principal: Principal { uid: UserId::new("pat").unwrap(), role: role.into(), rights: battalion_host::userreg::RIGHTS.iter().filter(|r| roles.has_right(role, r)).map(|r| r.to_string()).collect(), method: "test".into() },
        label: access::MAIN.into(),
        transport: Transport::Local,
    };
    let share = || api.call(&as_role("owner"), "os_sync_status", json!({})).unwrap()["pc"]["share"].clone();
    let was = share().as_bool().unwrap();
    for role in ["guest", "user", "admin"] {
        for (cmd, args) in [("os_sync_set_share", json!({"on": !was})), ("os_sync_set", json!({"side": "pc", "device": "x", "slug": "notes", "on": true}))] {
            let e = api.call(&as_role(role), cmd, args).unwrap_err();
            assert!(e.message.contains("os.trust"), "{cmd} as {role}: {e:?}");
        }
        assert_eq!(share(), json!(was), "{role}");
    }
    api.call(&as_role("owner"), "os_sync_set_share", json!({"on": !was})).unwrap();
    assert_eq!(share(), json!(!was));
    // A person's own side (their link to a PC) asks for no right: whatever it answers, it is not that refusal.
    if let Err(e) = api.call(&as_role("user"), "os_sync_set", json!({"side": "phone", "device": "x", "slug": "notes", "on": false})) {
        assert!(!e.message.contains("needs the right"), "{e:?}");
    }
}
