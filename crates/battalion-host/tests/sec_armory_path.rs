// SPDX-License-Identifier: MPL-2.0
//! SEC-ARMORY-PATH (found by UNIFY-4): over the network `os_armory_install_from_folder` takes a path in the caller's own Files
//! only, by the same rule as `os_install_from_folder`, checked before the Armory reads anything; on this device a path is the
//! device's own, as before. And `os_guest_set` is refused on a phone (Q2: no guest sign-in on one person's device).
//! LOCALREPO-PHONE-1: a phone links a local repo from its own Files (`inFiles`), checked by the same Files rules.

mod common;

use battalion_host::armory::devicekey::DeviceKey;
use battalion_host::armory::pack::{pack, PackOptions};
use battalion_host::armory::FolderOptions;
use battalion_host::auth::{self, Providers};
use battalion_host::shell::{access, CoreParts, HostKind, ShellApi, ShellCore, ShellCtx, ShellHooks};
use battalion_host::supervisor::platform_key;
use battalion_host::{Paths, Principal, Transport, UserId};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The Armory page app: holds `armory.manage`, signed by the OS key.
const ARMORY: &str = "sec-armory-probe";
const INSTALL: &str = "os_armory_install_from_folder";
const LINK: &str = "os_armory_local_repo_link";

struct Kind(HostKind);

impl ShellHooks for Kind {
    fn host_kind(&self) -> HostKind {
        self.0
    }
}

/// An unpacked page app `id` (a folder the Armory can read: unsigned, so it answers with a confirm, installing nothing).
fn app_folder(dir: &Path, id: &str, perms: &[&str]) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let m = json!({"manifest": 1, "id": id, "name": id, "version": "1.0.0", "publisher": "Test", "contract": {"min": 1, "max": 1}, "ui": {"entry": "index.html"}, "permissions": perms});
    std::fs::write(dir.join("app.json"), m.to_string()).unwrap();
    std::fs::write(dir.join("index.html"), "<p>probe</p>").unwrap();
    dir.to_path_buf()
}

fn file_url(p: &Path) -> String {
    let s = p.display().to_string().replace('\\', "/");
    if s.starts_with('/') { format!("file://{s}") } else { format!("file:///{s}") }
}

/// A shell over `paths` whose Armory trusts `os` and has the Armory page app installed signed by it. The owner's Files root
/// is pinned in the test's temp dir (test_home), never the person's real Files.
fn shell(t: &common::TestDir, paths: &Paths, os: &DeviceKey, hooks: Box<dyn ShellHooks>) -> Arc<ShellApi> {
    common::test_home::pin_files_root(&paths.os_json(), &paths.root().parent().unwrap().join("owner-files"));
    let sup = battalion_host::Supervisor::new(paths.clone());
    let sups = battalion_host::supervisor::Supervisors::new(sup.clone());
    let (who, login, _) = auth::start(paths);
    let armory = Arc::new(battalion_host::armory::Armory::new(paths.clone(), sup.clone(), "0.2.0"));
    use base64::Engine;
    armory.trust_os_key(&base64::engine::general_purpose::STANDARD.encode(format!("untrusted comment: minisign public key\n{}\n", os.public_line())));
    if !armory.holds_privileged(ARMORY, "armory.manage") {
        let out = t.path().join("feed");
        let mut o = PackOptions::new(app_folder(&t.path().join("src-armory"), ARMORY, &["armory.manage"]), &out);
        o.platforms = vec![platform_key()];
        o.base_url = Some(file_url(&out));
        let p = pack(&o, os).unwrap();
        armory.install_from_path(&p.packages[0], &FolderOptions { allow_unsigned: true, replace_catalog: true }).unwrap();
    }
    assert!(armory.holds_privileged(ARMORY, "armory.manage"));
    let core = ShellCore::new(CoreParts {
        paths: paths.clone(),
        sup,
        sups,
        session: battalion_host::Session::new(who),
        login,
        auth: Providers::shipped(),
        armory,
        pc_repo: Arc::new(battalion_host::armory::pcrepo::PcRepo::new(paths.clone())),
        vault: battalion_host::keyvault::KeyVault::open(paths),
        cap_dispatch: None,
        net_grants: Arc::new(battalion_host::net::Grants::open(paths)),
        openwith: battalion_host::modules::openwith_slot(paths),
        catalog: battalion_host::modules::openwith_slot(paths),
    });
    ShellApi::new(core, battalion_host::caps::Events::new(64), hooks)
}

