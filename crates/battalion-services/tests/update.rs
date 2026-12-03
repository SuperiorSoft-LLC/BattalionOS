// SPDX-License-Identifier: MPL-2.0
//! CM-A5 on the fake runtime: recreate and parallel updates, automatic rollback, the stateSchema rule's refusals,
//! manual rollback, and a crash at every journal step settled at the next start. Snapshot and restore run against
//! Docker in `update_docker.rs`.
use battalion_services::executor::{Engine, EngineSettings, InstallRequest, SignatureVerifier, UpdateOutcome, UpdateRequest};
use battalion_services::planner::Target;
use battalion_services::resolver::MemoryCatalog;
use battalion_services::state::StateStore;
use battalion_services::FakeRuntime;
use battalion_services_api::plan::ContainerAction;
use battalion_services_api::runtime::{ContainerStatus, ImageRef, RuntimeErrorKind};
use battalion_services_api::{schemas, Refusal, ServiceManifest};
use serde_json::{json, Value};
use std::collections::BTreeMap;

struct AcceptAll;
impl SignatureVerifier for AcceptAll {
    fn verify(&self, _: &ImageRef, _: &str) -> Result<(), Refusal> {
        Ok(())
    }
}
static ACCEPT: AcceptAll = AcceptAll;

fn engine<'a>(rt: &'a FakeRuntime, s: &'a StateStore) -> Engine<'a> {
    Engine::new(rt, s, Target { domain: Some("example.test".into()), reserve_mb: 0, edge_network: None })
        .unwrap()
        .with_settings(EngineSettings { health_poll_ms: 1, health_grace_ms: 0, ..EngineSettings::default() })
        .with_verifier(&ACCEPT)
}

fn store() -> (tempfile::TempDir, StateStore) {
    let dir = tempfile::tempdir().unwrap();
    let s = StateStore::open(dir.path().join("state")).unwrap();
    (dir, s)
}

fn digest(c: char) -> String {
    format!("sha256:{}", c.to_string().repeat(64))
}

/// A stateless web service: no volumes, a route, a short settle.
fn web(version: &str, d: char, strategy: &str) -> Value {
    json!({
        "schema": 1, "id": "web", "name": "Web", "version": version,
        "image": { "ref": "example.test/web", "digest": digest(d), "platforms": ["linux/amd64", "linux/arm64"] },
        "ports": [ { "name": "http", "container": 8080, "expose": "proxy" } ],
        "secrets": [ { "name": "key", "generate": { "bytes": 16 }, "as": "env:WEB_KEY" } ],
        "health": { "http": { "port": "http", "path": "/", "expect": 200 }, "intervalMs": 1000, "timeoutMs": 1000, "retries": 1, "startPeriodMs": 0 },
        "resources": { "memoryMb": 256, "memoryMinMb": 128 },
        "web": { "port": "http", "path": "/", "domain": "auto" },
        "update": { "strategy": strategy, "settleMs": 5 }
    })
}

fn m(v: Value) -> ServiceManifest {
    ServiceManifest::from_value(v).unwrap()
}

fn fixture(name: &str) -> ServiceManifest {
    let (_, text) = schemas::fixtures::ALL.iter().find(|(n, _)| *n == name).unwrap();
    ServiceManifest::parse(text).unwrap()
}

fn install(e: &Engine, man: &ServiceManifest) {
    let cat = MemoryCatalog::new().with(fixture("postgres"));
    let asked = BTreeMap::new();
    let req = InstallRequest { manifest: man, manifest_json: None, catalog: &cat, asked: &asked };
    let sha = e.plan_install(&req).unwrap().sha256();
    e.install(&req, &sha, "device-1").unwrap();
}

fn update(e: &Engine, man: &ServiceManifest) -> Result<battalion_services::UpdateReport, Refusal> {
    let req = UpdateRequest { manifest: man, manifest_json: None, allow: Default::default() };
    let sha = e.plan_update(&req)?.sha256();
    e.update(&req, &sha, "device-1")
}

fn rollback(e: &Engine, id: &str) -> Result<battalion_services::RollbackReport, Refusal> {
    let sha = e.plan_rollback(id)?.sha256();
    e.rollback(id, &sha, "device-1")
}

