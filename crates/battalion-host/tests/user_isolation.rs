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
    // The owner's Files root is a test folder, never the real home folder (WEB-FIX-13: the shared helper).
    common::test_home::pin_files_root(&p.os_json(), &d.join("owner-files"));
    let mut u = Users::default();
    u.users.push(UserRecord { id: "sam".into(), name: "Sam".into(), role: "user".into(), created: 1, login: None, auth: vec![] });
    save_users(&p, &u).unwrap();
    install(&p);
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
        common::test_home::pin_files_root(&p.os_json(), &d.join("owner-files"));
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

/// UR-FIX-2: the shell's keystore sheet resolves the vault of the signed-in principal (`Host::my_vault` =
/// `vault.for_user(principal.uid)`). As alice: create and unlock land in `users/alice/vault` and the owner's vault is never made.
#[test]
fn the_shell_keystore_of_a_signed_in_user_is_theirs_alone() {
    let d = common::TestDir::new("bos-urfix2-vault");
    let p = two_user_home(&d);
    let alice = UserId::new("alice").unwrap();
    let cheap = VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..VaultSettings::default() };
    let host_vault = KeyVault::open_with(&p, &cheap); // the desktop's `host.vault`: the owner's
    let signed_in = Principal { uid: alice.clone(), ..Principal::owner() };
    let mine = host_vault.for_user(&signed_in.uid);
    assert_eq!(mine.user(), alice);
    mine.create("alice passphrase ok").unwrap();
    let alice_vault = p.root().join("users").join("alice").join("vault");
    assert!(mine.keystore().dir().starts_with(&alice_vault), "{}", mine.keystore().dir().display());
    assert!(alice_vault.is_dir());
    assert!(!host_vault.status().exists, "the owner's vault is not made by alice's create");
    assert!(!p.vault_dir().exists(), "nothing written under the owner's vault folder");
    assert!(!p.root().join("users").join("owner").join("vault").exists());
    // Unlock is alice's too: lock, unlock with her passphrase; the owner's still does not exist.
    mine.lock();
    assert!(!host_vault.for_user(&alice).status().unlocked);
    assert_eq!(host_vault.for_user(&alice).unlock("owner passphrase ok").unwrap_err().code(), "wrong-passphrase");
    host_vault.for_user(&alice).unlock("alice passphrase ok").unwrap();
    assert!(mine.status().unlocked, "the same kept vault: the unlock lasts");
    assert!(!host_vault.status().exists);
    host_vault.lock_all();
    assert!(!mine.status().unlocked, "lock_all reaches alice's vault");
}

/// UR-FIX-2: login off (the owner signed in), the shell's vault is the legacy/owner one, unchanged.
#[test]
fn the_shell_keystore_with_login_off_is_the_owners_as_before() {
    let d = common::TestDir::new("bos-urfix2-owner");
    let p = Paths::new(d.join("home"));
    p.ensure().unwrap();
    // The owner's Files root is a test folder, never the real home folder (WEB-FIX-13: the shared helper).
    common::test_home::pin_files_root(&p.os_json(), &d.join("owner-files"));
    let cheap = VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..VaultSettings::default() };
    let host_vault = KeyVault::open_with(&p, &cheap);
    let who = sign_in_auto(&p, Transport::Local).unwrap();
    let mine = host_vault.for_user(&who.uid);
    mine.create("owner passphrase ok").unwrap();
    assert_eq!(mine.keystore().dir(), p.vault_dir());
    assert_eq!(p.vault_dir(), p.root().join("vault"), "legacy home: the vault stays at <home>/vault");
    assert!(host_vault.status().unlocked, "the same vault as host.vault");
    assert!(!p.root().join("users").exists());
}

/// UR-FIX-2: the lock settings are the machine's; a Settings change reaches a user vault opened before it, and one opened after.
#[test]
fn the_lock_settings_reach_every_users_vault() {
    let d = common::TestDir::new("bos-urfix2-settings");
    let p = two_user_home(&d);
    let host_vault = KeyVault::open_with(&p, &VaultSettings::default());
    let before = host_vault.for_user(&sam());
    host_vault.save_settings(&p, Some(120_000), Some(false)).unwrap();
    assert_eq!(before.status().lock_after_ms, 120_000);
    assert!(!before.locks_on_os_lock());
    let after = host_vault.for_user(&UserId::new("alice").unwrap());
    assert_eq!(after.status().lock_after_ms, 120_000);
    assert!(!after.locks_on_os_lock());
}

