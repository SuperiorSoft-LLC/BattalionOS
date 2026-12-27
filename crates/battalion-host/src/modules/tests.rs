use super::notices::Notices;
use super::*;
use serde_json::json;

struct Fault {
    v: &'static str,
    init: bool,
    health: bool,
    fail_calls: bool,
    panic: bool,
}
impl Module for Fault {
    fn version(&self) -> String {
        self.v.into()
    }
    fn init(&self) -> Result<(), String> {
        if self.init { Ok(()) } else { Err("no init".into()) }
    }
    fn health(&self) -> Result<(), String> {
        if self.health { Ok(()) } else { Err("sick".into()) }
    }
    fn call(&self, _: &Caller, _: &str, _: &Value) -> Result<Value, CapError> {
        if self.panic {
            panic!("boom");
        }
        if self.fail_calls { Err(CapError::new("internal", "bad")) } else { Ok(json!(self.v)) }
    }
}
fn fault(v: &'static str) -> Fault {
    Fault { v, init: true, health: true, fail_calls: false, panic: false }
}
fn caller() -> Caller {
    Caller { id: "t".into(), permissions: vec![], user: crate::paths::UserId::owner() }
}
fn slot(m: Arc<dyn Module>, s: ModuleSettings) -> Arc<Slot> {
    Slot::new("x.", None, m, s).unwrap()
}
fn quick() -> ModuleSettings {
    ModuleSettings { drain_ms: 300, swap_wait_ms: 1000, rollback_ms: 60_000, max_errors: 2, ..ModuleSettings::default() }
}

#[test]
fn swap_moves_state_and_version() {
    let s = slot(Arc::new(Notices::new("1.0.0")), quick());
    s.call(&caller(), "notices.post", &json!({"title": "a"})).unwrap();
    s.swap(Arc::new(Notices::new("1.1.0"))).unwrap();
    assert_eq!(s.version(), "1.1.0");
    assert_eq!(s.previous().as_deref(), Some("1.0.0"));
    let l = s.call(&caller(), "notices.list", &json!({})).unwrap();
    assert_eq!(l["notices"].as_array().unwrap().len(), 1);
    let id = s.call(&caller(), "notices.post", &json!({"title": "b"})).unwrap();
    assert_eq!(id["id"], 2, "the counter moved over too");
}

#[test]
fn unhealthy_or_uninitialised_module_never_serves() {
    let s = slot(Arc::new(fault("1")), quick());
    let sick = Fault { health: false, ..fault("2") };
    assert!(matches!(s.swap(Arc::new(sick)), Err(SwapError::Health(_))));
    let dead = Fault { init: false, ..fault("3") };
    assert!(matches!(s.swap(Arc::new(dead)), Err(SwapError::Init(_))));
    assert_eq!(s.version(), "1");
    assert_eq!(s.call(&caller(), "x.a", &json!({})).unwrap(), json!("1"));
}

#[test]
fn state_that_is_not_understood_stops_the_swap() {
    struct Bad;
    impl Module for Bad {
        fn version(&self) -> String { "bad".into() }
        fn call(&self, _: &Caller, _: &str, _: &Value) -> Result<Value, CapError> { Ok(json!(null)) }
        fn import_state(&self, _: &[u8]) -> Result<(), String> { Err("no".into()) }
    }
    let s = slot(Arc::new(Notices::new("1.0.0")), quick());
    assert!(matches!(s.swap(Arc::new(Bad)), Err(SwapError::State(_))));
    assert_eq!(s.version(), "1.0.0");
}

#[test]
fn errors_in_the_window_roll_back_and_the_version_is_not_retried() {
    let s = slot(Arc::new(fault("1")), quick());
    s.swap(Arc::new(Fault { fail_calls: true, ..fault("2") })).unwrap();
    for _ in 0..2 {
        let _ = s.call(&caller(), "x.a", &json!({}));
    }
    assert_eq!(s.version(), "1", "rolled back after max_errors");
    assert_eq!(s.call(&caller(), "x.a", &json!({})).unwrap(), json!("1"));
    assert_eq!(s.swap(Arc::new(fault("2"))), Err(SwapError::BadVersion("2".into())));
}

#[test]
fn a_panicking_module_is_a_trap_not_a_crash() {
    let s = slot(Arc::new(fault("1")), quick());
    s.swap(Arc::new(Fault { panic: true, ..fault("2") })).unwrap();
    let e = s.call(&caller(), "x.a", &json!({})).unwrap_err();
    assert_eq!(e.code, "trap");
    let _ = s.call(&caller(), "x.a", &json!({}));
    assert_eq!(s.version(), "1");
}