fn pending(s: &StateStore) -> usize {
    s.journal().unwrap().pending().unwrap().len()
}

fn last_tx_steps(s: &StateStore) -> Vec<String> {
    let text = std::fs::read_to_string(s.root().join("journal.jsonl")).unwrap();
    let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let tx = lines.iter().rev().find(|l| l["kind"] == "begin").unwrap()["tx"].clone();
    lines.iter().filter(|l| l["kind"] == "step" && l["tx"] == tx).map(|l| l["step"].as_str().unwrap().to_string()).collect()
}

fn version_of(rt: &FakeRuntime, name: &str) -> Option<(String, ContainerStatus)> {
    rt.container(name).map(|c| (c.spec.labels["org.battalionos.version"].clone(), c.status))
}

fn caddyfile(s: &StateStore) -> String {
    std::fs::read_to_string(s.caddyfile_path()).unwrap_or_default()
}

fn outcomes(s: &StateStore) -> Vec<String> {
    s.audit().unwrap().into_iter().map(|l| format!("{} {} {}", l.actor, l.op, l.outcome)).collect()
}

/// v1 runs as bos-web, nothing else of web exists, the state says 1.0.0 and nothing is pending.
fn assert_v1(rt: &FakeRuntime, s: &StateStore, v1_cid: &str, why: &str) {
    assert_eq!(version_of(rt, "bos-web"), Some(("1.0.0".into(), ContainerStatus::Running)), "{why}");
    assert_eq!(rt.container("bos-web").unwrap().id, v1_cid, "{why}: the same container");
    assert!(rt.container("bos-web-next").is_none(), "{why}: {:?}", rt.container_names());
    let i = s.installed("web").unwrap().unwrap();
    assert_eq!((i.version.as_str(), i.container_id.as_str()), ("1.0.0", v1_cid), "{why}");
    assert_eq!(s.manifest("web").unwrap().unwrap().version, "1.0.0", "{why}");
    assert_eq!(pending(s), 0, "{why}");
}

// ---- recreate ----

#[test]
fn recreate_update_settles_records_previous_and_keeps_prev_stopped() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let e = engine(&rt, &s);
    install(&e, &m(web("1.0.0", 'a', "recreate")));
    let key = s.secrets("web").unwrap()["key"].clone();

    let req_m = m(web("1.1.0", 'b', "recreate"));
    let plan = e.plan_update(&UpdateRequest { manifest: &req_m, manifest_json: None, allow: Default::default() }).unwrap();
    assert_eq!(plan.op, "update");
    assert!(!plan.backup, "no backup volume, no backup");
    let acts: Vec<_> = plan.containers.iter().map(|c| (c.version.as_str(), c.action)).collect();
    assert_eq!(acts, [("1.0.0", ContainerAction::Rename), ("1.1.0", ContainerAction::Recreate)]);

    let r = update(&e, &req_m).unwrap();
    assert_eq!(r.outcome, UpdateOutcome::Updated);
    assert_eq!(version_of(&rt, "bos-web"), Some(("1.1.0".into(), ContainerStatus::Running)));
    assert_eq!(version_of(&rt, "bos-web-prev"), Some(("1.0.0".into(), ContainerStatus::Exited)));
    let i = s.installed("web").unwrap().unwrap();
    assert_eq!(i.version, "1.1.0");
    let p = i.previous.unwrap();
    assert_eq!((p.version.as_str(), p.image_digest.as_str(), p.backup_id), ("1.0.0", digest('a').as_str(), None));
    assert_eq!(s.previous_manifest("web").unwrap().unwrap().version, "1.0.0");
    assert_eq!(s.secrets("web").unwrap()["key"], key, "a kept secret stays");
    assert_eq!(rt.container("bos-web").unwrap().spec.env["WEB_KEY"], key);
    assert!(caddyfile(&s).contains("bos-web:8080"));
    assert!(outcomes(&s).last().unwrap().ends_with("update updated"));
    assert_eq!(pending(&s), 0);

    // A second update replaces the kept bos-web-prev.
    let r = update(&e, &m(web("1.2.0", 'c', "recreate"))).unwrap();
    assert_eq!(r.outcome, UpdateOutcome::Updated);
    assert_eq!(version_of(&rt, "bos-web-prev").unwrap().0, "1.1.0");
    assert_eq!(rt.container_names().len(), 2, "{:?}", rt.container_names());
}

