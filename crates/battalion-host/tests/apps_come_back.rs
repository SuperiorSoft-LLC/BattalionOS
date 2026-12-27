// SPDX-License-Identifier: MPL-2.0
//! APPS-COME-BACK-1: an app that ran when BattalionOS ended without its Exit (killed, crashed, a new
//! version rolled back) runs again after the next start with nobody opening it, and a start that fails once is tried again.

use battalion_host::armory::{Armory, Settings};
use battalion_host::state::{AppState, Current};
use battalion_host::supervisor::{platform_key, Settings as SupSettings};
use battalion_host::{store, Paths};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;

mod common;

struct World {
    _root: common::TestDir,
    paths: Paths,
}
impl World {
    fn new(name: &str) -> World {
        let root = common::TestDir::new(&format!("bos-back-{name}"));
        let paths = Paths::new(root.join("home"));
        paths.ensure().unwrap();
        World { _root: root, paths }
    }
    fn install(&self, id: &str) {
        let vdir = self.paths.version_dir(id, "1.0.0").unwrap();
        common::lay_demo(&vdir);
        let manifest = serde_json::json!({
            "manifest": 1, "id": id, "name": id, "version": "1.0.0", "contract": { "min": 1, "max": 1 },
            "process": { platform_key(): { "library": common::LIB_IN_PACKAGE, "args": [], "readyTimeoutMs": 5000, "stopTimeoutMs": 3000 } }
        });
        std::fs::write(vdir.join("app.json"), manifest.to_string()).unwrap();
        let cur = Current { version: "1.0.0".into(), previous: None, state: AppState::Stopped, public_key: String::new(), owner: None };
        store::write_json(&self.paths.current_json(id).unwrap(), &cur).unwrap();
    }
    fn armory(&self) -> Armory {
        let sup = common::sup(self.paths.clone(), SupSettings { kill_wait_ms: 5_000, auto_restart: false, ..Default::default() });
        Armory::with_parts(self.paths.clone(), sup, "1.0.0", Settings::default(), Arc::new(battalion_host::armory::DefaultFetcher { timeout_ms: 5000, allow_loopback_http: false }))
    }
    /// Another BattalionOS process runs `ids`; returned once they are up.
    fn os_with(&self, ids: &[&str]) -> Child {
        let mut c = Command::new(common::fixture_os()).arg("serve").arg(self.paths.root()).args(ids).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        for line in BufReader::new(c.stdout.take().unwrap()).lines().map_while(Result::ok) {
            assert!(!line.starts_with("FAIL"), "{line}");
            if line.starts_with("READY") {
                break;
            }
        }
        c
    }
}

#[test]
fn an_app_that_ran_when_the_os_was_killed_runs_again_after_the_next_start() {
    let w = World::new("killed");
    w.install("alpha");
    w.install("beta"); // installed, never started: stays off
    let mut os = w.os_with(&["alpha"]);
    os.kill().unwrap();
    os.wait().unwrap();
    let a = w.armory();
    a.os_recover_at_start();
    let failed = a.os_resume_apps();
    let (alpha, beta) = (a.supervisor().status("alpha").unwrap(), a.supervisor().status("beta").unwrap());
    a.exit_os();
    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!((alpha.state.as_str(), beta.state.as_str()), ("running", "stopped"));
}

#[test]
fn an_app_whose_first_start_after_the_update_fails_is_tried_again() {
    let w = World::new("retry");
    w.install("alpha");
    let a = w.armory();
    a.supervisor().start("alpha").unwrap();
    a.os_stop_for_update().unwrap();
    // What is busy right after an update (here: another action holds the app's lock) is free again a moment later.
    let lock = battalion_host::Lock::try_acquire(&w.paths.app_lock("alpha").unwrap()).unwrap();
    let t = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(1_500));
        drop(lock);
    });
    let a2 = w.armory();
    let failed = a2.os_resume_apps();
    t.join().unwrap();
    let st = a2.supervisor().status("alpha").unwrap();
    a2.exit_os();
    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!(st.state, "running");
}

/// Windows restarts (no Exit was chosen): the apps are stopped cleanly and still run again. Exit: they stay off.
#[test]
fn an_unasked_end_brings_the_apps_back_and_an_exit_does_not() {
    let w = World::new("ended");
    w.install("alpha");
    let next_start = || {
        let a = w.armory();
        a.os_recover_at_start();
        assert!(a.os_resume_apps().is_empty());
        let s = a.supervisor().status("alpha").unwrap().state;
        (a, s)
    };
    let (a, _) = next_start();
    a.supervisor().start("alpha").unwrap();
    assert!(a.end_unasked().is_empty());
    let (a, state) = next_start();
    assert_eq!(state, "running", "after Windows restarted");
    assert!(!a.os_resume_pending());
    a.exit_os();
    let (a, state) = next_start();
    assert_eq!(state, "stopped", "after Exit");
    // Stopped by the person, then the OS is killed: it stays off too.
    a.supervisor().start("alpha").unwrap();
    a.supervisor().stop("alpha").unwrap();
    drop(a);
    assert_eq!(next_start().1, "stopped");
}

/// The update helper ends a new version that does not get healthy and starts the old one: the new version had used the list up.
#[test]
fn a_rolled_back_update_still_brings_the_apps_back() {
    let w = World::new("rolledback");
    w.install("alpha");
    let a = w.armory();
    a.supervisor().start("alpha").unwrap();
    a.os_stop_for_update().unwrap();
    let mut new = Command::new(common::fixture_os()).arg("boot").arg(w.paths.root()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(new.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    assert!(line.starts_with("READY"), "{line}");
    assert!(!a.os_resume_pending(), "the new version started the app and the list is used up");
    new.kill().unwrap();
    new.wait().unwrap();
    let old = w.armory();
    old.os_recover_at_start();
    let failed = old.os_resume_apps();
    let state = old.supervisor().status("alpha").unwrap().state;
    old.exit_os();
    assert_eq!((failed, state.as_str()), (vec![], "running"));
}

/// An app that can never start is given up after its tries, named, and not tried at the next start; the setting turns the
/// return after a kill off.
#[test]
fn the_tries_end_and_the_setting_turns_it_off() {
    let w = World::new("bounded");
    std::fs::write(w.paths.os_json(), r#"{"launch":{"resumeTries":2,"resumeRetryMs":50}}"#).unwrap();
    w.install("alpha");
    w.install("broken");
    let a = w.armory();
    a.supervisor().start("alpha").unwrap();
    a.supervisor().start("broken").unwrap();
    a.os_stop_for_update().unwrap();
    std::fs::remove_file(w.paths.version_dir("broken", "1.0.0").unwrap().join("app.json")).unwrap();
    let a = w.armory();
    let failed = a.os_resume_apps();
    assert_eq!(failed.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["broken"]);
    assert_eq!(a.supervisor().status("alpha").unwrap().state, "running", "the other app is not held up");
    assert!(!a.os_resume_pending());
    a.exit_os();

    std::fs::write(w.paths.os_json(), r#"{"launch":{"resumeAfterKill":false}}"#).unwrap();
    let mut os = w.os_with(&["alpha"]);
    os.kill().unwrap();
    os.wait().unwrap();
    let a = w.armory();
    a.os_recover_at_start();
    assert!(a.os_resume_apps().is_empty());
    assert_eq!(a.supervisor().status("alpha").unwrap().state, "stopped");
}
