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
    Caller { id: "t".into(), permissions: vec![] }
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

fn tmp(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("bos-modstate-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}
fn persisted(path: &std::path::Path) -> Arc<Slot> {
    let s = slot(Arc::new(Notices::new("1.0.0")), ModuleSettings { state_write_ms: 0, ..quick() });
    s.persist(path.to_path_buf());
    s
}

/// OS-MODULES-3: a restart (the slot is dropped, a fresh one made on the same file) finds the notices again.
#[test]
fn state_is_reloaded_after_a_restart() {
    let f = tmp("restart").join("notices").join("state.bin");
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
    let f = tmp("swap").join("notices").join("state.bin");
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
    let f = tmp("debounce").join("notices").join("state.bin");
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
    let f = tmp("cap").join("notices").join("state.bin");
    let s = slot(Arc::new(Notices::new("1.0.0")), ModuleSettings { state_write_ms: 0, state_max_bytes: 10, ..quick() });
    s.persist(f.clone());
    s.call(&caller(), "notices.post", &json!({"title": "far too long for ten bytes"})).unwrap();
    drop(s);
    assert!(!f.exists());
}