#[test]
fn a_broken_next_version_rolls_back_on_its_own() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let e = engine(&rt, &s);
    install(&e, &m(web("1.0.0", 'a', "recreate")));
    let v1 = rt.container("bos-web").unwrap().id;

    let next = m(web("2.0.0", 'b', "recreate"));
    let req = UpdateRequest { manifest: &next, manifest_json: None, allow: Default::default() };
    let sha = e.plan_update(&req).unwrap().sha256();
    rt.fail_next("start", RuntimeErrorKind::Other); // the new container never runs
    let r = e.update(&req, &sha, "device-1").unwrap();
    assert_eq!(r.outcome, UpdateOutcome::RolledBack);
    assert_eq!(r.failed_step.as_deref(), Some("start:web"));
    assert_v1(&rt, &s, &v1, "rolled back");
    assert!(rt.container("bos-web-prev").is_none());
    assert_eq!(s.installed("web").unwrap().unwrap().state, battalion_services_api::command::ServiceState::Running);
    let o = outcomes(&s);
    assert!(o.iter().any(|l| l == "device-1 update update-failed: start:web"), "{o:?}");
    assert!(o.iter().any(|l| l == "engine health.rollback rolled-back"), "{o:?}");
}

#[test]
fn a_failed_pull_is_refused_with_nothing_changed() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let e = engine(&rt, &s);
    install(&e, &m(web("1.0.0", 'a', "recreate")));
    let v1 = rt.container("bos-web").unwrap().id;
    let next = m(web("2.0.0", 'b', "recreate"));
    rt.serve_digest(&battalion_services::spec::image_ref(&next), &digest('f'));
    assert_eq!(update(&e, &next), Err(Refusal::DigestMismatch));
    assert_v1(&rt, &s, &v1, "digest mismatch");
    assert!(!rt.calls().iter().any(|c| c.starts_with("stop ")), "the old version was never stopped");
}

// ---- parallel ----

#[test]
fn parallel_update_routes_to_next_then_swaps_names() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let e = engine(&rt, &s);
    install(&e, &m(web("1.0.0", 'a', "parallel")));
    let v1 = rt.container("bos-web").unwrap().id;

    let next = m(web("1.1.0", 'b', "parallel"));
    let plan = e.plan_update(&UpdateRequest { manifest: &next, manifest_json: None, allow: Default::default() }).unwrap();
    assert!(plan.containers.iter().any(|c| c.name == "bos-web-next" && c.action == ContainerAction::Create));
    assert_eq!(plan.fit.as_ref().unwrap().free_mb, 4096 - 128, "both versions at once");

    let r = update(&e, &next).unwrap();
    assert_eq!(r.outcome, UpdateOutcome::Updated);
    assert_eq!(version_of(&rt, "bos-web"), Some(("1.1.0".into(), ContainerStatus::Running)));
    assert_eq!(rt.container("bos-web-prev").unwrap().id, v1);
    assert_eq!(version_of(&rt, "bos-web-prev").unwrap().1, ContainerStatus::Exited);
    assert!(caddyfile(&s).contains("bos-web:8080") && !caddyfile(&s).contains("-next"));
    // The old one was stopped only after the new one settled behind the route.
    let steps = last_tx_steps(&s);
    let pos = |x: &str| steps.iter().position(|s| s == x).unwrap_or_else(|| panic!("{x} in {steps:?}"));
    assert!(pos("route") < pos("settle:web") && pos("settle:web") < pos("stop:web") && pos("stop:web") < pos("rename-next:web"));
}

#[test]
fn a_broken_parallel_version_never_touches_the_old_one() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let e = engine(&rt, &s);
    install(&e, &m(web("1.0.0", 'a', "parallel")));
    let v1 = rt.container("bos-web").unwrap().id;
    let next = m(web("2.0.0", 'b', "parallel"));
    let req = UpdateRequest { manifest: &next, manifest_json: None, allow: Default::default() };
    let sha = e.plan_update(&req).unwrap().sha256();
    rt.fail_next("start", RuntimeErrorKind::Other);
    assert_eq!(e.update(&req, &sha, "device-1").unwrap().outcome, UpdateOutcome::RolledBack);
    assert_v1(&rt, &s, &v1, "parallel rollback");
    assert!(!rt.calls().iter().any(|c| c.starts_with(&format!("stop {v1}"))), "the old one kept running");
}