#[test]
fn rollback_by_hand_and_with_nothing_to_roll_back() {
    let s = slot(Arc::new(fault("1")), quick());
    assert_eq!(s.rollback(), Err(SwapError::NothingToRollBack));
    s.swap(Arc::new(fault("2"))).unwrap();
    s.rollback().unwrap();
    assert_eq!(s.version(), "1");
}

#[test]
fn the_window_closes() {
    let s = slot(Arc::new(fault("1")), ModuleSettings { rollback_ms: 30, ..quick() });
    s.swap(Arc::new(fault("2"))).unwrap();
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(s.previous(), None);
    assert_eq!(s.rollback(), Err(SwapError::NothingToRollBack));
}

#[test]
fn a_call_during_a_swap_waits_and_is_served_by_the_new_module() {
    struct Slow(Arc<std::sync::atomic::AtomicBool>);
    impl Module for Slow {
        fn version(&self) -> String { "2".into() }
        fn call(&self, _: &Caller, _: &str, _: &Value) -> Result<Value, CapError> { Ok(json!("2")) }
        fn health(&self) -> Result<(), String> {
            self.0.store(true, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(150));
            Ok(())
        }
    }
    let s = slot(Arc::new(fault("1")), quick());
    let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (s2, st2) = (s.clone(), started.clone());
    let t = std::thread::spawn(move || s2.swap(Arc::new(Slow(st2))));
    while !started.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let got = s.call(&caller(), "x.a", &json!({})).unwrap();
    assert_eq!(got, json!("2"));
    t.join().unwrap().unwrap();
}

#[test]
fn a_call_that_will_not_finish_makes_the_swap_give_up() {
    struct Hang(Arc<std::sync::atomic::AtomicBool>, Arc<std::sync::atomic::AtomicBool>);
    impl Module for Hang {
        fn version(&self) -> String { "1".into() }
        fn call(&self, _: &Caller, _: &str, _: &Value) -> Result<Value, CapError> {
            self.0.store(true, Ordering::SeqCst);
            while !self.1.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(json!(1))
        }
    }
    let (entered, release) = (Arc::new(std::sync::atomic::AtomicBool::new(false)), Arc::new(std::sync::atomic::AtomicBool::new(false)));
    let s = slot(Arc::new(Hang(entered.clone(), release.clone())), ModuleSettings { drain_ms: 60, ..quick() });
    let s2 = s.clone();
    let t = std::thread::spawn(move || s2.call(&caller(), "x.a", &json!({})));
    while !entered.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(s.swap(Arc::new(fault("2"))), Err(SwapError::Drain));
    assert_eq!(s.version(), "1");
    release.store(true, Ordering::SeqCst);
    t.join().unwrap().unwrap();
    s.swap(Arc::new(fault("2"))).unwrap();
}

#[test]
fn the_slot_is_a_capability_in_dispatch() {
    use crate::caps::{Dispatch, Events};
    let s = Slot::new("notices.", None, Arc::new(Notices::new("1.0.0")), quick()).unwrap();
    let d = Dispatch::new(vec![Arc::new(SwapCap(s.clone()))], Events::new(8));
    d.call(&caller(), "notices.post", &json!({"title": "hi"})).unwrap();
    s.swap(Arc::new(Notices::new("1.1.0"))).unwrap();
    let l = d.call(&caller(), "notices.list", &json!({})).unwrap();
    assert_eq!(l["notices"][0]["title"], "hi");
}

/// OS-MODULES-1: modules talk only through the bus. A module file (every file under `modules/` except `mod.rs` and the
/// tests) imports no other part of the host except the bus types (`crate::caps`) and `crate::Paths`.
#[test]
fn modules_import_no_other_module_of_the_host() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join("modules");
    for e in std::fs::read_dir(&dir).unwrap().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name == "mod.rs" || name == "tests.rs" || !name.ends_with(".rs") {
            continue;
        }
        let text = std::fs::read_to_string(e.path()).unwrap();
        for (n, line) in text.lines().enumerate() {
            let l = line.trim_start();
            let uses = l.starts_with("use crate::") || l.contains("crate::armory") || l.contains("crate::collsync") || l.contains("crate::net::");
            let allowed = l.starts_with("use crate::caps::") || l.starts_with("use crate::Paths") || l.starts_with("use super::");
            assert!(!uses || allowed, "{name}:{}: a module may use only the bus (crate::caps), not `{l}`", n + 1);
        }
    }
}