/// UR-FIX-2: the shell's other per-user state of the signed-in principal (`Host::user_paths` = `principal.scoped(paths)`): the
/// Files root (os_frame_fs, open-with, os_fs_info, the watch poller), an app's store (os_frame_store), an app window's webview
/// profile and the window geometry file are alice's, never the owner's.
#[test]
fn the_shells_per_user_rows_follow_the_signed_in_user() {
    let d = common::TestDir::new("bos-urfix2-rows");
    let p = two_user_home(&d);
    let alice = UserId::new("alice").unwrap();
    let who = Principal { uid: alice.clone(), ..Principal::owner() };
    let up = who.scoped(&p);
    let home = p.root().join("users").join("alice");
    let fs = battalion_host::fs::open_for(&up).unwrap();
    assert!(fs.root().ends_with(std::path::Path::new("users").join("alice").join("Files")), "{}", fs.root().display());
    assert!(!fs.root().ends_with("owner-files"));
    let store = battalion_host::appstore::AppStore::open(&up, APP).unwrap();
    store.call("os_store_set", &json!({"key": "k", "value": "alice"})).unwrap();
    assert!(home.join("data").join(APP).is_dir());
    assert!(!p.data_dir(APP).unwrap().exists(), "the owner's app data is untouched");
    assert!(up.webview_dir(APP).unwrap().starts_with(&home));
    assert!(up.windows_file(APP).starts_with(&home));
    assert_ne!(up.windows_file(APP), p.windows_file(APP));
    // The system rows stay shared: the installed app is the same one.
    assert_eq!(up.current_json(APP).unwrap(), p.current_json(APP).unwrap());
    // The owner (login off) resolves exactly as host.paths.
    assert_eq!(Principal::owner().scoped(&p), p);
}

/// UR-FIX-2: the keystore capability's unlock sheet is shown to the app of whoever is signed in (`with_signed_in`), not only
/// the owner's; a background user's app is not shown it.
#[test]
fn the_unlock_sheet_follows_the_signed_in_user() {
    use std::sync::{Arc, Mutex};
    let d = common::TestDir::new("bos-urfix2-prompt");
    let p = two_user_home(&d);
    let cheap = VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..VaultSettings::default() };
    let host_vault = KeyVault::open_with(&p, &cheap);
    host_vault.for_user(&sam()).create("sam passphrase is ok").unwrap();
    host_vault.for_user(&sam()).lock();
    let asked: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let a2 = asked.clone();
    let now: Arc<Mutex<UserId>> = Arc::new(Mutex::new(sam()));
    let n2 = now.clone();
    let cap = battalion_host::caps::KeystoreCap::new(host_vault.clone(), Some(Arc::new(move |_uid: &str, id: &str, _r: Option<String>| a2.lock().unwrap().push(id.to_string()))))
        .with_signed_in(Arc::new(move || n2.lock().unwrap().clone()));
    let caller = |user: UserId| Caller { id: APP.into(), permissions: vec!["keystore".into()], user };
    let r = cap.call(&caller(sam()), "keystore.unlock_prompt", &json!({})).unwrap();
    assert_eq!(r["asked"], true, "sam is signed in: sam's app gets the sheet");
    let r = cap.call(&caller(UserId::owner()), "keystore.unlock_prompt", &json!({})).unwrap();
    assert_eq!(r["asked"], false, "the owner runs in the background: no sheet for their app");
    *now.lock().unwrap() = UserId::owner();
    let r = cap.call(&caller(sam()), "keystore.unlock_prompt", &json!({})).unwrap();
    assert_eq!(r["asked"], false, "after the switch, sam's app is the background one");
    assert_eq!(asked.lock().unwrap().len(), 1);
}

/// UR-FIX-3: the shell's sync bus calls as the signed-in user (`Host::sync_bus` = `os_caller_for(principal.uid)` on the home's
/// `sync.` slot). As alice, a sync command writes alice's sync state and reads alice's roots; the owner's are never touched.
#[test]
fn a_signed_in_users_sync_commands_are_theirs_alone() {
    let d = common::TestDir::new("bos-urfix3-sync");
    let p = two_user_home(&d);
    let alice = Principal { uid: UserId::new("alice").unwrap(), ..Principal::owner() };
    let me = battalion_host::collsync::module::os_caller_for(&alice.uid);
    let slot = battalion_host::modules::sync_slot(&p);
    slot.call(&me, "sync.not_now", &json!({"pc": "pc-1", "slug": "notes"})).unwrap();
    slot.call(&me, "sync.local_change", &json!({"slug": "notes"})).unwrap();
    let alice_sync = alice.scoped(&p).sync_dir();
    assert_eq!(alice_sync, p.root().join("users").join("alice").join("sync"));
    let client: serde_json::Value = serde_json::from_slice(&std::fs::read(alice_sync.join("client.json")).unwrap()).unwrap();
    assert!(client["dirty"]["notes"].is_u64(), "{client}");
    assert!(client.to_string().contains("pc-1"), "{client}");
    // Her roots: the collection's replica is opened on alice's Files and alice's sync folder.
    slot.call(&me, "sync.deleted", &json!({"slug": "notes"})).unwrap();
    assert!(!p.sync_dir().exists(), "the owner's sync folder is not made by alice's calls");
    assert!(!d.join("owner-files").join("Collections").exists(), "the owner's collections are not read or made");
    assert_eq!(slot.instance_users(), vec!["alice".to_string()]);
}

