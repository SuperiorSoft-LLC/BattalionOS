// SPDX-License-Identifier: MPL-2.0
//! UR-4: two users on one home never see each other's data, tokens, ports, vault, sync or Files root; and a login-off start
//! (no `etc/users.json`, or one owner) resolves exactly as before UR-4.

use battalion_host::caps::{authenticate, Caller, Capability};
use battalion_host::hostcall::SyncfsCap;
use battalion_host::keyvault::{KeyVault, VaultSettings};
use battalion_host::paths::USER_ROWS;
use battalion_host::principal::{sign_in_auto, Principal, Transport};
use battalion_host::state::{AppState, Current};
use battalion_host::userreg::{save_users, UserRecord, Users};
use battalion_host::{store, uiport, Paths, UserId, UserPaths};
use serde_json::json;

mod common;

const APP: &str = "my-app";

/// A home with the owner and `sam` (role user), login off, and `my-app` installed with the keystore permission.
fn two_user_home(d: &common::TestDir) -> Paths {
    let p = Paths::new(d.join("home"));
    p.ensure().unwrap();
    let mut u = Users::default();
    u.users.push(UserRecord { id: "sam".into(), name: "Sam".into(), role: "user".into(), created: 1, auth: vec![] });
    save_users(&p, &u).unwrap();
    install(&p);
    // The owner's Files root is a test folder, never the real home folder.
    std::fs::write(p.os_json(), json!({ "fs": { "root": d.join("owner-files").display().to_string() } }).to_string()).unwrap();
    p
}

fn install(p: &Paths) {
    let vdir = p.version_dir(APP, "1.0.0").unwrap();
    std::fs::create_dir_all(&vdir).unwrap();
    let m = json!({ "manifest": 1, "id": APP, "name": APP, "version": "1.0.0", "publisher": "Test", "contract": { "min": 1, "max": 1 }, "ui": { "entry": "index.html" }, "permissions": ["keystore"] });
    std::fs::write(vdir.join("app.json"), m.to_string()).unwrap();
    let cur = Current { version: "1.0.0".into(), previous: None, state: AppState::Stopped, public_key: String::new(), owner: None };
    store::write_json(&p.current_json(APP).unwrap(), &cur).unwrap();
}

fn sam() -> UserId {
    UserId::new("sam").unwrap()
}

fn token(p: &Paths, uid: &UserId, t: &str) {
    let run = p.as_user(uid).run_dir(APP);
    std::fs::create_dir_all(&run).unwrap();
    std::fs::write(run.join("token"), t).unwrap();
}

#[test]
fn every_user_row_is_separate_and_system_rows_are_shared() {
    let d = common::TestDir::new("bos-ur4-rows");
    let p = two_user_home(&d);
    let (o, s) = (UserPaths::owner(p.clone()), UserPaths::new(p.clone(), sam()));
    let pairs = [
        (o.data_dir(APP).unwrap(), s.data_dir(APP).unwrap()),
        (o.webview_dir(APP).unwrap(), s.webview_dir(APP).unwrap()),
        (o.run_dir(APP), s.run_dir(APP)),
        (o.ui_port_file(APP).unwrap(), s.ui_port_file(APP).unwrap()),
        (o.windows_file(APP), s.windows_file(APP)),
        (o.vault(), s.vault()),
        (o.sync(), s.sync()),
        (o.ssh(APP), s.ssh(APP)),
        (o.inbox(), s.inbox()),
        (o.webview_os(), s.webview_os()),
        (o.tool_data_dir("t"), s.tool_data_dir("t")),
    ];
    let sam_home = p.root().join("users").join("sam");
    let owner_home = p.root().join("users").join("owner");
    for (a, b) in &pairs {
        assert_ne!(a, b);
        assert!(a.starts_with(&owner_home), "{} is the owner's", a.display());
        assert!(b.starts_with(&sam_home), "{} is sam's", b.display());
        assert!(!a.starts_with(b) && !b.starts_with(a));
    }
    assert_eq!(s.files_dir(), sam_home.join("Files"));
    // Machine rows do not move with the user.
    let ps = p.as_user(&sam());
    assert_eq!(ps.current_json(APP).unwrap(), p.current_json(APP).unwrap());
    assert_eq!(ps.os_json(), p.os_json());
    assert_eq!(ps.pc_repo_dir(), p.pc_repo_dir());
    assert_eq!(ps.local_repos_dir(), p.local_repos_dir());
    assert_eq!(ps.keys_dir(), p.keys_dir());
    assert_eq!(ps.module_grants_file(), p.module_grants_file());
    assert_ne!(ps.run_state_json(APP).unwrap(), p.run_state_json(APP).unwrap(), "each user keeps their own run state");
}

