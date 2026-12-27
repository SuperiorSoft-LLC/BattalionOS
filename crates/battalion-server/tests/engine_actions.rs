// SPDX-License-Identifier: MPL-2.0
//! ENGINE-ACTIONS-1: an agent's app actions are answered by the app's engine, not its window. A real temporary home, the REAL
//! bos-server program as the app worker, and an app that has NO page (no `ui`): its process part (fixtures/demo-app) answers
//! `POST /actions/v1/call`. Nothing here opens a window or runs a page, so a headless server is what is proved:
//! - a read request in the inbox is answered by the engine (the app is started by the OS for it);
//! - a write waits for the person, its plan comes from the engine, and nothing runs before Allow;
//! - Allow hands the call to the engine once (one line in its log), Decline never asks it.

#[path = "../../battalion-host/src/test_home.rs"]
mod test_home;

use battalion_host::auth::{self, Providers};
use battalion_host::shell::{access, CoreParts, NoHooks, ShellApi, ShellCore, ShellCtx};
use battalion_host::supervisor::{platform_key, Settings, Supervisor, Supervisors};
use battalion_host::{Paths, Principal, Transport};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const LIB_IN_PACKAGE: &str = if cfg!(windows) {
    "lib/demo_app.dll"
} else if cfg!(target_os = "macos") {
    "lib/libdemo_app.dylib"
} else {
    "lib/libdemo_app.so"
};

/// The demo library (fixtures/demo-app), freshly built: a cdylib is not a dependency of these tests.
fn demo_lib() -> PathBuf {
    let ws = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    assert!(std::process::Command::new("cargo").args(["build", "-p", "demo-app"]).current_dir(ws).status().unwrap().success(), "could not build the demo app");
    let name = Path::new(LIB_IN_PACKAGE).file_name().unwrap().to_owned();
    std::env::current_exe().unwrap().ancestors().skip(1).take(6).map(|d| d.join(&name)).find(|p| p.is_file()).expect("the demo library near the test binary")
}

fn fast() -> Settings {
    Settings { ready_poll_ms: 20, health_interval_ms: 500, health_timeout_ms: 3000, health_fail_limit: 3, backoff_initial_ms: 100, backoff_max_ms: 400, backoff_reset_after_ms: 60_000, max_restarts: 0, kill_wait_ms: 5_000, auto_restart: false }
}

/// A shell with no window on a temp home (login off, the owner signed in); its app workers are the bos-server program itself.
fn shell_on(paths: &Paths) -> Arc<ShellApi> {
    let sup = Supervisor::with_worker_exe(paths.clone(), fast(), PathBuf::from(env!("CARGO_BIN_EXE_bos-server")));
    let sups = Supervisors::new(sup.clone());
    let (who, login, _) = auth::start(paths);
    let armory = Arc::new(battalion_host::armory::Armory::new(paths.clone(), sup.clone(), "0.2.0"));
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
    ShellApi::new(core, battalion_host::caps::Events::new(64), Box::new(NoHooks))
}

/// App `eng`: a process part and NO page. It offers `echo` (a read), `write` (a write) and `write.plan` (the plan of `write`).
fn install(paths: &Paths, with_engine_path: bool) {
    let v = paths.content_dir("eng", "1.0.0").unwrap();
    std::fs::create_dir_all(v.join("lib")).unwrap();
    std::fs::copy(demo_lib(), v.join(LIB_IN_PACKAGE)).unwrap();
    let mut m = json!({
        "manifest": 1, "id": "eng", "name": "Engine App", "version": "1.0.0", "contract": {"min": 1, "max": 1},
        "process": { platform_key(): { "library": LIB_IN_PACKAGE, "args": [], "readyTimeoutMs": 20000, "stopTimeoutMs": 3000 } },
        "actions": {
            "echo": {"title": "Echo"},
            "write.plan": {"title": "Plan a write"},
            "write": {"title": "Write", "write": true, "preview": "write.plan"},
            "wipe": {"title": "Wipe", "write": true, "risk": ["deleting"]}
        }
    });
    if with_engine_path {
        m["actionCall"] = json!("/actions/v1/call");
    }
    std::fs::write(v.join("app.json"), m.to_string()).unwrap();
    let cur = battalion_host::Current { version: "1.0.0".into(), previous: None, state: battalion_host::AppState::Stopped, public_key: String::new(), owner: None };
    let cj = paths.current_json("eng").unwrap();
    std::fs::create_dir_all(cj.parent().unwrap()).unwrap();
    std::fs::write(&cj, serde_json::to_vec(&cur).unwrap()).unwrap();
}

fn owner() -> ShellCtx {
    ShellCtx { principal: Principal::owner(), label: access::MAIN.into(), transport: Transport::Local }
}