/// UR-FIX-3: login off (the owner signed in), the sync bus is the owner's exactly as before: the slot itself serves, the state
/// file is `<home>/sync/client.json`, no per-user instance starts and nothing is made under `users/`.
#[test]
fn the_sync_bus_with_login_off_is_the_owners_as_before() {
    let d = common::TestDir::new("bos-urfix3-owner");
    let p = Paths::new(d.join("home"));
    p.ensure().unwrap();
    // The owner's Files root is a test folder, never the real home folder (WEB-FIX-13: the shared helper).
    common::test_home::pin_files_root(&p.os_json(), &d.join("owner-files"));
    let who = sign_in_auto(&p, Transport::Local).unwrap();
    let me = battalion_host::collsync::module::os_caller_for(&who.uid);
    assert_eq!(me.user, battalion_host::collsync::module::os_caller().user);
    let slot = battalion_host::modules::sync_slot(&p);
    slot.call(&me, "sync.local_change", &json!({"slug": "notes"})).unwrap();
    assert!(p.root().join("sync").join("client.json").is_file(), "the legacy owner state file");
    assert!(slot.instance_users().is_empty());
    assert!(!p.root().join("users").exists());
    // The engine's own entry (`collsync::module::call` on the owner's paths) reaches the same state.
    battalion_host::collsync::module::call(&p, "sync.not_now", json!({"pc": "pc-1", "slug": "notes"})).unwrap();
    let client = std::fs::read_to_string(p.root().join("sync").join("client.json")).unwrap();
    assert!(client.contains("pc-1") && client.contains("notes"), "{client}");
}

/// UR-FIX-3: a sign-in switch switches the instance: the bus is built per call from the principal, so alice's calls and then
/// sam's land in each one's own sync state, and the owner's is still untouched.
#[test]
fn switching_the_signed_in_user_switches_the_sync_instance() {
    let d = common::TestDir::new("bos-urfix3-switch");
    let p = two_user_home(&d);
    let slot = battalion_host::modules::sync_slot(&p);
    for who in ["alice", "sam"] {
        let principal = Principal { uid: UserId::new(who).unwrap(), ..Principal::owner() };
        let me = battalion_host::collsync::module::os_caller_for(&principal.uid);
        slot.call(&me, "sync.not_now", &json!({"pc": format!("pc-of-{who}"), "slug": "notes"})).unwrap();
    }
    let read = |who: &str| std::fs::read_to_string(p.as_user(&UserId::new(who).unwrap()).sync_dir().join("client.json")).unwrap();
    assert!(read("alice").contains("pc-of-alice") && !read("alice").contains("pc-of-sam"));
    assert!(read("sam").contains("pc-of-sam") && !read("sam").contains("pc-of-alice"));
    assert_eq!(slot.instance_users(), vec!["alice".to_string(), "sam".to_string()]);
    assert!(!p.sync_dir().join("client.json").exists(), "the owner's sync state is untouched");
    // A non-owner's scoped engine entry (the app-open migration path) is the same instance as the bus.
    battalion_host::collsync::module::call(&p.as_user(&sam()), "sync.local_change", json!({"slug": "notes"})).unwrap();
    assert!(read("sam").contains("dirty"));
    assert!(!p.sync_dir().join("client.json").exists());
}

/// UR-FIX-4: a user switch locks the previous user's vault, and only theirs.
#[test]
fn switching_user_locks_the_previous_users_vault_only() {
    let d = common::TestDir::new("bos-urfix4");
    let p = Paths::new(d.join("home"));
    p.ensure().unwrap();
    // The owner's Files root is a test folder, never the real home folder (WEB-FIX-13: the shared helper).
    common::test_home::pin_files_root(&p.os_json(), &d.join("owner-files"));
    let cheap = VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..VaultSettings::default() };
    let host_vault = KeyVault::open_with(&p, &cheap);
    let alice = UserId::new("alice").unwrap();
    host_vault.create("owner passphrase ok").unwrap();
    let mine = host_vault.for_user(&alice);
    mine.create("alice passphrase ok").unwrap();
    assert!(mine.status().unlocked && host_vault.status().unlocked);
    // alice signs out (the owner signs in): hers locks, the owner's is unchanged.
    host_vault.lock_user(&alice);
    assert!(!mine.status().unlocked, "alice's vault is locked");
    assert!(host_vault.status().unlocked, "the owner's vault is not changed by alice's sign-out");
    assert_eq!(host_vault.for_user(&alice).unlock("wrong passphrase!!").unwrap_err().code(), "wrong-passphrase");
    host_vault.for_user(&alice).unlock("alice passphrase ok").unwrap();
    assert!(mine.status().unlocked, "signing back in needs the unlock again");
    // A vault never opened is not opened to be locked; login off (owner only) locks nothing else.
    host_vault.lock_user(&UserId::new("bob").unwrap());
    assert!(host_vault.status().unlocked && mine.status().unlocked);
}