#[test]
fn a_token_speaks_only_for_the_user_whose_folder_holds_it() {
    let d = common::TestDir::new("bos-ur4-tokens");
    let p = two_user_home(&d);
    token(&p, &UserId::owner(), "owner-tok");
    token(&p, &sam(), "sam-tok");
    let who = |t: &str| authenticate(&p, Some(APP), Some(&format!("Bearer {t}")));
    assert_eq!(who("owner-tok").unwrap().user, UserId::owner());
    assert_eq!(who("sam-tok").unwrap().user, sam());
    assert_eq!(who("someone-else").unwrap_err().code, "auth");
    // A folder of a user who is not in the registry is never read.
    let ghost = UserId::new("ghost").unwrap();
    token(&p, &ghost, "ghost-tok");
    assert_eq!(who("ghost-tok").unwrap_err().code, "auth");
    // Only sam running: the owner's token is gone, so the owner's old token no longer works.
    std::fs::remove_file(p.run_dir(APP).join("token")).unwrap();
    assert_eq!(who("owner-tok").unwrap_err().code, "auth");
    assert_eq!(who("sam-tok").unwrap().user, sam());
}

#[test]
fn two_users_never_share_a_page_port() {
    let d = common::TestDir::new("bos-ur4-ports");
    let p = two_user_home(&d);
    let a = uiport::port_for(&p, APP).unwrap();
    let b = uiport::port_for(&p.as_user(&sam()), APP).unwrap();
    assert_ne!(a, b);
    assert_eq!(uiport::port_for(&p, APP).unwrap(), a, "each keeps their own");
    assert_eq!(uiport::port_for(&p.as_user(&sam()), APP).unwrap(), b);
    // Even when sam's port was forgotten, a new pick never takes the owner's.
    for _ in 0..20 {
        uiport::forget(&p.as_user(&sam()), APP);
        assert_ne!(uiport::port_for(&p.as_user(&sam()), APP).unwrap(), a);
    }
}

#[test]
fn the_keystore_call_reaches_the_callers_own_vault() {
    let d = common::TestDir::new("bos-ur4-vault");
    let p = two_user_home(&d);
    let cheap = VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..VaultSettings::default() };
    let owner_vault = KeyVault::open_with(&p, &cheap);
    owner_vault.create("owner passphrase ok").unwrap();
    let cap = battalion_host::caps::KeystoreCap::new(owner_vault.clone(), None);
    let caller = |user: UserId| Caller { id: APP.into(), permissions: vec!["keystore".into()], user };
    let b64 = |b: &[u8]| {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(b)
    };
    cap.call(&caller(UserId::owner()), "keystore.value_put", &json!({"name": "secret", "value": b64(b"owner's")})).unwrap();
    // Sam has no vault yet: the owner's being open gives sam nothing.
    let st = cap.call(&caller(sam()), "keystore.status", &json!({})).unwrap();
    assert_eq!(st, json!({"exists": false, "unlocked": false}));
    assert!(cap.call(&caller(sam()), "keystore.value_get", &json!({"name": "secret"})).is_err(), "sam reads nothing of the owner's");
    // Sam's own vault, own passphrase, own records.
    let sam_vault = owner_vault.for_user(&sam());
    assert!(sam_vault.keystore().dir().starts_with(p.root().join("users").join("sam")));
    sam_vault.create("sam passphrase is ok").unwrap();
    assert_eq!(cap.call(&caller(sam()), "keystore.value_get", &json!({"name": "secret"})).unwrap_err().code, "not-found");
    cap.call(&caller(sam()), "keystore.value_put", &json!({"name": "secret", "value": b64(b"sam's")})).unwrap();
    assert_eq!(cap.call(&caller(sam()), "keystore.value_get", &json!({"name": "secret"})).unwrap()["value"], b64(b"sam's"));
    assert_eq!(cap.call(&caller(UserId::owner()), "keystore.value_get", &json!({"name": "secret"})).unwrap()["value"], b64(b"owner's"));
    // Locking sam's vault leaves the owner's open.
    sam_vault.lock();
    assert_eq!(cap.call(&caller(sam()), "keystore.value_get", &json!({"name": "secret"})).unwrap_err().code, "locked");
    assert!(owner_vault.status().unlocked);
    owner_vault.lock_all();
}