#[test]
fn parallel_is_refused_across_a_schema_change_and_when_both_do_not_fit() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(300);
    let e = engine(&rt, &s);
    install(&e, &m(web("1.0.0", 'a', "parallel")));
    let mut bumped = web("2.0.0", 'b', "parallel");
    bumped["stateSchema"] = json!(2);
    assert_eq!(update(&e, &m(bumped)).map(|_| ()), Err(Refusal::ManifestInvalid));
    let mut big = web("2.0.0", 'b', "parallel");
    big["resources"] = json!({ "memoryMb": 256, "memoryMinMb": 256 });
    assert_eq!(update(&e, &m(big.clone())).map(|_| ()), Err(Refusal::DoesNotFit));
    // The same as a recreate fits: the old version's memory is freed first.
    big["update"]["strategy"] = json!("recreate");
    assert_eq!(update(&e, &m(big)).unwrap().outcome, UpdateOutcome::Updated);
}

// ---- the stateSchema rule and dependencies ----

#[test]
fn a_schema_bump_needs_a_snapshot_and_a_provider_update_respects_dependents() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let e = engine(&rt, &s);
    install(&e, &fixture("starbase")); // brings postgres 16

    // stateSchema up on a service with a backup volume, and no backups volume configured: refused.
    let mut sb: Value = serde_json::to_value(fixture("starbase")).unwrap();
    sb["version"] = json!("2.0.0");
    sb["stateSchema"] = json!(2);
    sb["image"]["digest"] = json!(digest('e'));
    assert_eq!(update(&e, &m(sb)).map(|_| ()), Err(Refusal::NoSnapshot));

    // postgres 18 is outside starbase's ">=16 <18".
    let mut pg: Value = serde_json::to_value(fixture("postgres")).unwrap();
    pg["version"] = json!("18.0.0");
    pg["image"]["digest"] = json!(digest('d'));
    assert_eq!(update(&e, &m(pg)).map(|_| ()), Err(Refusal::VersionOutOfRange));
    assert_eq!(update(&e, &fixture("starbase")).map(|_| ()), Err(Refusal::AlreadyInstalled));
    assert_eq!(update(&e, &m(web("1.0.0", 'a', "recreate"))).map(|_| ()), Err(Refusal::NotInstalled));
}

// ---- manual rollback ----

#[test]
fn manual_rollback_goes_back_to_previous_once() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let e = engine(&rt, &s);
    assert_eq!(rollback(&e, "web").map(|_| ()), Err(Refusal::NotInstalled));
    install(&e, &m(web("1.0.0", 'a', "recreate")));
    let v1 = rt.container("bos-web").unwrap().id;
    assert_eq!(rollback(&e, "web").map(|_| ()), Err(Refusal::NoPrevious));
    update(&e, &m(web("1.1.0", 'b', "recreate"))).unwrap();

    let plan = e.plan_rollback("web").unwrap();
    assert_eq!(plan.op, "rollback");
    assert!(!plan.backup);
    let r = rollback(&e, "web").unwrap();
    assert_eq!((r.restored, r.backup), (None, None));
    assert_v1(&rt, &s, &v1, "manual rollback");
    assert_eq!(rt.container_names(), ["bos-web"], "the newer container is removed");
    assert!(s.installed("web").unwrap().unwrap().previous.is_none());
    assert!(s.previous_manifest("web").unwrap().is_none());
    assert!(outcomes(&s).last().unwrap().ends_with("rollback rolled-back"));
    assert_eq!(rollback(&e, "web").map(|_| ()), Err(Refusal::NoPrevious));
}

#[test]
fn manual_rollback_is_refused_when_the_prev_container_is_gone() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let e = engine(&rt, &s);
    install(&e, &m(web("1.0.0", 'a', "recreate")));
    update(&e, &m(web("1.1.0", 'b', "recreate"))).unwrap();
    let prev = rt.container("bos-web-prev").unwrap().id;
    use battalion_services_api::ContainerRuntime;
    rt.remove(&prev).unwrap();
    assert_eq!(e.plan_rollback("web").map(|_| ()), Err(Refusal::NoPrevious));
}