fn tmp(name: &str) -> crate::test_dir::TestDir {
    crate::test_dir::TestDir::new(&format!("bos-modstate-{name}"))
}
fn persisted(path: &std::path::Path) -> Arc<Slot> {
    let s = slot(Arc::new(Notices::new("1.0.0")), ModuleSettings { state_write_ms: 0, ..quick() });
    s.persist(path.to_path_buf());
    s
}

/// OS-MODULES-3: a restart (the slot is dropped, a fresh one made on the same file) finds the notices again.
#[test]
fn state_is_reloaded_after_a_restart() {
    let dir = tmp("restart");
    let f = dir.join("notices").join("state.bin");
    let s = persisted(&f);
    s.call(&caller(), "notices.post", &json!({"title": "a"})).unwrap();
    s.call(&caller(), "notices.post", &json!({"title": "b"})).unwrap();
    drop(s);
    let s2 = persisted(&f);
    let l = s2.call(&caller(), "notices.list", &json!({})).unwrap();
    assert_eq!(l["notices"].as_array().unwrap().len(), 2);
    assert_eq!(s2.call(&caller(), "notices.post", &json!({"title": "c"})).unwrap()["id"], 3);
}

/// A swap, then a restart: the state written at the swap (a different version) is what the restart finds.
#[test]
fn state_survives_a_swap_then_a_restart() {
    let dir = tmp("swap");
    let f = dir.join("notices").join("state.bin");
    let s = persisted(&f);
    s.call(&caller(), "notices.post", &json!({"title": "a"})).unwrap();
    s.swap(Arc::new(Notices::new("1.1.0"))).unwrap();
    s.call(&caller(), "notices.ack", &json!({"id": 1})).unwrap();
    s.call(&caller(), "notices.post", &json!({"title": "b"})).unwrap();
    drop(s);
    let s2 = persisted(&f);
    let l = s2.call(&caller(), "notices.list", &json!({})).unwrap();
    assert_eq!(l["notices"].as_array().unwrap().len(), 1);
    assert_eq!(l["notices"][0]["title"], "b");
}

/// With a write window, a change inside it is still saved by the slot's shutdown (drop).
#[test]
fn a_change_inside_the_write_window_is_flushed_at_shutdown() {
    let dir = tmp("debounce");
    let f = dir.join("notices").join("state.bin");
    let s = slot(Arc::new(Notices::new("1.0.0")), ModuleSettings { state_write_ms: 600_000, ..quick() });
    s.persist(f.clone());
    s.call(&caller(), "notices.post", &json!({"title": "a"})).unwrap();
    s.call(&caller(), "notices.post", &json!({"title": "b"})).unwrap();
    drop(s);
    let l = persisted(&f).call(&caller(), "notices.list", &json!({})).unwrap();
    assert_eq!(l["notices"].as_array().unwrap().len(), 2);
}

/// The size cap is a setting: a state over it is not written.
#[test]
fn a_state_over_the_cap_is_not_written() {
    let dir = tmp("cap");
    let f = dir.join("notices").join("state.bin");
    let s = slot(Arc::new(Notices::new("1.0.0")), ModuleSettings { state_write_ms: 0, state_max_bytes: 10, ..quick() });
    s.persist(f.clone());
    s.call(&caller(), "notices.post", &json!({"title": "far too long for ten bytes"})).unwrap();
    drop(s);
    assert!(!f.exists());
}

// ---- MOD-OPENWITH-1 ----
mod openwith_tests {
    use super::super::openwith::OpenWith;
    use super::super::{openwith_slot, Module, ModuleSettings, Slot, SwapError};
    use crate::caps::{Caller, CapError};
    use crate::Paths;
    use serde_json::{json, Value};
    use std::sync::Arc;

    fn apps() -> Value {
        json!([
            {"id": "notes", "name": "Notes", "ui": true, "fileTypes": [{"label": "Markdown", "extensions": ["md"]}]},
            {"id": "viewer", "name": "Viewer", "ui": true, "fileTypes": [{"label": "Text", "mime": ["text/*"]}]},
            {"id": "nopage", "name": "No page", "ui": false, "fileTypes": [{"label": "Markdown", "extensions": ["md"]}]},
        ])
    }
    fn os() -> Caller {
        Caller { id: "os".into(), permissions: vec!["os.openwith".into()], user: crate::paths::UserId::owner() }
    }
    fn home() -> (tempfile::TempDir, Paths) {
        let d = tempfile::tempdir().unwrap();
        let p = Paths::new(d.path().join("home"));
        p.ensure().unwrap();
        (d, p)
    }
    fn quick() -> ModuleSettings {
        ModuleSettings { state_write_ms: 0, max_errors: 2, ..ModuleSettings::default() }
    }

