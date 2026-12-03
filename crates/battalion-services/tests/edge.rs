// SPDX-License-Identifier: MPL-2.0
//! CM-B6 on the fake runtime: the edge's put, validate, reload and read-back, the `edgeTls` setting, and an edge that
//! refuses the new routes (`edge-reload`, the install undone). Against Docker and a real Caddy: `docker_b6.rs`.
use battalion_services::executor::{Engine, EngineSettings, InstallRequest, SignatureVerifier};
use battalion_services::planner::Target;
use battalion_services::resolver::MemoryCatalog;
use battalion_services::state::StateStore;
use battalion_services::FakeRuntime;
use battalion_services_api::runtime::{ExecResult, ImageRef};
use battalion_services_api::{schemas, Refusal, ServiceManifest};
use std::collections::BTreeMap;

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

fn engine<'a>(rt: &'a FakeRuntime, s: &'a StateStore) -> Engine<'a> {
    let settings = EngineSettings { health_poll_ms: 1, health_grace_ms: 0, ..EngineSettings::from_settings(&s.manager().unwrap().settings) };
    Engine::new(rt, s, Target { domain: Some("example.test".into()), reserve_mb: 0, edge_network: None }).unwrap().with_settings(settings).with_verifier(&ACCEPT)
}

fn install(e: &Engine, m: &ServiceManifest) -> Result<battalion_services::InstallReport, Refusal> {
    let cat = MemoryCatalog::new().with(fixture("postgres"));
    let asked = BTreeMap::new();
    let req = InstallRequest { manifest: m, manifest_json: None, catalog: &cat, asked: &asked };
    let sha = e.plan_install(&req)?.sha256();
    e.install(&req, &sha, "device-1")
}

fn ok(stdout: &str) -> ExecResult {
    ExecResult { exit_code: 0, stdout: stdout.as_bytes().to_vec(), stderr: vec![] }
}

const LOADED_STARBASE: &str = r#"{"apps":{"http":{"servers":{"srv0":{"routes":[{"match":[{"host":["starbase.example.test"]}]}]}}}}}"#;

/// The edge calls after `from`, in order, as "verb args" lines.
fn edge_calls(rt: &FakeRuntime, from: usize) -> Vec<String> {
    rt.calls()[from..].iter().filter(|c| c.contains("bos-caddy") && (c.starts_with("exec") || c.starts_with("put_archive"))).cloned().collect()
}

#[test]
fn an_edge_installed_after_a_web_service_loads_its_route_with_internal_tls() {
    let dir = tempfile::tempdir().unwrap();
    let s = StateStore::open(dir.path().join("state")).unwrap();
    let mut settings = serde_json::Map::new();
    settings.insert("edgeTls".into(), "internal".into());
    s.set_settings(settings).unwrap();
    let rt = FakeRuntime::with_memory(4096);
    install(&engine(&rt, &s), &fixture("starbase")).unwrap();
    let file = std::fs::read_to_string(s.caddyfile_path()).unwrap();
    assert!(file.contains("starbase.example.test {\n\ttls internal\n\treverse_proxy bos-starbase:3000\n}"), "{file}");

    rt.on_exec("wget", ok(LOADED_STARBASE));
    let from = rt.calls().len();
    install(&engine(&rt, &s), &fixture("caddy")).unwrap();
    let calls = edge_calls(&rt, from);
    let order: Vec<&str> = calls.iter().map(|c| c.split(' ').take(3).collect::<Vec<_>>()).map(|v| if v[0] == "exec" { v[2] } else { v[0] }).collect();
    assert_eq!(order, ["put_archive", "caddy", "put_archive", "caddy", "wget"], "{calls:#?}");
    assert!(calls[1].contains("caddy validate --config /etc/caddy/Caddyfile.next"), "{}", calls[1]);
    assert!(calls[3].contains("caddy reload --config /etc/caddy/Caddyfile"), "{}", calls[3]);
    let c = rt.container("bos-caddy").unwrap();
    assert_eq!(c.archives.len(), 2);
    assert!(c.archives.iter().all(|(p, _)| p == "/etc/caddy"));
}