#[test]
fn sync_and_files_roots_are_the_callers() {
    let d = common::TestDir::new("bos-ur4-sync");
    let p = two_user_home(&d);
    let cap = SyncfsCap::new(p.clone());
    let caller = |user: UserId| Caller { id: "module:sync".into(), permissions: vec![battalion_host::hostcall::PERM_SYNCFS.into()], user };
    for (who, root) in [("owner", "sync"), ("sam", "sync"), ("owner", "collections"), ("sam", "collections")] {
        let uid = UserId::new(who).unwrap();
        cap.call(&caller(uid), "syncfs.write", &json!({"root": root, "path": "a.txt", "text": who})).unwrap();
    }
    assert_eq!(std::fs::read_to_string(p.sync_dir().join("a.txt")).unwrap(), "owner");
    assert_eq!(std::fs::read_to_string(p.as_user(&sam()).sync_dir().join("a.txt")).unwrap(), "sam");
    assert_eq!(std::fs::read_to_string(d.join("owner-files").join("Collections").join("a.txt")).unwrap(), "owner");
    let sam_files = p.root().join("users").join("sam").join("Files");
    assert_eq!(std::fs::read_to_string(sam_files.join("Collections").join("a.txt")).unwrap(), "sam");
    let fs = battalion_host::fs::open_for(&p.as_user(&sam())).unwrap();
    assert!(fs.root().ends_with(std::path::Path::new("users").join("sam").join("Files")), "{}", fs.root().display());
}

#[test]
fn a_login_off_start_is_identical_to_today() {
    for migrated in [false, true] {
        let d = common::TestDir::new("bos-ur4-same");
        let p = Paths::new(d.join("home"));
        p.ensure().unwrap();
        if migrated {
            save_users(&p, &Users::default()).unwrap();
        }
        let who = sign_in_auto(&p, Transport::Local).unwrap();
        assert_eq!(who, Principal::owner());
        let scoped = who.scoped(&p);
        assert_eq!(scoped, p, "the owner's scope is the unscoped home");
        let up = who.paths(&p);
        let base = if migrated { p.root().join("users").join("owner") } else { p.root().to_path_buf() };
        assert_eq!(p.user_root(), base);
        for row in USER_ROWS {
            assert_eq!(scoped.user_root().join(row), base.join(row), "row {row}");
        }
        assert_eq!(up.data_dir(APP).unwrap(), base.join("data").join(APP));
        assert_eq!(up.run_dir(APP), base.join("run").join(APP));
        assert_eq!(up.vault(), base.join("vault"));
        assert_eq!(up.sync(), base.join("sync"));
        assert_eq!(scoped.run_state_json(APP).unwrap(), p.current_json(APP).unwrap(), "the owner's run state stays in current.json");
        // A token in the owner's run folder authenticates as the owner, as before.
        install(&p);
        token(&p, &UserId::owner(), "tok");
        assert_eq!(std::fs::read_to_string(base.join("run").join(APP).join("token")).unwrap(), "tok");
        assert_eq!(authenticate(&p, Some(APP), Some("Bearer tok")).unwrap().user, UserId::owner());
    }
}
