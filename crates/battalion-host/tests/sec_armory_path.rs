// SPDX-License-Identifier: MPL-2.0
//! SEC-ARMORY-PATH (found by UNIFY-4): over the network `os_armory_install_from_folder` takes a path in the caller's own Files
//! only, by the same rule as `os_install_from_folder`, checked before the Armory reads anything; on this device a path is the
//! device's own, as before. And `os_guest_set` is refused on a phone (Q2: no guest sign-in on one person's device).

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
