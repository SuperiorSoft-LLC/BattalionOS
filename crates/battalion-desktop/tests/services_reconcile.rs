// SPDX-License-Identifier: MPL-2.0
//! CM-A7: the embedded engine's reconcile at start (CLOUD-MANAGER.md 1.1), on the engine's fake runtime. Containers run under
//! Docker's restart policy while BattalionOS is closed, so at the next start the host must (1) settle a transaction a crash
//! left open, (2) record what each service's container really is, and (3) report containers with its labels that no state
//! names, without removing them. Then the page calls answer from that state, and Docker being down is a normal answer.
#![cfg(not(target_os = "android"))]

use battalion_desktop::services_host::{Events, LocalServices};
use battalion_services::executor::{Engine, EngineSettings, InstallRequest, SignatureVerifier};
use battalion_services::planner::Target;
use battalion_services::resolver::MemoryCatalog;
use battalion_services::FakeRuntime;
use battalion_services_api::command::ServiceState;
use battalion_services_api::names;
use battalion_services_api::runtime::{ContainerStatus, ImageRef};
use battalion_services_api::{schemas, ContainerRuntime, Refusal, ServiceManifest};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

fn fixture(name: &str) -> ServiceManifest {
    let (_, text) = schemas::fixtures::ALL.iter().find(|(n, _)| *n == name).unwrap();
    ServiceManifest::parse(text).unwrap()
}

struct AcceptAll;
impl SignatureVerifier for AcceptAll {
    fn verify(&self, _: &ImageRef, _: &str) -> Result<(), Refusal> {
        Ok(())
    }
}
static ACCEPT: AcceptAll = AcceptAll;

fn engine<'a>(rt: &'a FakeRuntime, svc: &'a LocalServices) -> Engine<'a> {
    Engine::new(rt, svc.state(), Target { domain: Some("localhost".into()), reserve_mb: 0, edge_network: None })
        .unwrap()
        .with_settings(EngineSettings { health_poll_ms: 1, health_grace_ms: 0, ..EngineSettings::default() })
        .with_verifier(&ACCEPT)
}

fn install(e: &Engine, m: &ServiceManifest) -> Result<battalion_services::InstallReport, Refusal> {
    let cat = MemoryCatalog::new().with(fixture("postgres"));
    let asked = BTreeMap::new();
    let req = InstallRequest { manifest: m, manifest_json: None, catalog: &cat, asked: &asked };
    let sha = e.plan_install(&req)?.sha256();
    e.install(&req, &sha, "test")
}

#[derive(Default)]
struct Recorder(Mutex<Vec<(String, Value)>>);
impl Events for Recorder {
    fn emit(&self, host_event: &str, payload: Value) {
        self.0.lock().unwrap().push((host_event.to_string(), payload));
    }
}

/// A host over a fake runtime that can be switched off (Docker Desktop not running).
fn host(rt: Arc<FakeRuntime>, down: Arc<AtomicBool>) -> (tempfile::TempDir, Arc<LocalServices>) {
    let home = tempfile::tempdir().unwrap();
    let svc = LocalServices::open(
        home.path(),
        Box::new(move || if down.load(Ordering::SeqCst) { Err("no pipe".into()) } else { Ok(rt.clone() as Arc<dyn ContainerRuntime>) }),
    )
    .unwrap();
    (home, svc)
}

