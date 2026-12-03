// SPDX-License-Identifier: MPL-2.0
//! CM-A4 on the fake runtime: the journaled install and remove, undo on failure, and a crash at every journal step
//! undone (install) or finished (remove) at the next start. The same flows run against Docker in `docker_e2e.rs`.
use battalion_services::executor::{Engine, EngineSettings, InstallRequest, SignatureVerifier};
use battalion_services::planner::Target;
use battalion_services::resolver::MemoryCatalog;
use battalion_services::spec::binding_secret_key;
use battalion_services::state::StateStore;
use battalion_services::FakeRuntime;
use battalion_services_api::plan::{BindingAction, SecretAction, VolumeAction};
use battalion_services_api::runtime::{ContainerStatus, ExecResult, ImageRef, RuntimeErrorKind};
use battalion_services_api::{schemas, Refusal, ServiceManifest};
use serde_json::Value;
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

fn target() -> Target {
    Target { domain: Some("example.test".into()), reserve_mb: 0, edge_network: None }
}

fn fast() -> EngineSettings {
    EngineSettings { health_poll_ms: 1, health_grace_ms: 0, ..EngineSettings::default() }
}

fn engine<'a>(rt: &'a FakeRuntime, s: &'a StateStore) -> Engine<'a> {
    Engine::new(rt, s, target()).unwrap().with_settings(fast()).with_verifier(&ACCEPT)
}

fn store() -> (tempfile::TempDir, StateStore) {
    let dir = tempfile::tempdir().unwrap();
    let s = StateStore::open(dir.path().join("state")).unwrap();
    (dir, s)
}

fn catalog() -> MemoryCatalog {
    MemoryCatalog::new().with(fixture("postgres"))
}

fn no_asked() -> BTreeMap<(String, String), String> {
    BTreeMap::new()
}

/// Plan and install `m` (signing the plan as shown).
fn install(e: &Engine, m: &ServiceManifest) -> Result<battalion_services::InstallReport, Refusal> {
    let cat = catalog();
    let asked = no_asked();
    let req = InstallRequest { manifest: m, manifest_json: None, catalog: &cat, asked: &asked };
    let sha = e.plan_install(&req)?.sha256();
    e.install(&req, &sha, "device-1")
}

fn remove(e: &Engine, id: &str, delete_data: bool) -> Result<battalion_services::RemoveReport, Refusal> {
    let sha = e.plan_remove(id, delete_data)?.sha256();
    e.remove(id, delete_data, &sha, "device-1")
}

fn pending(s: &StateStore) -> usize {
    s.journal().unwrap().pending().unwrap().len()
}

/// The step names of the last transaction in the journal.
fn last_tx_steps(s: &StateStore) -> Vec<String> {
    let text = std::fs::read_to_string(s.root().join("journal.jsonl")).unwrap();
    let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let tx = lines.iter().rev().find(|l| l["kind"] == "begin").unwrap()["tx"].clone();
    lines.iter().filter(|l| l["kind"] == "step" && l["tx"] == tx).map(|l| l["step"].as_str().unwrap().to_string()).collect()
}

/// Nothing of starbase or postgres is left: no container, volume, state, secrets or binding; nothing pending.
fn assert_clean(rt: &FakeRuntime, s: &StateStore, why: &str) {
    assert!(rt.container_names().is_empty(), "{why}: containers {:?}", rt.container_names());
    assert!(rt.volume_names().is_empty(), "{why}: volumes {:?}", rt.volume_names());
    assert!(s.service_ids().unwrap().is_empty(), "{why}: services {:?}", s.service_ids().unwrap());
    assert!(s.bindings().unwrap().is_empty(), "{why}: bindings");
    assert!(s.secrets("postgres").unwrap().is_empty() && s.secrets("starbase").unwrap().is_empty(), "{why}: secrets");
    assert_eq!(pending(s), 0, "{why}: pending");
}

// ---- install ----