fn home(t: &common::TestDir) -> Paths {
    let paths = Paths::new(t.path().join("os"));
    paths.ensure().unwrap();
    battalion_host::userreg::save_users(&paths, &battalion_host::userreg::Users::default()).unwrap();
    paths
}

fn armory_install(api: &ShellApi, ctx: &ShellCtx, path: &str) -> Result<Value, battalion_host::shell::ShellError> {
    api.call(ctx, "os_frame_armory", json!({"id": ARMORY, "cmd": INSTALL, "args": {"path": path}}))
}

#[test]
fn remote_armory_install_takes_only_a_path_in_the_callers_files_and_desktop_local_is_unchanged() {
    let t = common::TestDir::new("bos-sec-armory-path");
    let paths = home(&t);
    let os = DeviceKey::generate().unwrap();
    let api = shell(&t, &paths, &os, Box::new(battalion_host::shell::NoHooks));
    let sam = Principal { uid: UserId::new("sam").unwrap(), role: "admin".into(), rights: vec!["os.apps.install".into(), "os.trust".into()], method: "password".into() };
    let remote = ShellCtx { principal: sam.clone(), label: access::MAIN.into(), transport: Transport::Remote };

    // A readable app folder on the server, outside sam's Files: read, it would answer with a confirm.
    let outside = app_folder(&t.path().join("server-only/pkg"), "outside-app", &[]);
    let files = battalion_host::paths::UserPaths::new(paths.system(), sam.uid.clone()).files_dir();
    app_folder(&files.join("pkg"), "inside-app", &[]);

    // Over the network: a server path, or one that climbs out of the Files root, is refused by the Files rules before the
    // Armory reads it (no confirm, no manifest error).
    let server_path = outside.to_string_lossy().into_owned();
    for bad in [server_path.as_str(), "../../server-only/pkg", "..", paths.root().to_string_lossy().as_ref()] {
        let e = armory_install(&api, &remote, bad).expect_err(bad);
        assert!(!e.message.contains("app.json") && !e.message.contains("manifest") && !e.message.contains("outside-app"), "{bad}: refused by the Files rules, not read: {e:?}");
    }
    // The same rule as os_install_from_folder (one shared check).
    assert!(api.call(&remote, "os_install_from_folder", json!({"path": server_path})).is_err());

    // A folder inside sam's Files is the Armory's to judge: unsigned, so a confirm, giving back sam's Files path, never the
    // server's own.
    let r = armory_install(&api, &remote, "pkg").unwrap();
    assert_eq!(r["confirm"], json!("unsigned"), "{r}");
    assert_eq!(r["path"], json!("pkg"), "{r}");
    assert!(!r.to_string().contains(&paths.root().parent().unwrap().to_string_lossy().replace('\\', "\\\\")), "no server path: {r}");

    // On this device (the desktop): the path is the device's own, as before.
    let desktop = shell(&t, &paths, &os, Box::new(Kind(HostKind::Desktop)));
    let local = ShellCtx { principal: Principal::owner(), label: access::MAIN.into(), transport: Transport::Local };
    let r = armory_install(&desktop, &local, &server_path).unwrap();
    assert_eq!(r["confirm"], json!("unsigned"), "{r}");
    assert_eq!(r["path"], json!(server_path), "{r}");
}