    #[test]
    fn the_module_serves_decide_defaults_and_set() {
        let (_d, p) = home();
        let s = openwith_slot(&p);
        let c = os();
        // two candidates (the app without a page is left out): the chooser, even for a known type
        let r = s.call(&c, "openwith.decide", &json!({"ext": "md", "apps": apps()})).unwrap();
        assert_eq!(r["choose"].as_array().unwrap().len(), 2);
        assert_eq!(r["choose"][0], json!({"id": "notes", "name": "Notes", "label": "Markdown"}));
        // a named app that opens the type; one that does not
        assert_eq!(s.call(&c, "openwith.decide", &json!({"ext": "md", "appId": "viewer", "apps": apps()})).unwrap(), json!({"open": "viewer"}));
        assert_eq!(s.call(&c, "openwith.decide", &json!({"ext": "png", "appId": "viewer", "apps": apps()})).unwrap_err().code, "no_such_app");
        assert_eq!(s.call(&c, "openwith.decide", &json!({"ext": "png", "apps": apps()})).unwrap_err().code, "no_app");
        // a remembered default is used while it is still a candidate
        s.call(&c, "openwith.set", &json!({"ext": "md", "app": "notes"})).unwrap();
        assert_eq!(s.call(&c, "openwith.defaults", &json!({})).unwrap(), json!({"md": "notes"}));
        assert_eq!(s.call(&c, "openwith.decide", &json!({"ext": "md", "apps": apps()})).unwrap(), json!({"open": "notes"}));
        let gone = json!([{"id": "viewer", "name": "Viewer", "ui": true, "fileTypes": [{"label": "Text", "mime": ["text/*"]}]}]);
        assert!(s.call(&c, "openwith.decide", &json!({"ext": "md", "apps": gone})).unwrap()["choose"].is_array(), "a default that no longer opens the type is ignored");
        // bad input
        assert_eq!(s.call(&c, "openwith.set", &json!({"ext": "../x", "app": "notes"})).unwrap_err().code, "bad_args");
        assert_eq!(s.call(&c, "openwith.set", &json!({"ext": "md", "app": "Bad Id"})).unwrap_err().code, "bad_args");
        s.call(&c, "openwith.set", &json!({"ext": "md"})).unwrap();
        assert_eq!(s.call(&c, "openwith.defaults", &json!({})).unwrap(), json!({}));
    }

    #[test]
    fn a_swap_keeps_the_defaults() {
        let s = Slot::new("openwith.", None, Arc::new(OpenWith::new("1.0.0")), quick()).unwrap();
        s.call(&os(), "openwith.set", &json!({"ext": "md", "app": "notes"})).unwrap();
        s.swap(Arc::new(OpenWith::new("1.1.0"))).unwrap();
        assert_eq!(s.version(), "1.1.0");
        assert_eq!(s.call(&os(), "openwith.defaults", &json!({})).unwrap(), json!({"md": "notes"}));
        assert_eq!(s.call(&os(), "openwith.decide", &json!({"ext": "md", "apps": apps()})).unwrap(), json!({"open": "notes"}));
    }

    #[test]
    fn a_restart_keeps_the_defaults() {
        let (_d, p) = home();
        {
            let s = openwith_slot(&p);
            s.call(&os(), "openwith.set", &json!({"ext": "md", "app": "notes"})).unwrap();
            s.call(&os(), "openwith.set", &json!({"ext": "png", "app": "viewer"})).unwrap();
            s.flush();
        }
        let again = openwith_slot(&p);
        assert_eq!(again.call(&os(), "openwith.defaults", &json!({})).unwrap(), json!({"md": "notes", "png": "viewer"}));
    }