// ---- crashes ----

fn quiet_crash_points() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = info.payload().downcast_ref::<String>().cloned().unwrap_or_default();
        if !msg.starts_with("crash point ") {
            prev(info);
        }
    }));
}

fn crash<T>(f: impl FnOnce() -> T) {
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    assert!(r.is_err(), "the crash point was not reached");
}

#[test]
fn a_crash_at_every_update_step_is_rolled_back_or_finished_at_the_next_start() {
    quiet_crash_points();
    for strategy in ["recreate", "parallel"] {
        // The step list of a clean run.
        let steps = {
            let (_d, s) = store();
            let rt = FakeRuntime::with_memory(4096);
            let e = engine(&rt, &s);
            install(&e, &m(web("1.0.0", 'a', strategy)));
            update(&e, &m(web("1.1.0", 'b', strategy))).unwrap();
            update(&e, &m(web("1.2.0", 'c', strategy))).unwrap(); // with a bos-web-prev to drop
            last_tx_steps(&s)
        };
        assert!(steps.contains(&"drop-prev".to_string()), "{steps:?}");
        for step in &steps {
            let (_d, s) = store();
            let rt = FakeRuntime::with_memory(4096);
            let e = engine(&rt, &s);
            install(&e, &m(web("1.0.0", 'a', strategy)));
            update(&e, &m(web("1.1.0", 'b', strategy))).unwrap();
            let v11 = rt.container("bos-web").unwrap().id;
            crash(|| update(&engine(&rt, &s).kill_at(step), &m(web("1.2.0", 'c', strategy))));
            assert_eq!(pending(&s), 1, "{strategy} {step}");
            let rec = engine(&rt, &s).recover().unwrap_or_else(|r| panic!("{strategy} {step}: {r:?}"));
            let finished = step == "record:web" || step == "commit";
            assert_eq!(rec[0].outcome, if finished { "update-finished" } else { "update-rolled-back" }, "{strategy} {step}");
            assert_eq!(pending(&s), 0, "{strategy} {step}");
            let want = if finished { "1.2.0" } else { "1.1.0" };
            assert_eq!(version_of(&rt, "bos-web"), Some((want.into(), ContainerStatus::Running)), "{strategy} {step}");
            let i = s.installed("web").unwrap().unwrap();
            assert_eq!(i.version, want, "{strategy} {step}");
            assert_eq!(rt.container(&i.container_id).unwrap().spec.name, "bos-web", "{strategy} {step}");
            if !finished {
                assert_eq!(i.container_id, v11, "{strategy} {step}");
            }
            assert!(rt.container("bos-web-next").is_none(), "{strategy} {step}: {:?}", rt.container_names());
            assert!(rt.container_names().len() <= 2, "{strategy} {step}: {:?}", rt.container_names());
            assert!(s.audit_verify().unwrap().is_ok());
        }
    }
}

#[test]
fn a_crash_at_every_manual_rollback_step_is_finished_at_the_next_start() {
    quiet_crash_points();
    let steps = {
        let (_d, s) = store();
        let rt = FakeRuntime::with_memory(4096);
        let e = engine(&rt, &s);
        install(&e, &m(web("1.0.0", 'a', "recreate")));
        update(&e, &m(web("1.1.0", 'b', "recreate"))).unwrap();
        rollback(&e, "web").unwrap();
        last_tx_steps(&s)
    };
    for step in &steps {
        let (_d, s) = store();
        let rt = FakeRuntime::with_memory(4096);
        let e = engine(&rt, &s);
        install(&e, &m(web("1.0.0", 'a', "recreate")));
        let v1 = rt.container("bos-web").unwrap().id;
        update(&e, &m(web("1.1.0", 'b', "recreate"))).unwrap();
        crash(|| rollback(&engine(&rt, &s).kill_at(step), "web"));
        let rec = engine(&rt, &s).recover().unwrap_or_else(|r| panic!("{step}: {r:?}"));
        assert_eq!(rec[0].outcome, "rollback-finished", "{step}");
        assert_v1(&rt, &s, &v1, step);
        assert_eq!(rt.container_names(), ["bos-web"], "{step}");
        assert!(s.installed("web").unwrap().unwrap().previous.is_none(), "{step}");
    }
}