#[test]
fn a_reload_that_does_not_load_the_route_is_refused_and_undone() {
    let dir = tempfile::tempdir().unwrap();
    let s = StateStore::open(dir.path().join("state")).unwrap();
    let rt = FakeRuntime::with_memory(4096);
    rt.on_exec("wget", ok(r#"{"admin":{}}"#));
    install(&engine(&rt, &s), &fixture("caddy")).unwrap();

    // Caddy answers the reload but still serves no site: the read-back catches it.
    assert_eq!(install(&engine(&rt, &s), &fixture("starbase")).unwrap_err(), Refusal::EdgeReload);
    assert_eq!(s.service_ids().unwrap(), ["caddy".to_string()]);
    assert_eq!(rt.container_names(), ["bos-caddy".to_string()]);
    assert_eq!(s.journal().unwrap().pending().unwrap().len(), 0);
    assert!(!std::fs::read_to_string(s.caddyfile_path()).unwrap().contains("starbase"));

    // A Caddyfile that does not validate never reaches the live file or a reload.
    rt.on_exec("caddy", ExecResult { exit_code: 1, stdout: vec![], stderr: b"adapt: bad".to_vec() });
    let from = rt.calls().len();
    assert_eq!(install(&engine(&rt, &s), &fixture("starbase")).unwrap_err(), Refusal::EdgeReload);
    assert!(!edge_calls(&rt, from).iter().any(|c| c.contains("caddy reload")), "{:#?}", edge_calls(&rt, from));
    assert_eq!(rt.container_names(), ["bos-caddy".to_string()]);
    assert_eq!(s.journal().unwrap().pending().unwrap().len(), 0);
    let audit = s.audit().unwrap();
    assert!(audit.iter().any(|l| l.outcome == "undo-incomplete: route"));
    assert!(audit.iter().any(|l| l.outcome.starts_with("install-failed: route") && l.refusal.as_deref() == Some("edge-reload")));
}

/// CM-E2E-1 (found on the simulated server): the Caddyfile lives in the edge's container, so an updated edge started
/// with no routes and every site went dark. An edge update, and an edge rollback, put today's routes into the edge that
/// serves afterwards.
#[test]
fn an_edge_update_and_its_rollback_keep_every_route() {
    use battalion_services::executor::UpdateRequest;
    let dir = tempfile::tempdir().unwrap();
    let s = StateStore::open(dir.path().join("state")).unwrap();
    let rt = FakeRuntime::with_memory(4096);
    rt.on_exec("wget", ok(LOADED_STARBASE));
    install(&engine(&rt, &s), &fixture("starbase")).unwrap();
    install(&engine(&rt, &s), &fixture("caddy")).unwrap();
    let has_route = |why: &str| {
        let c = rt.container("bos-caddy").unwrap_or_else(|| panic!("{why}: no bos-caddy"));
        assert!(c.archives.iter().any(|(p, body)| p == "/etc/caddy" && String::from_utf8_lossy(body).contains("starbase.example.test")), "{why}: the serving edge holds no starbase route");
    };
    has_route("installed");

    let mut v2 = serde_json::to_value(fixture("caddy")).unwrap();
    v2["version"] = "2.9.2".into();
    v2["image"]["digest"] = format!("sha256:{}", "e".repeat(64)).into();
    v2["update"]["settleMs"] = 0.into();
    let v2 = ServiceManifest::from_value(v2).unwrap();
    let e = engine(&rt, &s);
    let req = UpdateRequest { manifest: &v2, manifest_json: None, allow: Default::default() };
    let sha = e.plan_update(&req).unwrap().sha256();
    let r = e.update(&req, &sha, "device-1").unwrap();
    assert_eq!(r.outcome, battalion_services::UpdateOutcome::Updated, "{r:?}");
    assert_eq!(rt.container("bos-caddy").unwrap().spec.image.digest, v2.image.digest, "the new edge serves");
    has_route("after the update");

    let sha = e.plan_rollback("caddy").unwrap().sha256();
    e.rollback("caddy", &sha, "device-1").unwrap();
    has_route("after the rollback");
}