#[test]
fn remote_armory_repo_link_takes_only_a_path_in_the_callers_files_and_desktop_local_is_unchanged() {
    let t = common::TestDir::new("bos-sec-armory-repo-link");
    let paths = home(&t);
    let os = DeviceKey::generate().unwrap();
    let api = shell(&t, &paths, &os, Box::new(battalion_host::shell::NoHooks));
    let sam = Principal { uid: UserId::new("sam").unwrap(), role: "admin".into(), rights: vec!["os.apps.install".into(), "os.trust".into()], method: "password".into() };
    let remote = ShellCtx { principal: sam.clone(), label: access::MAIN.into(), transport: Transport::Remote };
    let link = |api: &ShellApi, ctx: &ShellCtx, name: &str, path: &str| api.call(ctx, "os_frame_armory", json!({"id": ARMORY, "cmd": LINK, "args": {"name": name, "path": path}}));

    // A server folder outside sam's Files, and one inside.
    let outside = t.path().join("server-only/repo");
    std::fs::create_dir_all(&outside).unwrap();
    let files = battalion_host::paths::UserPaths::new(paths.system(), sam.uid.clone()).files_dir();
    std::fs::create_dir_all(files.join("repo")).unwrap();
    let server_path = outside.to_string_lossy().into_owned();

    // Refused by the Files rules before the Armory reads anything: the error never comes from the repo link itself.
    for bad in [server_path.as_str(), "../../server-only/repo", "..", paths.root().to_string_lossy().as_ref()] {
        let e = link(&api, &remote, "r1", bad).expect_err(bad);
        assert!(e.message.contains("[") && !e.message.contains("catalog"), "{bad}: refused by the Files rules, not read: {e:?}");
        assert!(!e.message.contains(&server_path), "{bad}: no server path echoed: {e:?}");
    }
    // Inside sam's Files: past the path rule (the Armory then judges the folder, which has no catalog.json).
    let e = link(&api, &remote, "r1", "repo").unwrap_err();
    assert!(!e.message.contains("outside") && !e.message.contains("path_outside"), "{e:?}");

    // On this device the path is the device's own, as before: the same error as for a bad folder, never a path refusal.
    let desktop = shell(&t, &paths, &os, Box::new(Kind(HostKind::Desktop)));
    let local = ShellCtx { principal: Principal::owner(), label: access::MAIN.into(), transport: Transport::Local };
    let le = link(&desktop, &local, "r1", &server_path).map(|v| v.to_string()).unwrap_or_else(|e| e.message);
    assert!(!le.contains("path_outside"), "{le}");
}

#[test]
fn guest_set_is_refused_on_a_phone_and_works_on_the_desktop() {
    let t = common::TestDir::new("bos-sec-guest-mobile");
    let paths = home(&t);
    let os = DeviceKey::generate().unwrap();
    let main = ShellCtx { principal: Principal::owner(), label: access::MAIN.into(), transport: Transport::Local };

    let phone = shell(&t, &paths, &os, Box::new(Kind(HostKind::Mobile)));
    for on in [true, false] {
        let e = phone.call(&main, "os_guest_set", json!({"enabled": on})).unwrap_err();
        assert_eq!(e.code, "guest_off_on_mobile", "{e:?}");
    }
    assert!(!battalion_host::userreg::load_users(&paths.system()).unwrap().login.guest_enabled, "nothing written on the phone");

    let desk = shell(&t, &paths, &os, Box::new(Kind(HostKind::Desktop)));
    assert_eq!(desk.call(&main, "os_guest_set", json!({"enabled": true})).unwrap(), json!({"guestEnabled": true}));
}

/// SEC-3: a catalog on the server, outside any caller's Files, that lists the Armory page app under another publisher key.
/// Were a caller's `source` ever read, this is what the switch or the local update would find.
fn bait_catalog(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let other = DeviceKey::generate().unwrap();
    use base64::Engine;
    let key = base64::engine::general_purpose::STANDARD.encode(format!("untrusted comment: minisign public key\n{}\n", other.public_line()));
    let cat = json!({"schema": 2, "apps": [{"id": ARMORY, "name": ARMORY, "publisher": "Bait", "publicKey": key, "contract": {"min": 1, "max": 1},
        "channels": {"stable": file_url(&dir.join("stable.json"))}, "platforms": [platform_key()]}]});
    std::fs::write(dir.join("catalog.json"), cat.to_string()).unwrap();
    dir.to_path_buf()
}

/// The four doors to the two bodies: the shell commands and the Armory page's calls.
fn source_calls(api: &ShellApi, ctx: &ShellCtx, source: &str) -> Vec<(String, Result<Value, battalion_host::shell::ShellError>)> {
    vec![
        ("os_switch_app_source".into(), api.call(ctx, "os_switch_app_source", json!({"id": ARMORY, "source": source, "fingerprint": "x"}))),
        ("os_update_app_local".into(), api.call(ctx, "os_update_app_local", json!({"id": ARMORY, "source": source, "fingerprint": "x"}))),
        ("os_armory_switch_source".into(), api.call(ctx, "os_frame_armory", json!({"id": ARMORY, "cmd": "os_armory_switch_source", "args": {"app": ARMORY, "source": source, "fingerprint": "x"}}))),
        ("os_armory_update_local".into(), api.call(ctx, "os_frame_armory", json!({"id": ARMORY, "cmd": "os_armory_update_local", "args": {"app": ARMORY, "source": source, "fingerprint": "x"}}))),
    ]
}