#[test]
fn reconcile_settles_a_crash_records_real_states_and_reports_orphans() {
    let rt = Arc::new(FakeRuntime::with_memory(8192));
    let down = Arc::new(AtomicBool::new(false));
    let (_home, svc) = host(rt.clone(), down.clone());
    let events = Arc::new(Recorder::default());
    svc.set_events(events.clone());

    // BattalionOS ran: postgres installed and running.
    install(&engine(&rt, &svc), &fixture("postgres")).unwrap();
    assert_eq!(svc.state().installed("postgres").unwrap().unwrap().state, ServiceState::Running);

    // It died mid-install of starbase (the process ended right after `create:starbase` was journaled)...
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| install(&engine(&rt, &svc).kill_at("create:starbase"), &fixture("starbase"))));
    assert!(crashed.is_err(), "the crash point was reached: {:?}", crashed.as_ref().ok());
    assert_eq!(svc.state().journal().unwrap().pending().unwrap().len(), 1, "a transaction is left open");

    // ...and while it was closed, postgres stopped (Docker Desktop restarted, say) and something with our labels appeared.
    let pg = svc.state().installed("postgres").unwrap().unwrap().container_id;
    rt.stop(&pg, 0).unwrap();
    let instance = svc.state().instance_id().unwrap();
    rt.add_foreign("bos-ghost", names::labels(&instance, "ghost", "1.0.0", "r-old"), ContainerStatus::Running);
    // A container of ANOTHER engine (another instance id) is not ours to report.
    rt.add_foreign("bos-other", names::labels("someone-else", "other", "1.0.0", "r"), ContainerStatus::Running);

    // Next start.
    let r = svc.reconcile().unwrap();
    assert_eq!(r.recovered, vec![("starbase".to_string(), "install-undone".to_string())], "{r:?}");
    assert_eq!(svc.state().journal().unwrap().pending().unwrap().len(), 0, "nothing left open");
    assert!(svc.state().installed("starbase").unwrap().is_none(), "the half install is undone");
    assert!(rt.container("bos-starbase").is_none(), "its container is gone");
    assert_eq!(r.updated, vec![("postgres".to_string(), "running".to_string(), "stopped".to_string())]);
    assert_eq!(svc.state().installed("postgres").unwrap().unwrap().state, ServiceState::Stopped, "recorded");
    assert_eq!(r.orphans, vec!["bos-ghost".to_string()], "reported");
    assert!(rt.container("bos-ghost").is_some(), "an orphan is never removed");
    assert!(events.0.lock().unwrap().iter().any(|(e, p)| e == "os://services-changed" && p["target"] == "this-pc"), "the page is told");

    // A second reconcile finds nothing to do.
    let again = svc.reconcile().unwrap();
    assert!(again.recovered.is_empty() && again.updated.is_empty(), "{again:?}");

    // The audit tells what recovery did, and the page sees the real state.
    let audit = svc.audit("this-pc").unwrap();
    assert_eq!(audit["chain"]["ok"], true);
    assert!(audit["entries"].as_array().unwrap().iter().any(|e| e["op"] == "install" && e["subject"] == "starbase" && e["actor"] == "engine"));
    let list = svc.list("this-pc").unwrap();
    let pg_view = list.as_array().unwrap().iter().find(|s| s["id"] == "postgres").unwrap();
    assert_eq!(pg_view["state"], "stopped");
    assert_eq!(pg_view["name"], fixture("postgres").name);

    // Start it again from the page: running, audited.
    svc.power("this-pc", "postgres", "start").unwrap();
    assert_eq!(svc.state().installed("postgres").unwrap().unwrap().state, ServiceState::Running);
    assert_eq!(rt.container(&pg).unwrap().status, ContainerStatus::Running);

    // Docker Desktop stops: This PC is listed, not reachable, with its one sentence; reads refuse with runtime-down.
    down.store(true, Ordering::SeqCst);
    rt.set_unavailable(true);
    let t = svc.targets();
    let local = &t.as_array().unwrap()[0];
    assert_eq!((local["id"].as_str(), local["kind"].as_str(), local["reachable"].as_bool()), (Some("this-pc"), Some("local"), Some(false)));
    assert!(local["reason"].as_str().unwrap().starts_with("Docker Desktop is not"), "{local}");
    assert!(svc.list("this-pc").unwrap_err().starts_with("runtime-down:"));
    assert!(svc.reconcile().unwrap_err().starts_with("runtime-down:"), "reconcile waits for Docker");
}

#[test]
fn page_calls_on_this_pc_and_refusals() {
    let rt = Arc::new(FakeRuntime::with_memory(4096));
    let (_home, svc) = host(rt.clone(), Arc::new(AtomicBool::new(false)));
    let t = svc.targets();
    let local = &t.as_array().unwrap()[0];
    assert_eq!(local["reachable"], true);
    assert!(local["runtime"]["memoryMb"].as_u64().unwrap() > 0);
    assert_eq!(svc.list("this-pc").unwrap(), json!([]));
    assert_eq!(svc.catalog("this-pc").unwrap(), json!({"sources": [], "entries": [], "rejected": []}));
    assert!(svc.list("home-server").unwrap_err().starts_with("not_available:"), "servers are phase B");
    assert!(svc.plan(&json!({"target": "this-pc", "op": "update", "service": "absent"})).unwrap_err().starts_with("not-installed:"), "CM-A7b: update is served");
    assert!(svc.plan(&json!({"target": "this-pc", "op": "update", "service": "x"})).unwrap_err().starts_with("bad-request:"));
    assert!(svc.plan(&json!({"target": "this-pc", "op": "install", "service": "starbase"})).unwrap_err().starts_with("not-in-catalog:"), "not in a catalog");
    assert!(svc.catalog_add("https://example.test/catalog.json", false).unwrap_err().starts_with("catalog-source-down:"), "CM-A7b: https sources are read; this one does not answer");
    assert!(svc.power("this-pc", "nothing", "start").unwrap_err().starts_with("unknown-service:"));
}
