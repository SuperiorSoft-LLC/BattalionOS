// SPDX-License-Identifier: MPL-2.0
//! WEB-1: the transport-neutral shell table on a real (temporary) home, with no window and no Tauri: the call contract
//! (unknown command, named arguments, error codes), the access rules running inside the bodies (label, rights, the session lock),
//! and real bodies answering what the desktop's commands answered.

mod common;

use battalion_host::shell::{access, CoreParts, NoHooks, ShellApi, ShellCore, ShellCtx};
use battalion_host::{Paths, Principal, Transport, UserId};
use serde_json::{json, Value};
use std::sync::Arc;

fn shell(paths: &Paths) -> Arc<ShellApi> {
    shell_with(paths, Box::new(NoHooks))
}

/// The owner's Files root is pinned next to the home, in the test's temp dir (WEB-FIX-13).
fn shell_with(paths: &Paths, hooks: Box<dyn battalion_host::shell::ShellHooks>) -> Arc<ShellApi> {
    common::test_home::pin_files_root(&paths.os_json(), &paths.root().parent().unwrap().join("owner-files"));
    let sup = battalion_host::Supervisor::new(paths.clone());
    let sups = battalion_host::supervisor::Supervisors::new(sup.clone());
    let (who, login, _) = battalion_host::auth::start(paths);
    let armory = Arc::new(battalion_host::armory::Armory::new(paths.clone(), sup.clone(), "0.2.0"));
    let core = ShellCore::new(CoreParts {
        paths: paths.clone(),
        sup,
        sups,
        session: battalion_host::Session::new(who),
        login,
        auth: battalion_host::auth::Providers::shipped(),
        armory,
        pc_repo: Arc::new(battalion_host::armory::pcrepo::PcRepo::new(paths.clone())),
        vault: battalion_host::keyvault::KeyVault::open(paths),
        cap_dispatch: None,
        net_grants: Arc::new(battalion_host::net::Grants::open(paths)),
        openwith: battalion_host::modules::openwith_slot(paths),
        catalog: battalion_host::modules::openwith_slot(paths),
    });
    ShellApi::new(core, battalion_host::caps::Events::new(16), hooks)
}

fn ctx(label: &str, principal: Principal) -> ShellCtx {
    ShellCtx { principal, label: label.into(), transport: Transport::Local }
}

#[test]
fn the_shell_table_runs_with_no_window_and_keeps_every_check() {
    let t = common::TestDir::new("bos-shell-api");
    let paths = Paths::new(t.path().join("home"));
    // A home in the per-user layout (a users registry), as a migrated or new install has.
    battalion_host::userreg::save_users(&paths, &battalion_host::userreg::Users::default()).unwrap();
    let api = shell(&paths);
    let owner = ctx(access::MAIN, Principal::owner());

    // The table: the commands WEB-1 moved, each named once.
    let names: Vec<&str> = ShellApi::commands().collect();
    let unique: std::collections::BTreeSet<&str> = names.iter().copied().collect();
    assert_eq!(names.len(), unique.len(), "a command is in the table twice");
    assert!(names.contains(&"os_users_list") && names.contains(&"os_sync_status") && names.contains(&"os_frame_cap"));

    // The call contract: an unknown name, arguments that are not an object, a missing argument.
    let e = api.call(&owner, "os_no_such", Value::Null).unwrap_err();
    assert_eq!(e.code, "unknown_command");
    assert_eq!(api.call(&owner, "os_local_repos", json!([1])).unwrap_err().code, "bad_args");
    assert_eq!(api.call(&owner, "os_users_add", json!({"id": "sam"})).unwrap_err().code, "bad_args");

    // The access rules run inside: an app window is refused a shell command, a role without the right is refused, a locked
    // session refuses the shell. The texts are the desktop's.
    let e = api.call(&ctx("app-demo-app", Principal::owner()), "os_local_repos", Value::Null).unwrap_err();
    assert_eq!((e.code.as_str(), e.message.as_str()), ("denied", "'os_local_repos' is for the OS shell only"));
    let member = Principal { uid: UserId::new("sam").unwrap(), role: "member".into(), rights: vec!["os.apps.use".into()], method: "test".into() };
    let e = api.call(&ctx(access::MAIN, member), "os_users_list", Value::Null).unwrap_err();
    assert_eq!(e.code, "denied");
    assert!(e.message.contains("needs the right os.users.manage"), "{}", e.message);
    access::set_shell_locked(true);
    let locked = api.call(&owner, "os_local_repos", Value::Null);
    access::set_shell_locked(false);
    assert_eq!(locked.unwrap_err().code, "locked");

    // Real bodies, as the Tauri commands answered them.
    let repos = api.call(&owner, "os_local_repos", Value::Null).unwrap();
    assert_eq!(repos["repos"], json!([]));
    let status = api.call(&owner, "os_login_status", Value::Null).unwrap();
    assert_eq!((status["enabled"].as_bool(), status["user"].as_str()), (Some(false), Some("owner")));
    let added = api.call(&owner, "os_users_add", json!({"id": "sam", "name": "Sam", "role": "user"})).unwrap();
    assert_eq!((added["id"].as_str(), added["hasPassword"].as_bool()), (Some("sam"), Some(false)));
    let users = api.call(&owner, "os_users_list", Value::Null).unwrap();
    assert!(users.as_array().unwrap().iter().any(|u| u["id"] == "sam"), "{users}");
    *api.core.open_request.lock().unwrap() = Some("demo-app".into());
    assert_eq!(api.call(&owner, "os_take_open_request", Value::Null).unwrap(), json!("demo-app"));
    assert_eq!(api.call(&owner, "os_take_open_request", Value::Null).unwrap(), Value::Null, "taken once");
    assert!(api.call(&owner, "os_auto_update_get", Value::Null).unwrap()["os"].is_boolean());
    // A body's own error code comes through ("... [code]").
    let e = api.call(&owner, "os_pc_repo_device_approve", json!({"deviceId": "x", "enabled": true, "kind": "nope"})).unwrap_err();
    assert_eq!(e.code, "bad_args");
    assert!(e.message.starts_with("unknown approval switch 'nope'"));
    // An app reads its own status only, through the frame rules.
    assert_eq!(api.call(&ctx("app-aa", Principal::owner()), "os_app_status", json!({"id": "bb"})).unwrap_err().code, "denied");

    // The events a shell client hears are the log the host handed in.
    api.events().publish("network", json!({"changed": true}));
    assert_eq!(api.events().seq(), 1);
}