fn request(paths: &Paths, rid: &str, action: &str, args: Value) {
    let inbox = battalion_host::armory::personal::inbox_dir(paths);
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join(format!("{rid}.json")), json!({"schema": 1, "op": "action", "id": "eng", "action": action, "args": args, "agent": "Backend"}).to_string()).unwrap();
}

/// The tick the server runs, until `ok` holds for the answer of `rid` (or 30 s pass).
fn until(api: &ShellApi, rid: &str, ok: impl Fn(&battalion_host::armory::InboxResult) -> bool) -> battalion_host::armory::InboxResult {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        api.action_inbox_tick();
        if let Some(r) = api.core.armory.inbox_result(rid) {
            if ok(&r) {
                return r;
            }
        }
        assert!(Instant::now() < end, "no answer for {rid}: {:?}", api.core.armory.inbox_result(rid));
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn log_lines(paths: &Paths) -> Vec<String> {
    let log = paths.data_dir("eng").unwrap().join("actions.log");
    std::fs::read_to_string(log).map(|t| t.lines().map(str::to_string).collect()).unwrap_or_default()
}

#[test]
fn a_page_less_app_answers_a_read_a_plan_and_an_approved_write_through_its_engine() {
    let d = tempfile::tempdir().unwrap();
    let paths = Paths::new(d.path().join("os"));
    paths.ensure().unwrap();
    test_home::pin_files_root(&paths.os_json(), &d.path().join("owner-files"));
    install(&paths, true);
    let api = shell_on(&paths);

    // A read: the OS starts the engine and hands it the call; nothing else answers.
    request(&paths, "r1", "echo", json!({"hello": "engine"}));
    let r = until(&api, "r1", |r| r.state == "done");
    let v = r.result.unwrap();
    assert_eq!(v["echo"], json!({"hello": "engine"}));
    assert_ne!(v["engine"].as_u64(), Some(std::process::id() as u64), "answered by the app's own process");

    // A write: staged for the person; the plan is the engine's; nothing is written before Allow.
    request(&paths, "w1", "write", json!({"item": 1}));
    let end = Instant::now() + Duration::from_secs(30);
    let planned = loop {
        api.action_inbox_tick();
        if let Some(o) = api.core.armory.action_pending().into_iter().find(|o| o.rid == "w1" && o.preview.is_some()) {
            break o;
        }
        assert!(Instant::now() < end, "the plan never came");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(planned.preview.unwrap()["summary"], "Write {\"item\":1}");
    assert_eq!(api.core.armory.inbox_result("w1").unwrap().state, "waiting");
    assert!(log_lines(&paths).is_empty(), "nothing runs before the person allows it");

    // Allow: handed to the engine once.
    api.call(&owner(), "os_action_answer", json!({"rid": "w1", "approve": true})).map_err(|e| e.message).unwrap();
    let r = until(&api, "w1", |r| r.state == "done");
    assert_eq!(r.result.unwrap()["wrote"], json!({"item": 1}));
    assert_eq!(log_lines(&paths), vec![r#"{"item":1}"#.to_string()]);

    // Decline: the engine is never asked.
    request(&paths, "w2", "write", json!({"item": 2}));
    let end = Instant::now() + Duration::from_secs(30);
    while !api.core.armory.action_pending().iter().any(|o| o.rid == "w2" && o.preview.is_some()) {
        api.action_inbox_tick();
        assert!(Instant::now() < end, "the second plan never came");
        std::thread::sleep(Duration::from_millis(50));
    }
    api.call(&owner(), "os_action_answer", json!({"rid": "w2", "approve": false})).map_err(|e| e.message).unwrap();
    assert_eq!(api.core.armory.inbox_result("w2").unwrap().state, "declined");
    api.action_inbox_tick();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(log_lines(&paths).len(), 1, "a declined write is never handed to the engine");

    api.core.sups.owner().stop("eng").ok();
}

#[test]
fn an_app_with_no_engine_path_and_no_page_cannot_be_installed_with_actions() {
    let bad = json!({"manifest": 1, "id": "eng", "name": "E", "version": "1.0.0", "contract": {"min": 1, "max": 1},
        "process": {platform_key(): {"library": "lib/x.dll"}}, "actions": {"echo": {"title": "Echo"}}});
    let err = battalion_app_api::Manifest::parse(&bad.to_string(), &platform_key(), 1).unwrap_err();
    assert!(err.to_string().contains("actionCall"), "{err}");
    let ok = json!({"manifest": 1, "id": "eng", "name": "E", "version": "1.0.0", "contract": {"min": 1, "max": 1},
        "process": {platform_key(): {"library": "lib/x.dll"}}, "actions": {"echo": {"title": "Echo"}}, "actionCall": "/a"});
    assert!(battalion_app_api::Manifest::parse(&ok.to_string(), &platform_key(), 1).is_ok());
    let no_proc = json!({"manifest": 1, "id": "eng", "name": "E", "version": "1.0.0", "contract": {"min": 1, "max": 1}, "ui": {"entry": "ui/index.html"},
        "actions": {"echo": {"title": "Echo"}}, "actionCall": "/a"});
    assert!(battalion_app_api::Manifest::parse(&no_proc.to_string(), &platform_key(), 1).is_err());
    let bad_path = json!({"manifest": 1, "id": "eng", "name": "E", "version": "1.0.0", "contract": {"min": 1, "max": 1},
        "process": {platform_key(): {"library": "lib/x.dll"}}, "actions": {"echo": {"title": "Echo"}}, "actionCall": "//x/../y"});
    assert!(battalion_app_api::Manifest::parse(&bad_path.to_string(), &platform_key(), 1).is_err());
}

/// One HTTP exchange with the gateway on loopback (login off: the call runs as the owner, as the desktop's window does).
fn gateway_call(addr: &str, cmd: &str, args: Value) -> Value {
    use std::io::{Read, Write};
    let body = json!({"cmd": cmd, "args": args}).to_string();
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    write!(s, "POST /v1/call HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    serde_json::from_str(out.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("null")).unwrap_or_else(|_| panic!("no JSON from the gateway: {out}"))
}

/// The real `bos-server` program on a throwaway home, with NO window and NO page of any app: the inbox, the gateway's
/// `os_action_answer` (the person's Allow) and the app's engine are all that run. One read, then one write that waits for Allow.
#[test]
fn the_real_headless_server_answers_one_read_and_one_approved_write_with_no_page() {
    use std::io::{BufRead, BufReader};
    let d = tempfile::tempdir().unwrap();
    let paths = Paths::new(d.path().join("os"));
    paths.ensure().unwrap();
    test_home::pin_files_root(&paths.os_json(), &d.path().join("owner-files"));
    install(&paths, true);

    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_bos-server"));
    cmd.args(["--home"]).arg(d.path().join("os")).args(["--listen", "127.0.0.1:0"]).stderr(std::process::Stdio::piped()).stdout(std::process::Stdio::null());
    // Never the owner's own OS environment (the terminal that runs this may be inside one).
    for (k, _) in std::env::vars() {
        if k.starts_with("BATTALION_") || k.starts_with("BOS_") {
            cmd.env_remove(k);
        }
    }
    let mut child = cmd.spawn().unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let addr = loop {
        let line = lines.next().expect("the server ended before it served").unwrap();
        if let Some(a) = line.strip_prefix("bos-server: serving http://") {
            break a.trim().to_string();
        }
    };
    // Keep reading its log so the pipe never fills.
    std::thread::spawn(move || for _ in lines {});

    let result = |rid: &str| -> Option<Value> { std::fs::read_to_string(battalion_host::armory::personal::result_path(&paths, rid)).ok().and_then(|t| serde_json::from_str(&t).ok()) };
    let wait = |what: &str, f: &dyn Fn() -> bool| {
        let end = Instant::now() + Duration::from_secs(60);
        while !f() {
            assert!(Instant::now() < end, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(100));
        }
    };

    // One read: no prompt, the engine answers.
    request(&paths, "live-read", "echo", json!({"hello": "headless"}));
    wait("the read", &|| result("live-read").is_some_and(|r| r["state"] == "done"));
    assert_eq!(result("live-read").unwrap()["result"]["echo"], json!({"hello": "headless"}));

    // One write: it waits (its plan from the engine), the person allows over the gateway, the engine writes once.
    request(&paths, "live-write", "write", json!({"item": "approved"}));
    let pending = || gateway_call(&addr, "os_action_requests", json!({}));
    wait("the write's plan", &|| pending()["value"].as_array().is_some_and(|l| l.iter().any(|o| o["rid"] == "live-write" && o["preview"].is_object())));
    assert_eq!(result("live-write").unwrap()["state"], "waiting");
    assert!(log_lines(&paths).is_empty(), "nothing is written before Allow");
    let answered = gateway_call(&addr, "os_action_answer", json!({"rid": "live-write", "approve": true}));
    assert_eq!(answered["ok"], true, "{answered}");
    wait("the write", &|| result("live-write").is_some_and(|r| r["state"] == "done"));
    assert_eq!(log_lines(&paths), vec![r#"{"item":"approved"}"#.to_string()]);

    // Only this test's own server is stopped (its handle, never by name); the app's engine ends with it.
    let _ = gateway_call(&addr, "os_app_stop", json!({"id": "eng"}));
    child.kill().unwrap();
    let _ = child.wait();
}

/// ALWAYS-ALLOW-1: the real headless server, no page. "Always allow" once; the same agent's next request for that action runs with
/// no prompt (it is logged on its answer); an action that declares a risk is never offered it and still prompts; Remove asks again.
#[test]
fn the_real_headless_server_runs_an_always_allowed_write_with_no_prompt_and_still_prompts_for_a_never_offered_one() {
    use std::io::{BufRead, BufReader};
    let d = tempfile::tempdir().unwrap();
    let paths = Paths::new(d.path().join("os"));
    paths.ensure().unwrap();
    test_home::pin_files_root(&paths.os_json(), &d.path().join("owner-files"));
    install(&paths, true);
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_bos-server"));
    cmd.args(["--home"]).arg(d.path().join("os")).args(["--listen", "127.0.0.1:0"]).stderr(std::process::Stdio::piped()).stdout(std::process::Stdio::null());
    for (k, _) in std::env::vars() {
        if k.starts_with("BATTALION_") || k.starts_with("BOS_") {
            cmd.env_remove(k);
        }
    }
    let mut child = cmd.spawn().unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let addr = loop {
        let line = lines.next().expect("the server ended before it served").unwrap();
        if let Some(a) = line.strip_prefix("bos-server: serving http://") {
            break a.trim().to_string();
        }
    };
    std::thread::spawn(move || for _ in lines {});
    let result = |rid: &str| -> Option<Value> { std::fs::read_to_string(battalion_host::armory::personal::result_path(&paths, rid)).ok().and_then(|t| serde_json::from_str(&t).ok()) };
    let wait = |what: &str, f: &dyn Fn() -> bool| {
        let end = Instant::now() + Duration::from_secs(60);
        while !f() {
            assert!(Instant::now() < end, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let pending = || gateway_call(&addr, "os_action_requests", json!({}));
    let waiting = |rid: &str| pending()["value"].as_array().and_then(|l| l.iter().find(|o| o["rid"] == rid).cloned());

    // First write: it prompts, offers Always allow, the person presses it.
    request(&paths, "w1", "write", json!({"item": "one"}));
    wait("the first prompt", &|| waiting("w1").is_some_and(|o| o["preview"].is_object()));
    assert_eq!(waiting("w1").unwrap()["alwaysOk"], true, "offered for a plain write");
    let answered = gateway_call(&addr, "os_action_answer", json!({"rid": "w1", "approve": true, "always": true}));
    assert_eq!(answered["ok"], true, "{answered}");
    wait("the first write", &|| result("w1").is_some_and(|r| r["state"] == "done"));
    let rules = gateway_call(&addr, "os_action_rules", json!({}));
    assert_eq!(rules["value"].as_array().map(Vec::len), Some(1), "{rules}");

    // Second write, same agent and action: runs with no prompt and no click.
    request(&paths, "w2", "write", json!({"item": "two"}));
    wait("the second write", &|| result("w2").is_some_and(|r| r["state"] == "done"));
    assert!(waiting("w2").is_none(), "no prompt for a covered request");
    assert_eq!(log_lines(&paths), vec![r#"{"item":"one"}"#.to_string(), r#"{"item":"two"}"#.to_string()]);

    // A never-offered action (it declares a risk) still prompts, offers no Always allow, and the window cannot force a rule.
    request(&paths, "wipe1", "wipe", json!({"all": true}));
    wait("the wipe prompt", &|| waiting("wipe1").is_some());
    assert_eq!(waiting("wipe1").unwrap()["alwaysOk"], false);
    let forced = gateway_call(&addr, "os_action_answer", json!({"rid": "wipe1", "approve": true, "always": true}));
    assert_ne!(forced["ok"], true, "refused: {forced}");
    assert!(waiting("wipe1").is_some(), "still waiting for the person");
    let _ = gateway_call(&addr, "os_action_answer", json!({"rid": "wipe1", "approve": false}));

    // Remove: the next write asks again.
    let removed = gateway_call(&addr, "os_action_rule_remove", json!({"agent": "Backend", "id": "eng", "action": "write"}));
    assert_eq!(removed["ok"], true, "{removed}");
    request(&paths, "w3", "write", json!({"item": "three"}));
    wait("the prompt after Remove", &|| waiting("w3").is_some());
    let _ = gateway_call(&addr, "os_action_answer", json!({"rid": "w3", "approve": false}));

    let _ = gateway_call(&addr, "os_app_stop", json!({"id": "eng"}));
    child.kill().unwrap();
    let _ = child.wait();
}