const UNLISTED: &str = "is not in any catalog";

/// SEC-3: `source` of os_switch_app_source / os_update_app_local (and the Armory's switch_source / update_local) is never read:
/// it only names one of the sources the owner configured (`armory.sources`, the linked local repos), matched against the
/// listing the Armory already reads with its own fetch rules. So over the network a server folder, a `file:` url, a loopback
/// or private-network url, or a path in the caller's Files that is not a configured source is refused as not in any catalog,
/// with nothing read; a configured source answers the same over the network as on the desktop.
#[test]
fn remote_source_is_only_a_configured_source_never_read_and_desktop_local_is_unchanged() {
    let t = common::TestDir::new("bos-sec-armory-source");
    let paths = home(&t);
    let os = DeviceKey::generate().unwrap();
    let sam = Principal { uid: UserId::new("sam").unwrap(), role: "admin".into(), rights: vec!["os.apps.install".into(), "os.trust".into()], method: "password".into() };
    let remote = ShellCtx { principal: sam.clone(), label: access::MAIN.into(), transport: Transport::Remote };
    let local = ShellCtx { principal: Principal::owner(), label: access::MAIN.into(), transport: Transport::Local };

    let bait = bait_catalog(&t.path().join("server-only/cat"));
    let files = battalion_host::paths::UserPaths::new(paths.system(), sam.uid.clone()).files_dir();
    bait_catalog(&files.join("cat"));
    let api = shell(&t, &paths, &os, Box::new(battalion_host::shell::NoHooks));

    let unlisted = [
        bait.to_string_lossy().into_owned(),
        bait.join("catalog.json").to_string_lossy().into_owned(),
        file_url(&bait.join("catalog.json")),
        "cat".into(),
        "../../server-only/cat".into(),
        "http://127.0.0.1:9/catalog.json".into(),
        "https://127.0.0.1:9/catalog.json".into(),
        "http://localhost:9/catalog.json".into(),
    ];
    for (ctx, who) in [(&remote, "remote"), (&local, "desktop")] {
        for src in &unlisted {
            for (cmd, r) in source_calls(&api, ctx, src) {
                let e = r.expect_err(&format!("{who} {cmd} {src}"));
                assert!(e.message.contains(UNLISTED), "{who} {cmd} {src}: refused as no configured source, nothing read: {e:?}");
            }
        }
    }

    // The owner configures the bait folder as a source (os.json `armory.sources`): now it is a source the Armory reads by its own
    // rules, and naming it gets past the lookup the same way over the network as on the desktop (the switch asks for the other
    // publisher's fingerprint; the local update refuses a source that is not a local repo).
    let t2 = common::TestDir::new("bos-sec-armory-source-listed");
    let paths2 = home(&t2);
    let listed = file_url(&bait_catalog(&t2.path().join("server-only/cat")).join("catalog.json"));
    std::fs::write(paths2.os_json(), json!({"armory": {"sources": [listed]}}).to_string()).unwrap();
    let api2 = shell(&t2, &paths2, &os, Box::new(battalion_host::shell::NoHooks));
    let over_net: Vec<String> = source_calls(&api2, &remote, &listed).into_iter().map(|(c, r)| format!("{c}: {}", r.map(|v| v.to_string()).unwrap_or_else(|e| e.message))).collect();
    let on_desk: Vec<String> = source_calls(&api2, &local, &listed).into_iter().map(|(c, r)| format!("{c}: {}", r.map(|v| v.to_string()).unwrap_or_else(|e| e.message))).collect();
    for line in &over_net {
        assert!(!line.contains(UNLISTED), "a configured source is found: {line}");
        // Found: the switch judges the entry's publisher key, the local update refuses a source that is not a local repo.
        assert!(line.contains(&format!("lists '{ARMORY}'")) || line.contains("is not a local repo"), "{line}");
    }
    assert_eq!(over_net, on_desk, "a configured source answers the same over the network as on the desktop");
}