/// UNIFY-2: a host of the given kind (the desktop's hooks answer Desktop or, built for a phone, Mobile; a server keeps the default).
struct Kind(battalion_host::shell::HostKind);
impl battalion_host::shell::ShellHooks for Kind {
    fn host_kind(&self) -> battalion_host::shell::HostKind {
        self.0
    }
}

#[test]
fn os_platform_is_the_hosts_answer_for_every_client() {
    use battalion_host::shell::platform::{DESKTOP_FEATURES, MOBILE_FEATURES};
    use battalion_host::shell::HostKind;
    let t = common::TestDir::new("bos-shell-platform");
    let paths = Paths::new(t.path().join("home"));
    paths.ensure().unwrap();
    let main = ctx(access::MAIN, Principal::owner());
    let features = |v: &Value| v["features"].as_array().unwrap().iter().map(|f| f.as_str().unwrap().to_string()).collect::<Vec<_>>();

    // A server (the default hooks): platform "server", no feature; the same table call a browser makes over /v1/ws.
    let server = shell(&paths).call(&main, "os_platform", Value::Null).unwrap();
    assert_eq!(server["platform"], "server");
    assert!(features(&server).is_empty(), "{server}");
    assert_eq!(server["dev"], battalion_host::dev::ENABLED);
    assert_eq!(server["groupWindows"], true);

    // The desktop: its OS name and every desktop feature.
    let desktop = shell_with(&paths, Box::new(Kind(HostKind::Desktop))).call(&main, "os_platform", Value::Null).unwrap();
    assert_eq!(desktop["platform"], std::env::consts::OS);
    assert_eq!(features(&desktop), DESKTOP_FEATURES);

    // A phone: no terminal or tray (before UNIFY-2 the client advertised the desktop's list on Android). LOCALREPO-PHONE-1: local
    // repos are on the phone too (kept in its own Files), the same as on the desktop.
    let phone = shell_with(&paths, Box::new(Kind(HostKind::Mobile))).call(&main, "os_platform", Value::Null).unwrap();
    assert_eq!(features(&phone), MOBILE_FEATURES);
    for absent in ["terminal", "tray"] {
        assert!(!features(&phone).iter().any(|f| f == absent), "a phone answers {absent}: {phone}");
    }
    assert!(features(&phone).iter().any(|f| f == "localRepos"), "{phone}");

    // groupWindows follows os.json; the login window may ask (the session may be locked then); an unknown label may not.
    std::fs::write(paths.os_json(), r#"{"taskbar":{"groupWindows":false}}"#).unwrap();
    assert_eq!(shell(&paths).call(&main, "os_platform", Value::Null).unwrap()["groupWindows"], false);
    assert!(shell(&paths).call(&ctx(access::LOGIN, Principal::owner()), "os_platform", Value::Null).is_ok());
    assert_eq!(shell(&paths).call(&ctx("nobody", Principal::owner()), "os_platform", Value::Null).unwrap_err().code, "denied");
}
