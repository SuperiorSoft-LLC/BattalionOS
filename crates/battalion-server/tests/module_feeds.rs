// SPDX-License-Identifier: MPL-2.0
//! MOD-HEADLESS-1: a headless server (bos-server built with feature `wasm`) picks up a newer signed module from its feed on the
//! feed timer and swaps it in live, and the `os_modules` shell command (the one the gateway forwards) drives status, a feed
//! sync, rollback and a swap. Feeds are data (os.json `armory.localRepos` / `armory.moduleFeeds`); no fixed port is bound.
#![cfg(feature = "wasm")]

use battalion_host::armory::devicekey::DeviceKey;
use battalion_host::shell::boot::{boot, Boot, Prompts};
use battalion_host::shell::ShellCtx;
use battalion_host::Transport;
use battalion_host::Paths;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

fn wasm() -> &'static Vec<u8> {
    static BUILT: OnceLock<Vec<u8>> = OnceLock::new();
    BUILT.get_or_init(|| {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../modules/pcnotices");
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = std::process::Command::new("cargo");
        cmd.current_dir(&src).env("CARGO_TARGET_DIR", dir.path()).args(["build", "--release", "--target", "wasm32-unknown-unknown", "--quiet"]);
        assert!(cmd.status().expect("cargo runs").success());
        std::fs::read(dir.path().join("wasm32-unknown-unknown/release/bos_module_pcnotices.wasm")).unwrap()
    })
}

fn manifest(version: &str) -> String {
    format!(r#"{{"id":"pcnotices","version":"{version}","category":"notifications","prefix":"pcnotices.","provides":[{{"api":"bos.pcnotices","version":"1.0.0"}}],"permissions":["pclink"],"runtime":"wasm","entry":"module.wasm"}}"#)
}

fn status_version(shell: &battalion_host::shell::ShellApi, ctx: &ShellCtx) -> String {
    let v = shell.call(ctx, "os_modules", json!({ "cmd": "modules.status" })).unwrap();
    let m = v["modules"].as_array().unwrap().iter().find(|m| m["prefix"] == "pcnotices.").expect("the pcnotices slot").clone();
    m["version"].as_str().unwrap().to_string()
}

#[test]
fn a_headless_server_swaps_a_newer_feed_module_on_its_timer_and_answers_the_module_commands() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(repo.path().join("mods")).unwrap();
    let paths = Paths::new(dir.path().join("home"));
    paths.ensure().unwrap();
    std::fs::write(paths.os_json(), json!({ "armory": { "localRepos": [{ "name": "t", "path": repo.path().to_string_lossy() }] }, "modules": { "feedSyncMs": 150 } }).to_string()).unwrap();
    let key = DeviceKey::generate().unwrap();
    let booted = boot(paths.clone(), Boot {
        os_version: battalion_server::OS_VERSION.to_string(),
        module_key: key.public_line(),
        trust_os_key: None,
        serve_caps: true,
        extra_caps: None,
        prompts: Prompts::default(),
        hooks: Box::new(battalion_server::ServerHooks),
    });
    let shell = booted.shell.clone();
    // The timer runs while the person's "install automatically" is on (the default of a real home; a test home is set).
    shell.core.armory.set_auto_update(battalion_host::armory::autoupdate::AutoUpdate { os: true, apps: true, ..Default::default() }).unwrap();
    let ctx = ShellCtx { principal: shell.core.principal(), label: "main".to_string(), transport: Transport::Remote };
    assert_eq!(status_version(&shell, &ctx), "1.0.0");
    // A module that came by a feed holds no host-call grant until the owner gives one (MOD-PCNOTICES-2); the command does it.
    shell.call(&ctx, "os_modules", json!({ "cmd": "modules.grant", "args": { "id": "pcnotices", "permissions": ["pclink"] } })).unwrap();
    let _timer = battalion_server::start_module_feeds(&shell);

    // The feed gets 1.1.1 AFTER start: only the timer can find it.
    std::fs::write(repo.path().join("mods/1.1.1.wasm"), wasm()).unwrap();
    std::fs::write(repo.path().join("mods/1.1.1.wasm.minisig"), key.sign(wasm(), "t")).unwrap();
    let entry = json!({ "manifest": manifest("1.1.1"), "wasm": "mods/1.1.1.wasm", "sig": "mods/1.1.1.wasm.minisig" });
    std::fs::write(repo.path().join("modules-index.json"), json!({ "modules": [entry] }).to_string()).unwrap();
    let until = Instant::now() + Duration::from_secs(30);
    while status_version(&shell, &ctx) != "1.1.1" {
        assert!(Instant::now() < until, "the timer did not swap in 1.1.1");
        std::thread::sleep(Duration::from_millis(100));
    }
    // The wasm module serves (its sha is the installed file's), and the commands answer: a sync now, grants, a swap by name.
    let st: Value = shell.call(&ctx, "os_modules", json!({ "cmd": "modules.status" })).unwrap();
    let m = st["modules"].as_array().unwrap().iter().find(|m| m["prefix"] == "pcnotices.").unwrap().clone();
    assert!(m["sha256"].as_str().is_some_and(|h| h.len() == 64), "{m}");
    let sync = shell.call(&ctx, "os_modules", json!({ "cmd": "modules.sync" })).unwrap();
    assert!(sync["feeds"].is_array(), "{sync}");
    let grants = shell.call(&ctx, "os_modules", json!({ "cmd": "modules.grants" })).unwrap();
    assert!(grants["grants"].to_string().contains("pclink"), "{grants}");
    let swapped = shell.call(&ctx, "os_modules", json!({ "cmd": "modules.swap", "args": { "id": "pcnotices", "version": "1.1.1" } })).unwrap();
    assert_eq!(swapped["version"], "1.1.1");
    // Only the module commands: anything else is refused.
    assert!(shell.call(&ctx, "os_modules", json!({ "cmd": "keystore.list" })).is_err());
}