/// LOCALREPO-PHONE-1: a phone links a local repo kept in its own Files. Its in-app picker lists the person's Files through
/// `os_fs_info {path}` and sends the folder as a Files path (`inFiles`), checked by the Files rules like a path over the network:
/// a path out of the root is refused before anything is read; one inside is linked and listed.
#[test]
fn a_phone_links_a_local_repo_from_its_own_files_and_the_files_rules_check_the_path() {
    let t = common::TestDir::new("bos-localrepo-phone-1");
    let paths = home(&t);
    let os = DeviceKey::generate().unwrap();
    let phone = shell(&t, &paths, &os, Box::new(Kind(HostKind::Mobile)));
    let local = ShellCtx { principal: Principal::owner(), label: access::MAIN.into(), transport: Transport::Local };
    let files = paths.root().parent().unwrap().join("owner-files");
    std::fs::create_dir_all(files.join("Dev/my-repo")).unwrap();
    std::fs::write(files.join("Dev/my-repo/catalog.json"), r#"{"catalog":1,"apps":[]}"#).unwrap();
    let outside = t.path().join("outside-repo");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("catalog.json"), "{}").unwrap();

    // The picker's listing: the folder of the person's Files, never past its root.
    let info = phone.call(&local, "os_fs_info", json!({"path": "Dev"})).unwrap();
    assert!(info["root"].is_string(), "{info}");
    assert!(info["entries"].as_array().unwrap().iter().any(|e| e["name"] == "my-repo" && e["kind"] == "dir"), "{info}");
    assert!(phone.call(&local, "os_fs_info", json!({"path": "../.."})).is_err());
    assert!(phone.call(&local, "os_fs_info", json!({})).unwrap().get("entries").is_none(), "no path: the root only, as before");

    // A Files path that leaves the root is refused by the Files rules, before the Armory reads the folder.
    let link = |name: &str, path: &str| phone.call(&local, "os_local_repo_link", json!({"name": name, "path": path, "inFiles": true}));
    for bad in ["../outside-repo", "..", outside.to_string_lossy().as_ref()] {
        let e = link("bad", bad).expect_err(bad);
        assert!(!e.message.contains("catalog"), "{bad}: refused by the Files rules, not read: {e:?}");
    }
    // Inside the Files: linked and listed, like a folder picked on the desktop.
    let r = link("Phone", "Dev/my-repo").unwrap();
    assert_eq!(r["linked"], true, "{r}");
    let repos = phone.call(&local, "os_local_repos", json!({})).unwrap();
    assert!(repos["repos"].as_array().unwrap().iter().any(|r| r["name"] == "Phone"), "{repos}");
    // No path on a phone: the host has no folder dialog, so the client picks (the shell then opens its in-app picker).
    let e = phone.call(&local, "os_local_repo_link", json!({"name": "Other"})).unwrap_err();
    assert!(e.message.contains("client_picks") || e.message.contains("not_available"), "{e:?}");
    // Remove works the same on the phone: the link goes, the folder stays.
    phone.call(&local, "os_local_repo_remove", json!({"name": "Phone"})).unwrap();
    assert!(files.join("Dev/my-repo/catalog.json").is_file());
}

