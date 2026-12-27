// SPDX-License-Identifier: MPL-2.0
//! MOD-SCHEDULE-1: the schedule module as a real wasm file (built from `modules/schedule`) behind the same slot as the compiled-in
//! one, driven through the host's `Schedules` (the real timer's calls): a wake fires through wasm, a swap built-in <-> wasm <-> wasm
//! loses and doubles no wake, the wakes survive a restart while wasm serves, and a bad version rolls back with them.
#![cfg(feature = "wasm")]

use battalion_host::modules::wasm::WasmModuleImpl;
use battalion_host::modules::{schedule_slot, ModuleSettings, Slot};
use battalion_host::schedule::{ScheduleSettings, Schedules};
use battalion_host::Paths;
use std::path::Path;
use std::sync::Arc;

const MIN: u64 = 60_000;

fn build(feature: &str, out: &Path) -> Vec<u8> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../modules/schedule");
    let dir = out.join(if feature.is_empty() { "v1" } else { feature });
    let mut cmd = std::process::Command::new("cargo");
    cmd.current_dir(&src).env("CARGO_TARGET_DIR", &dir).args(["build", "--release", "--target", "wasm32-unknown-unknown", "--quiet"]);
    if !feature.is_empty() {
        cmd.args(["--features", feature]);
    }
    assert!(cmd.status().expect("cargo runs").success(), "build {feature}");
    std::fs::read(dir.join("wasm32-unknown-unknown/release/bos_module_schedule.wasm")).unwrap()
}
fn wasm(version: &str, bytes: &[u8], s: &ModuleSettings) -> Arc<WasmModuleImpl> {
    Arc::new(WasmModuleImpl::new(version, bytes, s).expect("the wasm loads"))
}
fn sched(slot: Arc<Slot>) -> Arc<Schedules> {
    Schedules::new(slot, ScheduleSettings { min_minutes: 1, ..ScheduleSettings::default() })
}
fn names(v: Vec<(String, String)>) -> Vec<String> {
    let mut n: Vec<String> = v.into_iter().map(|(a, n)| format!("{a}/{n}")).collect();
    n.sort();
    n
}

#[test]
fn wasm_fires_swaps_without_loss_or_double_restarts_and_rolls_back() {
    let out = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::new(home.path().join("home"));
    paths.ensure().unwrap();
    let settings = ModuleSettings { state_write_ms: 0, max_errors: 2, ..ModuleSettings::default() };
    let (v1, v2, bad) = (build("", out.path()), build("v2", out.path()), build("bad", out.path()));

    let slot = schedule_slot(&paths);
    let s = sched(slot.clone());
    let t0 = 20_000_000;
    s.every_at("aa", "one", 2, t0).unwrap();
    s.every_at("aa", "two", 7, t0).unwrap();
    s.every_at("bb", "one", 3, t0).unwrap();

    // built-in 1.0.0 -> wasm 1.1.0: served by wasm, every wake came along; one fires through wasm
    slot.swap(wasm("1.1.0", &v1, &settings)).unwrap();
    assert_eq!(slot.version(), "1.1.0");
    assert_eq!(names(s.take_due(t0 + 2 * MIN).unwrap()), ["aa/one"], "a wake fires through the wasm module");
    assert!(s.take_due(t0 + 2 * MIN).unwrap().is_empty(), "not doubled");

    // wasm 1.1.0 -> wasm 1.2.0 (new code): still every wake, none lost, none doubled
    slot.swap(wasm("1.2.0", &v2, &settings)).unwrap();
    assert!(s.take_due(t0 + 2 * MIN).unwrap().is_empty(), "the swap did not fire it again");
    assert_eq!(s.list_at("aa", t0 + 2 * MIN).len(), 2);
    assert_eq!(names(s.take_due(t0 + 3 * MIN).unwrap()), ["bb/one"], "not lost");

    // a restart while the wasm serves: a fresh slot (the built-in) reads the persisted wakes; a missed one is one wake
    slot.flush();
    let again = sched(schedule_slot(&paths));
    assert_eq!(again.list_at("aa", t0 + 3 * MIN).len(), 2);
    assert_eq!(names(again.take_due(t0 + 7 * MIN).unwrap()), ["aa/one", "aa/two", "bb/one"]);
    assert!(again.take_due(t0 + 7 * MIN).unwrap().is_empty());
    drop(again);

    // a bad wasm: healthy at the swap, traps on its calls -> back to 1.2.0 with the wakes, never tried again
    let st = Slot::new("schedule.", Some("schedule"), wasm("1.2.0", &v2, &settings), settings.clone()).unwrap();
    st.persist(paths.module_state("schedule"));
    let s = sched(st.clone());
    st.swap(wasm("1.3.0", &bad, &settings)).unwrap();
    assert_eq!(st.version(), "1.3.0");
    for _ in 0..2 {
        assert!(s.take_due(t0 + 20 * MIN).is_err(), "the bad version traps");
    }
    assert_eq!(st.version(), "1.2.0", "rolled back");
    assert!(!names(s.take_due(t0 + 20 * MIN).unwrap()).is_empty(), "the wakes are still there after the rollback, delivered once");
    assert!(st.swap(wasm("1.3.0", &bad, &settings)).is_err(), "a rolled-back version is not retried");
}