#[test]
fn install_starbase_brings_postgres_provisions_the_database_and_records_everything() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let e = engine(&rt, &s);
    let r = install(&e, &fixture("starbase")).unwrap();
    assert_eq!(r.installed.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["postgres", "starbase"]);

    for name in ["bos-postgres", "bos-starbase"] {
        assert_eq!(rt.container(name).unwrap().status, ContainerStatus::Running, "{name}");
    }
    assert!(!rt.container_names().iter().any(|n| n.contains("helper")), "the secrets helper is removed");
    assert_eq!(rt.volume_names(), ["bos-postgres-data", "bos-postgres-secrets", "bos-starbase-uploads"]);
    assert!(rt.has_network("bos-postgres") && rt.has_network("bos-edge"));

    // secrets: generated, the binding password lives in the provider's file
    let pg = s.secrets("postgres").unwrap();
    let pw = pg.get(&binding_secret_key("starbase", "db")).expect("binding password").clone();
    assert_eq!(pw.len(), 48, "24 bytes hex");
    assert_eq!(pg["superuser_password"].len(), 48);
    let sb = s.secrets("starbase").unwrap();
    assert_eq!(sb["admin_api_key"].len(), 64);

    // provisioning ran in postgres with the filled argv (no shell), before starbase was created
    let calls = rt.calls();
    let prov = calls.iter().position(|c| c.starts_with("exec bos-postgres psql") && c.contains("CREATE ROLE \"starbase\" LOGIN PASSWORD")).expect("provision");
    assert!(calls[prov].contains(&pw));
    assert!(calls.iter().any(|c| c.contains("CREATE DATABASE \"starbase\" OWNER \"starbase\"")));
    let created = calls.iter().position(|c| c == "create bos-starbase").unwrap();
    assert!(prov < created);

    // the container spec: placeholders filled, secrets in env, labels, networks, the secret file via the helper
    let c = rt.container("bos-starbase").unwrap().spec;
    assert_eq!(c.env["DATABASE_URL"], format!("postgres://starbase:{pw}@postgres:5432/starbase"));
    assert_eq!(c.env["STARBASE_PUBLIC_URL"], "https://starbase.example.test");
    assert_eq!(c.env["STARBASE_ADMIN_KEY"], sb["admin_api_key"]);
    assert_eq!(c.networks, ["bos-edge", "bos-postgres"]);
    assert_eq!(c.labels["org.battalionos.rid"], r.rid);
    assert!(c.read_only_root && c.healthcheck.is_some());
    let p = rt.container("bos-postgres").unwrap().spec;
    assert_eq!(p.networks, ["bos-postgres"]);
    assert_eq!(p.network_alias.as_deref(), Some("postgres"));
    assert!(p.volumes.iter().any(|v| v.volume == "bos-postgres-secrets" && v.target == "/run/secrets" && v.read_only));
    assert_eq!(p.healthcheck.as_ref().unwrap().test[0], "CMD");
    assert!(calls.iter().any(|c| c.starts_with("put_archive ") && c.ends_with("/run/secrets")));

    // state, bindings, route, audit, journal
    assert_eq!(s.service_ids().unwrap(), ["postgres", "starbase"]);
    assert_eq!(s.installed("starbase").unwrap().unwrap().container_id, r.installed[1].1);
    let b = s.bindings().unwrap();
    assert_eq!((b.len(), b[0].dependent.as_str(), b[0].provider.as_str(), b[0].capability.as_str()), (1, "starbase", "postgres", "database"));
    let caddy = std::fs::read_to_string(s.caddyfile_path()).unwrap();
    assert!(caddy.contains("starbase.example.test {\n\treverse_proxy bos-starbase:3000\n}"), "{caddy}");
    let audit = s.audit().unwrap();
    assert_eq!(audit.last().unwrap().outcome, "installed");
    assert!(s.audit_verify().unwrap().is_ok());
    assert_eq!(pending(&s), 0);
    // no secret value in the journal or the audit
    let journal = std::fs::read_to_string(s.root().join("journal.jsonl")).unwrap();
    let audit_text = std::fs::read_to_string(s.root().join("audit.jsonl")).unwrap();
    for v in [&pw, &sb["admin_api_key"], &pg["superuser_password"]] {
        assert!(!journal.contains(v.as_str()) && !audit_text.contains(v.as_str()));
    }
}

#[test]
fn a_changed_plan_or_a_second_install_is_refused() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let e = engine(&rt, &s);
    let m = fixture("starbase");
    let cat = catalog();
    let asked = no_asked();
    let req = InstallRequest { manifest: &m, manifest_json: None, catalog: &cat, asked: &asked };
    assert_eq!(e.install(&req, &"0".repeat(64), "d").unwrap_err(), Refusal::PlanChanged);
    assert!(rt.container_names().is_empty() && pending(&s) == 0);
    install(&e, &m).unwrap();
    assert_eq!(install(&e, &m).unwrap_err(), Refusal::AlreadyInstalled);
}