    #[test]
    fn the_old_defaults_file_is_read_once_then_not_written() {
        let (_d, p) = home();
        let old = p.root().join("state/open-with.json");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, r#"{"schema": 1, "defaults": {"md": "notes"}}"#).unwrap();
        let s = openwith_slot(&p);
        assert_eq!(s.call(&os(), "openwith.defaults", &json!({})).unwrap(), json!({"md": "notes"}));
        s.call(&os(), "openwith.set", &json!({"ext": "txt", "app": "viewer"})).unwrap();
        s.flush();
        assert_eq!(std::fs::read_to_string(&old).unwrap(), r#"{"schema": 1, "defaults": {"md": "notes"}}"#, "the old file is not written any more");
        drop(s);
        // a later start reads the new state, not the old file (it is stale now)
        let again = openwith_slot(&p);
        assert_eq!(again.call(&os(), "openwith.defaults", &json!({})).unwrap(), json!({"md": "notes", "txt": "viewer"}));
    }

    /// A version that is healthy at the swap and then fails every call.
    struct Bad;
    impl Module for Bad {
        fn version(&self) -> String { "1.3.0".into() }
        fn call(&self, _: &Caller, _: &str, _: &Value) -> Result<Value, CapError> { Err(CapError::new("internal", "bad")) }
        fn import_state(&self, _: &[u8]) -> Result<(), String> { Ok(()) }
    }

    #[test]
    fn a_bad_version_rolls_back_with_the_defaults_and_is_not_retried() {
        let s = Slot::new("openwith.", None, Arc::new(OpenWith::new("1.0.0")), quick()).unwrap();
        s.call(&os(), "openwith.set", &json!({"ext": "md", "app": "notes"})).unwrap();
        s.swap(Arc::new(Bad)).unwrap();
        assert_eq!(s.version(), "1.3.0");
        for _ in 0..2 {
            assert!(s.call(&os(), "openwith.defaults", &json!({})).is_err());
        }
        assert_eq!(s.version(), "1.0.0", "two errors in the window switch back");
        assert_eq!(s.call(&os(), "openwith.defaults", &json!({})).unwrap(), json!({"md": "notes"}), "the old version still has the defaults");
        assert!(matches!(s.swap(Arc::new(Bad)), Err(SwapError::BadVersion(_))));
    }

    #[test]
    fn only_the_os_shell_can_reach_it() {
        let (_d, p) = home();
        let s = openwith_slot(&p);
        let cap = super::super::SwapCap(s);
        let d = crate::caps::Dispatch::new(vec![Arc::new(cap)], crate::caps::Events::new(4));
        let app = Caller { id: "evil".into(), permissions: vec![], user: crate::paths::UserId::owner() };
        assert_eq!(d.call(&app, "openwith.set", &json!({"ext": "md", "app": "evil"})).unwrap_err().code, "permission");
        assert!(d.call(&os(), "openwith.defaults", &json!({})).is_ok());
    }
}

// ---- MOD-FIX-1: a rolled-back version stays bad across a restart ----
#[test]
fn a_rolled_back_version_stays_bad_after_a_hard_restart() {
    let dir = tmp("badrestart");
    let f = dir.join("x").join("state.bin");
    let s = slot(Arc::new(fault("1")), quick());
    s.persist(f.clone());
    s.swap(Arc::new(Fault { fail_calls: true, ..fault("2") })).unwrap();
    for _ in 0..2 {
        let _ = s.call(&caller(), "x.a", &json!({}));
    }
    assert_eq!(s.version(), "1");
    std::mem::forget(s); // a hard kill: no Drop, no flush
    let s2 = slot(Arc::new(fault("1")), quick());
    s2.persist(f);
    assert_eq!(s2.swap(Arc::new(Fault { fail_calls: true, ..fault("2") })), Err(SwapError::BadVersion("2".into())));
    assert_eq!(s2.version(), "1");
    assert_eq!(s2.call(&caller(), "x.a", &json!({})).unwrap(), json!("1"), "zero traps: the bad one never loaded");
}

#[test]
fn a_newer_version_than_the_bad_one_is_still_picked() {
    let dir = tmp("badnewer");
    let f = dir.join("x").join("state.bin");
    let s = slot(Arc::new(fault("1")), quick());
    s.persist(f.clone());
    s.swap(Arc::new(Fault { fail_calls: true, ..fault("2") })).unwrap();
    s.rollback().unwrap();
    std::mem::forget(s);
    let s2 = slot(Arc::new(fault("1")), quick());
    s2.persist(f);
    s2.swap(Arc::new(fault("3"))).unwrap();
    assert_eq!(s2.version(), "3");
}

#[test]
fn the_rollback_line_names_module_versions_and_reason() {
    let l = rollback_note("notices.", "1.3.0", "1.2.0", "2 traps in the window");
    assert_eq!(l, "modules: notices rolled back 1.3.0 -> 1.2.0: 2 traps in the window");
}
