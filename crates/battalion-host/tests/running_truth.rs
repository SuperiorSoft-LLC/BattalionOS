// SPDX-License-Identifier: MPL-2.0
//! RUNNING-TRUTH-1: an app with no live process is never reported as running, whatever
//! `current.json` says, and a start then works. The whole bos-server: `battalion-server/tests/app_restart.rs`.

use battalion_host::armory::Armory;
use battalion_host::state::{AppState, Current};
use battalion_host::supervisor::{platform_key, Settings, Supervisor, Supervisors};
use battalion_host::{store, Paths, UserId};

mod common;

/// The monitor looks only once a minute: what these tests read is the answer itself, not what the monitor settled meanwhile.
fn unwatched() -> Settings {
    Settings { health_interval_ms: 60_000, auto_restart: false, ..Default::default() }
}

fn home(name: &str) -> (common::TestDir, Paths) {
    let root = common::TestDir::new(&format!("bos-truth-{name}"));
    let paths = Paths::new(root.join("home"));
    paths.ensure().unwrap();
    (root, paths)
}

/// App `id`, recorded as `state`; `process` = the demo library with `args`, else a page only.
fn install(paths: &Paths, id: &str, state: AppState, process: Option<&[&str]>) {
    let vdir = paths.version_dir(id, "1.0.0").unwrap();
    let mut m = serde_json::json!({"manifest": 1, "id": id, "name": id, "version": "1.0.0", "contract": {"min": 1, "max": 1}});
    match process {
        Some(args) => {
            common::lay_demo(&vdir);
            m["process"] = serde_json::json!({ platform_key(): { "library": common::LIB_IN_PACKAGE, "args": args, "readyTimeoutMs": 10000, "stopTimeoutMs": 3000 } });
        }
        None => {
            std::fs::create_dir_all(vdir.join("ui")).unwrap();
            std::fs::write(vdir.join("ui/index.html"), "<!doctype html>").unwrap();
            m["ui"] = serde_json::json!({"entry": "ui/index.html"});
        }
    }
    std::fs::write(vdir.join("app.json"), m.to_string()).unwrap();
    store::write_json(&paths.current_json(id).unwrap(), &Current { version: "1.0.0".into(), previous: None, state, public_key: String::new(), owner: None }).unwrap();
}

#[test]
fn a_record_that_says_up_with_nothing_behind_it_reads_stopped_and_the_app_starts() {
    let (_r, paths) = home("stale");
    let ids = ["was-running", "was-starting", "was-stopping", "page"];
    install(&paths, ids[0], AppState::Running, Some(&[]));
    install(&paths, ids[1], AppState::Starting, Some(&[]));
    install(&paths, ids[2], AppState::Stopping, Some(&[]));
    install(&paths, ids[3], AppState::Running, None);
    let sup = common::sup(paths.clone(), unwatched());
    let armory = Armory::new(paths.clone(), sup.clone(), "1.0.0");
    for id in ids {
        assert_eq!(sup.status(id).unwrap().state, "stopped", "{id}");
    }
    assert!(armory.installed().unwrap().iter().all(|a| a.state == "stopped"), "the list says it too");
    let started: Vec<_> = ids.iter().map(|id| sup.start(id).map(|s| (s.state, s.pid.is_some()))).collect();
    let listed: Vec<String> = armory.installed().unwrap().into_iter().map(|a| a.state).collect();
    sup.stop_all();
    for (id, s) in ids.iter().zip(started) {
        assert_eq!(s.unwrap(), ("running".to_string(), *id != "page"), "{id}");
    }
    assert_eq!(listed, ["running"; 4]);
}

#[test]
fn a_killed_app_reads_stopped_at_once_and_can_be_started_at_once() {
    let (_r, paths) = home("killed");
    install(&paths, "alpha", AppState::Stopped, Some(&[]));
    let sup = common::sup(paths, unwatched());
    let pid = sup.start("alpha").unwrap().pid.unwrap();
    common::kill_pid_tree(pid);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while common::pid_alive(pid) && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let dead = sup.status("alpha").unwrap();
    let again = sup.start("alpha");
    sup.stop_all();
    assert_eq!((dead.state.as_str(), dead.pid, dead.url), ("stopped", None, None));
    let again = again.unwrap();
    assert_eq!(again.state, "running");
    assert_ne!(again.pid, Some(pid));
}

/// A start under way is not "stopped", and a second start that waited for it is content with what it finds.
#[test]
fn a_start_under_way_reads_starting_and_a_second_start_waits_for_it() {
    let (_r, paths) = home("slow");
    install(&paths, "alpha", AppState::Stopped, Some(&["--mode", "slow", "--delay-ms", "1500"]));
    let sup = common::sup(paths, unwatched());
    let first = { let s = sup.clone(); std::thread::spawn(move || s.start("alpha")) };
    let mut seen = Vec::new();
    while !first.is_finished() && seen.last().map(String::as_str) != Some("starting") {
        seen.push(sup.status("alpha").unwrap().state);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let second = sup.start("alpha");
    let first = first.join().unwrap();
    let third = sup.start("alpha");
    sup.stop_all();
    assert_eq!(seen.last().map(String::as_str), Some("starting"), "{seen:?}");
    assert_eq!(second.unwrap().pid, first.unwrap().pid);
    assert!(third.is_err(), "a start of an app that already ran is refused, as before");
}

/// A worker of another person that outlived the OS that started it is ended at the next start, so their app opens.
#[test]
fn another_persons_leftover_worker_is_ended_at_the_start() {
    let (_r, paths) = home("users");
    install(&paths, "alpha", AppState::Stopped, Some(&[]));
    let sam = UserId::new("sam").unwrap();
    let sups = |p: &Paths| Supervisors::new(Supervisor::with_worker_exe(p.clone(), unwatched(), common::fixture_os()));
    let old = sups(&paths);
    let pid = old.for_user(&sam).start("alpha").unwrap().pid.unwrap();
    let new = sups(&paths); // the next OS run: it knows only what is on disk
    let blocked = new.for_user(&sam).start("alpha").is_err();
    let errors = new.recover_users();
    let (gone, state) = (!common::pid_alive(pid), new.for_user(&sam).status("alpha").unwrap().state);
    let started = new.for_user(&sam).start("alpha");
    let owner = new.owner().status("alpha").unwrap().state;
    new.stop_all();
    assert!(blocked && errors.is_empty() && gone, "{blocked} {errors:?} {gone}");
    assert_eq!((state.as_str(), started.unwrap().state.as_str(), owner.as_str()), ("stopped", "running", "stopped"));
}