#[test]
fn a_cosign_key_nobody_can_check_is_refused_before_any_change() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let e = Engine::new(&rt, &s, target()).unwrap().with_settings(fast());
    assert_eq!(install(&e, &fixture("starbase")).unwrap_err(), Refusal::ImageSignature);
    assert_clean(&rt, &s, "no verifier");
    assert!(s.audit().unwrap().last().unwrap().outcome.starts_with("install-failed: verify:postgres"));
}

#[test]
fn failures_are_undone() {
    type Setup = fn(&FakeRuntime);
    let cases: Vec<(&str, Setup, Refusal)> = vec![
        ("pull", |rt| rt.fail_next("pull", RuntimeErrorKind::Registry), Refusal::Internal),
        ("digest", |rt| rt.serve_digest(&battalion_services::spec::image_ref(&fixture("starbase")), &format!("sha256:{}", "f".repeat(64))), Refusal::DigestMismatch),
        ("provision", |rt| rt.on_exec("psql", ExecResult { exit_code: 1, stdout: vec![], stderr: b"role exists".to_vec() }), Refusal::ProvisionFailed),
        ("start", |rt| rt.fail_next("start", RuntimeErrorKind::Other), Refusal::Internal),
        ("unhealthy", |rt| rt.healthy_on_start(false), Refusal::Unhealthy),
        ("create", |rt| rt.fail_next("create", RuntimeErrorKind::Conflict), Refusal::NameConflict),
    ];
    for (why, setup, want) in cases {
        let (_d, s) = store();
        let rt = FakeRuntime::with_memory(4096);
        setup(&rt);
        let mut m = fixture("starbase");
        // a short health budget for the unhealthy case
        m.health.start_period_ms = 0;
        m.health.retries = 0;
        m.health.interval_ms = 1;
        m.health.timeout_ms = 1;
        let mut pg = fixture("postgres");
        pg.health.start_period_ms = 0;
        pg.health.retries = 0;
        pg.health.interval_ms = 1;
        pg.health.timeout_ms = 1;
        let cat = MemoryCatalog::new().with(pg);
        let asked = no_asked();
        let e = engine(&rt, &s);
        let req = InstallRequest { manifest: &m, manifest_json: None, catalog: &cat, asked: &asked };
        let sha = e.plan_install(&req).unwrap().sha256();
        assert_eq!(e.install(&req, &sha, "d").unwrap_err(), want, "{why}");
        assert_clean(&rt, &s, why);
        let last = s.audit().unwrap().pop().unwrap();
        assert!(last.outcome.starts_with("install-failed: "), "{why}: {}", last.outcome);
        assert_eq!(last.refusal.as_deref(), Some(want.code()));
        // images stay pulled (cheap to keep)
        if why != "pull" && why != "digest" {
            assert!(rt.has_image(&battalion_services::spec::image_ref(&fixture("postgres"))), "{why}");
        }
    }
}

#[test]
fn undo_on_an_existing_provider_deprovisions_and_leaves_the_provider_alone() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let e = engine(&rt, &s);
    install(&e, &fixture("postgres")).unwrap();
    let before = rt.container("bos-postgres").unwrap();
    rt.fail_next("start", RuntimeErrorKind::Other);
    assert_eq!(install(&e, &fixture("starbase")).unwrap_err(), Refusal::Internal);
    let calls = rt.calls();
    assert!(calls.iter().any(|c| c.contains("DROP DATABASE IF EXISTS \"starbase\"")), "deprovisioned");
    assert!(calls.iter().any(|c| c.contains("DROP ROLE IF EXISTS \"starbase\"")));
    let after = rt.container("bos-postgres").unwrap();
    assert_eq!((after.id, after.status), (before.id, ContainerStatus::Running));
    assert_eq!(rt.container_names(), ["bos-postgres"]);
    assert_eq!(rt.volume_names(), ["bos-postgres-data", "bos-postgres-secrets"]);
    assert!(s.bindings().unwrap().is_empty());
    let pg = s.secrets("postgres").unwrap();
    assert!(pg.contains_key("superuser_password") && !pg.contains_key(&binding_secret_key("starbase", "db")));
    assert_eq!(s.service_ids().unwrap(), ["postgres"]);
}

// ---- remove ----

