// SPDX-License-Identifier: MPL-2.0
//! SUP-PER-USER: `os_start_app` / `os_stop_app` / `os_app_status` / `os_app_health` ask the CALLER's supervisor (owner =
//! `core.sup`, another user = `Supervisors::for_user`), so each person sees and ends only their own worker.

mod common;

use battalion_host::shell::{access, CoreParts, NoHooks, ShellApi, ShellCore, ShellCtx};
use battalion_host::state::{AppState, Current};
use battalion_host::supervisor::{platform_key, Settings, Supervisor, Supervisors};
use battalion_host::{store, Paths, Principal, Transport, UserId};
use common::*;
use serde_json::{json, Value};
use std::sync::Arc;

fn ctx(p: &Principal) -> ShellCtx {
    ShellCtx { principal: p.clone(), label: access::MAIN.into(), transport: Transport::Local }
}

fn sam() -> Principal {
    Principal { uid: UserId::new("sam").unwrap(), role: "member".into(), rights: vec!["os.apps.use".into()], method: "test".into() }
}

fn install(paths: &Paths, id: &str) {
    let vdir = paths.version_dir(id, "1.0.0").unwrap();
    lay_demo(&vdir);
    let m = json!({"manifest": 1, "id": id, "name": id, "version": "1.0.0", "contract": {"min": 1, "max": 1},
        "process": { platform_key(): { "library": LIB_IN_PACKAGE, "args": [], "readyTimeoutMs": 10000, "stopTimeoutMs": 3000 } }});
    std::fs::write(vdir.join("app.json"), m.to_string()).unwrap();
    let cur = Current { version: "1.0.0".into(), previous: None, state: AppState::Stopped, public_key: String::new(), owner: None };
    store::write_json(&paths.current_json(id).unwrap(), &cur).unwrap();
}

fn state(api: &ShellApi, p: &Principal) -> String {
    api.call(&ctx(p), "os_app_status", json!({"id": "app-a"})).unwrap()["state"].as_str().unwrap().to_string()
}

#[test]
fn each_user_starts_stops_and_sees_only_their_own_worker() {
    let t = TestDir::new("bos-shell-per-user");
    let paths = Paths::new(t.path().join("home"));
    paths.ensure().unwrap();
    common::test_home::pin_files_root(&paths.os_json(), &paths.root().parent().unwrap().join("owner-files"));
    let mut reg = battalion_host::userreg::Users::default();
    reg.users.push(battalion_host::userreg::UserRecord { id: "sam".into(), name: "Sam".into(), role: "user".into(), created: 1, login: None, auth: vec![] });
    battalion_host::userreg::save_users(&paths, &reg).unwrap();
    install(&paths, "app-a");

    let sup: Supervisor = common::sup(paths.clone(), Settings::default());
    let sups = Supervisors::new(sup.clone());
    let (who, login, _) = battalion_host::auth::start(&paths);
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
        vault: battalion_host::keyvault::KeyVault::open(&paths),
        cap_dispatch: None,
        net_grants: Arc::new(battalion_host::net::Grants::open(&paths)),
        openwith: battalion_host::modules::openwith_slot(&paths),
        catalog: battalion_host::modules::openwith_slot(&paths),
    });
    let api = ShellApi::new(core, battalion_host::caps::Events::new(16), Box::new(NoHooks));
    let (owner, sam) = (Principal::owner(), sam());
    let sam_run = paths.as_user(&sam.uid).run_dir("app-a");

    // The owner runs it: B's status says stopped, the owner's says running.
    let o = api.call(&ctx(&owner), "os_start_app", json!({"id": "app-a"})).unwrap();
    assert_eq!(o["state"], "running", "{o}");
    assert_eq!(state(&api, &owner), "running");
    assert_eq!(state(&api, &sam), "stopped", "sam's own supervisor has not started it");
    assert!(api.call(&ctx(&sam), "os_app_health", json!({"id": "app-a"})).is_err(), "sam's worker is not running: not the owner's health");

    // B starts it: a second worker, under B's run folder.
    let b: Value = api.call(&ctx(&sam), "os_start_app", json!({"id": "app-a"})).unwrap();
    assert_eq!(b["state"], "running", "{b}");
    assert_ne!(b["pid"], o["pid"], "one worker per (user, app)");
    assert!(sam_run.join("proc.json").is_file(), "sam's worker lives under users/sam/run/app-a");
    assert!(api.call(&ctx(&sam), "os_app_health", json!({"id": "app-a"})).is_ok());

    // The owner stops theirs: B's keeps running.
    assert_eq!(api.call(&ctx(&owner), "os_stop_app", json!({"id": "app-a"})).unwrap()["state"], "stopped");
    assert_eq!(state(&api, &owner), "stopped");
    assert_eq!(state(&api, &sam), "running");

    // B stops theirs: only B's.
    assert_eq!(api.call(&ctx(&sam), "os_stop_app", json!({"id": "app-a"})).unwrap()["state"], "stopped");
    assert_eq!(state(&api, &sam), "stopped");
    assert_eq!(state(&api, &owner), "stopped");
}