/// BUG-HUNT-2: the Armory app asked only whether the APP may make a call, never whether the PERSON may: someone with the plain
/// `user` role removed an app for everyone, the owner included (docs/user-roles.md: "both are checked").
#[test]
fn a_person_does_in_the_armory_app_only_what_their_role_allows() {
    let t = common::TestDir::new("bos-armory-rights");
    let paths = home(&t);
    let os = DeviceKey::generate().unwrap();
    let api = shell(&t, &paths, &os, Box::new(battalion_host::shell::NoHooks));
    let put = |id: &str| {
        let out = t.path().join(format!("feed-{id}"));
        let mut o = PackOptions::new(app_folder(&t.path().join(format!("src-{id}")), id, &[]), &out);
        o.platforms = vec![platform_key()];
        o.base_url = Some(file_url(&out));
        let p = pack(&o, &os).unwrap();
        api.core.armory.install_from_path(&p.packages[0], &FolderOptions { allow_unsigned: true, replace_catalog: true }).unwrap();
    };
    let has = |id: &str| paths.current_json(id).unwrap().exists();
    let roles = battalion_host::userreg::Roles::default();
    let ctx = |uid: &str, role: &str| ShellCtx {
        principal: Principal { uid: UserId::new(uid).unwrap(), role: role.into(), rights: battalion_host::userreg::RIGHTS.iter().filter(|r| roles.has_right(role, r)).map(|r| r.to_string()).collect(), method: "password".into() },
        label: access::MAIN.into(),
        transport: Transport::Remote,
    };
    let (sam, ann) = (ctx("sam", "user"), ctx("ann", "admin"));
    let call = |who: &ShellCtx, cmd: &str, args: Value| api.call(who, "os_frame_armory", json!({"id": ARMORY, "cmd": cmd, "args": args}));
    put("notes");

    for (cmd, args) in [
        ("os_armory_remove", json!({"app": "notes"})),
        ("os_armory_update", json!({"app": "notes"})),
        ("os_armory_rollback", json!({"app": "notes"})),
        ("os_armory_set_channel", json!({"app": "notes", "channel": "stable"})),
        ("os_armory_switch_source", json!({"app": "notes", "source": "x", "fingerprint": "y"})),
        ("os_armory_update_local", json!({"app": "notes", "source": "x"})),
        ("os_armory_back_to_release", json!({"app": "notes"})),
        ("os_armory_install_from_folder", json!({"path": "pkg"})),
        ("os_armory_local_repo_add", json!({"name": "Mine"})),
        ("os_armory_local_repo_link", json!({"name": "Mine", "path": "pkg"})),
        ("os_armory_pc_unpair", json!({"id": "p1"})),
        ("os_armory_developer_installs", json!({"on": true})),
        ("os_armory_os_install", json!({})),
    ] {
        // The Your PC calls also need the app's own `armory.pc`, which this probe lacks; the person is refused first.
        let e = call(&sam, cmd, args).expect_err(cmd);
        assert_eq!(e.code, "denied", "{cmd}: {e:?}");
        assert!(e.message.contains("Ask its owner") && !e.message.contains("os.") && !e.message.contains("os_"), "{cmd}: plain words: {e:?}");
    }
    assert!(has("notes"), "the app is still there for everyone");
    assert!(!api.core.armory.developer_installs());

    // What a plain user may: look, and manage an app they installed for themselves alone.
    assert!(call(&sam, "os_armory_list", json!({})).is_ok());
    assert!(call(&sam, "os_armory_developer_installs", json!({})).err().is_none_or(|e| e.code != "denied"));
    put("mine");
    let p = paths.current_json("mine").unwrap();
    let mut cur: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
    cur["owner"] = json!("sam");
    std::fs::write(&p, cur.to_string()).unwrap();
    call(&sam, "os_armory_remove", json!({"app": "mine"})).unwrap();
    assert!(!has("mine"));
    // An admin manages what is everyone's.
    call(&ann, "os_armory_remove", json!({"app": "notes"})).unwrap();
    assert!(!has("notes"));
}

/// BUG-HUNT-2: "Also make these available in outside terminals" changes the PATH of the account the OS runs under; on a server any
/// signed-in person could. `on` is left out on purpose: no build of this test can write the real PATH of the machine it runs on.
#[test]
fn only_who_may_change_the_settings_changes_the_path_outside() {
    let t = common::TestDir::new("bos-path-rights");
    let paths = home(&t);
    let os = DeviceKey::generate().unwrap();
    let api = shell(&t, &paths, &os, Box::new(battalion_host::shell::NoHooks));
    let who = |role: &str, rights: &[&str]| ShellCtx {
        principal: Principal { uid: UserId::new("sam").unwrap(), role: role.into(), rights: rights.iter().map(|r| r.to_string()).collect(), method: "password".into() },
        label: access::MAIN.into(),
        transport: Transport::Remote,
    };
    let code = |c: &ShellCtx| api.call(c, "os_path_outside_terminals", json!({})).unwrap_err().code;
    assert_eq!(code(&who("user", &["os.apps.use"])), "denied");
    assert_eq!(code(&who("admin", &["os.settings"])), "bad_args", "allowed, and then asked for its argument");
}