#[test]
fn remove_without_data_keeps_volumes_secrets_and_binding_and_a_reinstall_reuses_them() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let e = engine(&rt, &s);
    install(&e, &fixture("starbase")).unwrap();
    let key_before = s.secrets("starbase").unwrap()["admin_api_key"].clone();

    let plan = e.plan_remove("starbase", false).unwrap();
    assert!(plan.volumes.iter().all(|v| v.action == VolumeAction::Keep));
    assert!(plan.bindings.iter().all(|b| b.action == BindingAction::Keep));
    assert!(plan.warnings.is_empty());
    assert_eq!(e.remove("starbase", false, &"0".repeat(64), "d").unwrap_err(), Refusal::PlanChanged);
    remove(&e, "starbase", false).unwrap();

    assert_eq!(rt.container_names(), ["bos-postgres"]);
    assert!(rt.volume_names().contains(&"bos-starbase-uploads".to_string()));
    assert_eq!(s.service_ids().unwrap(), ["postgres"]);
    assert_eq!(s.bindings().unwrap().len(), 1);
    assert_eq!(s.secrets("starbase").unwrap()["admin_api_key"], key_before);
    assert!(!std::fs::read_to_string(s.caddyfile_path()).unwrap().contains("starbase"));
    assert_eq!(s.audit().unwrap().last().unwrap().outcome, "removed");
    assert!(!rt.calls().iter().any(|c| c.contains("DROP")), "no deprovision without deleteData");

    // reinstall: the binding and the secrets are kept, nothing provisioned again, the volume is found, not made
    let n_calls = rt.calls().len();
    let cat = catalog();
    let asked = no_asked();
    let m = fixture("starbase");
    let req = InstallRequest { manifest: &m, manifest_json: None, catalog: &cat, asked: &asked };
    let p = e.plan_install(&req).unwrap();
    assert!(p.bindings.iter().all(|b| b.action == BindingAction::Keep));
    assert!(p.secrets.iter().all(|x| x.action == SecretAction::Keep));
    e.install(&req, &p.sha256(), "d").unwrap();
    assert!(!rt.calls()[n_calls..].iter().any(|c| c.contains("CREATE ROLE")));
    assert_eq!(s.secrets("starbase").unwrap()["admin_api_key"], key_before);
    assert!(!last_tx_steps(&s).iter().any(|x| x.starts_with("made:")), "{:?}", last_tx_steps(&s));
}

#[test]
fn remove_with_data_deprovisions_and_deletes_and_a_provider_with_dependents_is_refused() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let e = engine(&rt, &s);
    install(&e, &fixture("starbase")).unwrap();
    assert_eq!(e.plan_remove("postgres", true).unwrap_err(), Refusal::HasDependents);
    assert_eq!(e.plan_remove("nope", true).unwrap_err(), Refusal::NotInstalled);

    let plan = e.plan_remove("starbase", true).unwrap();
    assert!(plan.volumes.iter().all(|v| v.action == VolumeAction::Delete));
    assert_eq!(plan.warnings[0].code, "delete-data");
    remove(&e, "starbase", true).unwrap();
    let calls = rt.calls();
    let drop = calls.iter().position(|c| c.contains("DROP DATABASE IF EXISTS \"starbase\"")).expect("deprovision");
    // CM-E2E-1: the dependent stops BEFORE its database is dropped (PostgreSQL refuses DROP DATABASE while the
    // service holds sessions; this test used to require the opposite order, which never works on a real provider).
    let stop = calls.iter().position(|c| c == "stop bos-starbase").unwrap();
    assert!(stop < drop, "the service stops before its bindings are deprovisioned: {calls:?}");
    assert_eq!(rt.volume_names(), ["bos-postgres-data", "bos-postgres-secrets"]);
    assert!(s.bindings().unwrap().is_empty());
    assert!(s.secrets("starbase").unwrap().is_empty());
    assert!(!s.secrets("postgres").unwrap().contains_key(&binding_secret_key("starbase", "db")));
    assert_eq!(s.audit().unwrap().last().unwrap().outcome, "removed-with-data");

    remove(&e, "postgres", true).unwrap();
    assert_clean(&rt, &s, "all removed");
}

#[test]
fn a_failed_deprovision_refuses_the_remove_and_leaves_the_service() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let e = engine(&rt, &s);
    install(&e, &fixture("starbase")).unwrap();
    rt.on_exec("psql", ExecResult { exit_code: 2, stdout: vec![], stderr: vec![] });
    assert_eq!(remove(&e, "starbase", true).unwrap_err(), Refusal::ProvisionFailed);
    assert_eq!(rt.container("bos-starbase").unwrap().status, ContainerStatus::Running, "started again after the failed deprovision");
    assert_eq!(s.installed("starbase").unwrap().unwrap().state, battalion_services_api::command::ServiceState::Running);
    assert_eq!(pending(&s), 0);
}

// ---- crashes ----

fn crash<T>(f: impl FnOnce() -> T) {
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    assert!(r.is_err(), "the crash point was not reached");
}

#[test]
fn a_crash_at_every_install_step_is_undone_at_the_next_start() {
    // The steps of a full install, from the journal.
    let steps = {
        let (_d, s) = store();
        let rt = FakeRuntime::with_memory(4096);
        install(&engine(&rt, &s), &fixture("starbase")).unwrap();
        last_tx_steps(&s)
    };
    for want in ["pull:postgres", "made:bos-postgres-data", "provision:starbase.db", "secret-files:postgres", "health:starbase", "route", "commit"] {
        assert!(steps.iter().any(|x| x == want), "{want} in {steps:?}");
    }
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    for step in &steps {
        let (_d, s) = store();
        let rt = FakeRuntime::with_memory(4096);
        crash(|| install(&engine(&rt, &s).kill_at(step), &fixture("starbase")));
        assert_eq!(pending(&s), 1, "{step}");
        let rec = engine(&rt, &s).recover().unwrap();
        assert_eq!((rec.len(), rec[0].outcome.as_str(), rec[0].last_step.as_deref()), (1, "install-undone", Some(step.as_str())), "{step}");
        assert_clean(&rt, &s, step);
        assert!(s.audit().unwrap().last().unwrap().outcome.starts_with("install-undone: "));
        // nothing is left in the way of the next try
        install(&engine(&rt, &s), &fixture("starbase")).unwrap_or_else(|r| panic!("{step}: reinstall {r:?}"));
    }
    std::panic::set_hook(prev_hook);
}

#[test]
fn a_crash_at_every_remove_step_is_finished_at_the_next_start() {
    let steps = {
        let (_d, s) = store();
        let rt = FakeRuntime::with_memory(4096);
        let e = engine(&rt, &s);
        install(&e, &fixture("starbase")).unwrap();
        remove(&e, "starbase", true).unwrap();
        last_tx_steps(&s)
    };
    assert_eq!(steps.first().map(String::as_str), Some("deprovision:starbase.db"));
    assert_eq!(steps.last().map(String::as_str), Some("forget:starbase"));
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    for step in &steps {
        let (_d, s) = store();
        let rt = FakeRuntime::with_memory(4096);
        install(&engine(&rt, &s), &fixture("starbase")).unwrap();
        crash(|| remove(&engine(&rt, &s).kill_at(step), "starbase", true));
        let rec = engine(&rt, &s).recover().unwrap();
        assert_eq!((rec.len(), rec[0].outcome.as_str()), (1, "remove-finished"), "{step}");
        assert_eq!(rt.container_names(), ["bos-postgres"], "{step}");
        assert_eq!(rt.volume_names(), ["bos-postgres-data", "bos-postgres-secrets"], "{step}");
        assert_eq!(s.service_ids().unwrap(), ["postgres"], "{step}");
        assert!(s.bindings().unwrap().is_empty() && s.secrets("starbase").unwrap().is_empty(), "{step}");
        assert_eq!(pending(&s), 0, "{step}");
        // the next write runs fine
        remove(&engine(&rt, &s), "postgres", true).unwrap();
        assert_clean(&rt, &s, step);
    }
    std::panic::set_hook(prev_hook);
}

#[test]
fn a_write_settles_an_open_transaction_first() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    crash(|| install(&engine(&rt, &s).kill_at("start:starbase"), &fixture("starbase")));
    std::panic::set_hook(prev_hook);
    // no explicit recover: the next install undoes the crashed one, then runs
    install(&engine(&rt, &s), &fixture("starbase")).unwrap();
    assert_eq!(pending(&s), 0);
    assert_eq!(rt.container_names().len(), 2);
    let outcomes: Vec<String> = s.audit().unwrap().into_iter().map(|a| a.outcome).collect();
    assert_eq!(outcomes, ["install-undone: start:starbase", "installed"]);
}

#[test]
fn settings_come_from_manager_json_with_defaults() {
    let mut m = serde_json::Map::new();
    m.insert("healthPollMs".into(), 250.into());
    m.insert("bindingPasswordBytes".into(), 4.into());
    m.insert("unknown".into(), "x".into());
    let st = EngineSettings::from_settings(&m);
    assert_eq!(st.health_poll_ms, 250);
    assert_eq!(st.binding_password_bytes, 16, "clamped to the secret minimum");
    assert_eq!(st.exec_timeout_ms, EngineSettings::default().exec_timeout_ms);
}
