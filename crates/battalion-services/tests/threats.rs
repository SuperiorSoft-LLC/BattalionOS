// SPDX-License-Identifier: MPL-2.0
//! Threat-model rows with code in the engine (design `CLOUD-MANAGER.md` section 10; CM-SEC3), on the fake runtime:
//!
//! - **T15** the edge: one Caddy site block (one certificate) per service host, and no manifest value or target
//!   setting can write a directive or a site block of its own into the Caddyfile (the `web.path` injection).
//! - **T16** data loss on a failed update: a schema bump with no snapshot is refused before anything stops, a broken
//!   new version rolls back onto the old container with every volume kept.
//! - **T5 on update**: an update whose manifest names a cosign key never runs unverified, and a pulled digest that
//!   differs is refused with the old version untouched.
use battalion_services::executor::{Engine, EngineSettings, InstallRequest, SignatureVerifier, UpdateOutcome, UpdateRequest};
use battalion_services::planner::Target;
use battalion_services::resolver::MemoryCatalog;
use battalion_services::state::StateStore;
use battalion_services::FakeRuntime;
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

fn target(domain: &str) -> Target {
    Target { domain: Some(domain.into()), ..Default::default() }
}

fn settings() -> EngineSettings {
    EngineSettings { health_poll_ms: 1, health_grace_ms: 0, ..EngineSettings::default() }
}

fn engine<'a>(rt: &'a FakeRuntime, s: &'a StateStore) -> Engine<'a> {
    Engine::new(rt, s, target("example.test")).unwrap().with_settings(settings()).with_verifier(&ACCEPT)
}

fn store() -> (tempfile::TempDir, StateStore) {
    let dir = tempfile::tempdir().unwrap();
    let s = StateStore::open(dir.path().join("state")).unwrap();
    (dir, s)
}

fn digest(c: char) -> String {
    format!("sha256:{}", c.to_string().repeat(64))
}

fn fixture(name: &str) -> ServiceManifest {
    let (_, text) = schemas::fixtures::ALL.iter().find(|(n, _)| *n == name).unwrap();
    ServiceManifest::parse(text).unwrap()
}

/// A stateless web service with a route.
fn web(id: &str, version: &str, d: char, path: &str) -> Value {
    json!({
        "schema": 1, "id": id, "name": "Web", "version": version,
        "image": { "ref": format!("example.test/{id}"), "digest": digest(d), "platforms": ["linux/amd64", "linux/arm64"] },
        "ports": [ { "name": "http", "container": 8080, "expose": "proxy" } ],
        "health": { "http": { "port": "http", "path": "/", "expect": 200 }, "intervalMs": 1000, "timeoutMs": 1000, "retries": 1, "startPeriodMs": 0 },
        "resources": { "memoryMb": 256, "memoryMinMb": 128 },
        "web": { "port": "http", "path": path, "domain": "auto" },
        "update": { "strategy": "recreate", "settleMs": 5 }
    })
}

fn install(e: &Engine, man: &ServiceManifest) -> Result<(), Refusal> {
    let cat = MemoryCatalog::new().with(fixture("postgres"));
    let asked = BTreeMap::new();
    let req = InstallRequest { manifest: man, manifest_json: None, catalog: &cat, asked: &asked };
    let sha = e.plan_install(&req)?.sha256();
    e.install(&req, &sha, "device-1").map(|_| ())
}

fn update(e: &Engine, man: &ServiceManifest) -> Result<battalion_services::UpdateReport, Refusal> {
    let req = UpdateRequest { manifest: man, manifest_json: None };
    let sha = e.plan_update(&req)?.sha256();
    e.update(&req, &sha, "device-1")
}

fn caddyfile(s: &StateStore) -> String {
    std::fs::read_to_string(s.caddyfile_path()).unwrap_or_default()
}

// ---- T15 ----

#[test]
fn t15_a_web_path_that_would_write_its_own_caddy_directives_is_refused() {
    let evil = [
        // Close the route's site block and open a file server on the edge's data (the TLS keys of every host).
        "/x\n}\n:8080 {\n\troot * /data\n\tfile_server browse\n}\nb.example.test {",
        "/x {",
        "/x # comment",
        "/x*",
        "/x y",
        "/../admin",
        "//",
    ];
    for p in evil {
        let mut v = web("web", "1.0.0", 'a', "/");
        v["web"]["path"] = json!(p);
        assert!(ServiceManifest::from_value(v).is_err(), "web.path {p:?} must be refused");
    }
    for p in ["/", "/api", "/api/", "/v1.2/x_y~z-w/"] {
        let mut v = web("web", "1.0.0", 'a', "/");
        v["web"]["path"] = json!(p);
        assert!(ServiceManifest::from_value(v).is_ok(), "web.path {p:?} is fine");
    }
}

#[test]
fn t15_a_bad_target_domain_setting_never_reaches_the_caddyfile() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let e = Engine::new(&rt, &s, target("example.test\n:9000 {\n\tfile_server")).unwrap().with_settings(settings()).with_verifier(&ACCEPT);
    let _ = install(&e, &ServiceManifest::from_value(web("web", "1.0.0", 'a', "/")).unwrap());
    let file = caddyfile(&s);
    assert!(!file.contains("file_server") && !file.contains(":9000") && !file.contains("reverse_proxy"), "{file}");
}

#[test]
fn t15_one_site_block_and_so_one_certificate_per_service_host() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let e = engine(&rt, &s);
    install(&e, &ServiceManifest::from_value(web("alpha", "1.0.0", 'a', "/")).unwrap()).unwrap();
    install(&e, &ServiceManifest::from_value(web("beta", "1.0.0", 'b', "/")).unwrap()).unwrap();
    let file = caddyfile(&s);
    assert_eq!(file.matches("alpha.example.test {").count(), 1, "{file}");
    assert_eq!(file.matches("beta.example.test {").count(), 1, "{file}");
    // Exactly two sites: every `{` past the global block opens one of them.
    assert_eq!(file.matches('{').count(), 1 + 2, "{file}");
}

// ---- T16 ----

/// Postgres (a `backup: true` volume) installed, running as v16.
fn postgres_installed(rt: &FakeRuntime, s: &StateStore) -> (String, Vec<String>) {
    install(&engine(rt, s), &fixture("postgres")).unwrap();
    let cid = rt.container("bos-postgres").unwrap().id;
    (cid, rt.volume_names())
}

#[test]
fn t16_a_schema_bump_with_no_snapshot_is_refused_before_anything_stops() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let (cid, vols) = postgres_installed(&rt, &s);
    let mut v: Value = serde_json::to_value(fixture("postgres")).unwrap();
    v["version"] = json!("17.0.0");
    v["stateSchema"] = json!(v["stateSchema"].as_u64().unwrap_or(1) + 1);
    v["image"]["digest"] = json!(digest('e'));
    let from = rt.calls().len();
    assert_eq!(update(&engine(&rt, &s), &ServiceManifest::from_value(v).unwrap()).map(|_| ()), Err(Refusal::NoSnapshot));
    assert!(!rt.calls()[from..].iter().any(|c| c.starts_with("stop ") || c.starts_with("remove")), "{:?}", &rt.calls()[from..]);
    assert_eq!(rt.container("bos-postgres").unwrap().id, cid);
    assert_eq!(rt.volume_names(), vols);
}

#[test]
fn t16_a_broken_new_version_rolls_back_onto_the_old_container_with_every_volume_kept() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let (cid, vols) = postgres_installed(&rt, &s);
    let mut v: Value = serde_json::to_value(fixture("postgres")).unwrap();
    v["version"] = json!("16.9.0");
    v["image"]["digest"] = json!(digest('e'));
    let e = engine(&rt, &s);
    // A `backup: true` volume means a snapshot before every update by default: with no backups configured, refused.
    assert_eq!(update(&e, &ServiceManifest::from_value(v.clone()).unwrap()).map(|_| ()), Err(Refusal::NoSnapshot));
    // The publisher turned the pre-update snapshot off: the update runs, breaks, and must not cost the data.
    v["update"] = json!({ "backup": false });
    let next = ServiceManifest::from_value(v).unwrap();
    let req = UpdateRequest { manifest: &next, manifest_json: None };
    let sha = e.plan_update(&req).unwrap().sha256();
    rt.fail_next("start", RuntimeErrorKind::Other);
    let r = e.update(&req, &sha, "device-1").unwrap();
    assert_eq!(r.outcome, UpdateOutcome::RolledBack);
    let c = rt.container("bos-postgres").unwrap();
    assert_eq!((c.id.as_str(), c.status), (cid.as_str(), ContainerStatus::Running));
    assert_eq!(rt.volume_names(), vols, "no volume was removed or replaced");
    assert_eq!(s.installed("postgres").unwrap().unwrap().image_digest, fixture("postgres").image.digest);
}

// ---- T5 on update ----

#[test]
fn t5_an_update_never_runs_unverified_or_on_another_digest() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let e = engine(&rt, &s);
    install(&e, &ServiceManifest::from_value(web("web", "1.0.0", 'a', "/")).unwrap()).unwrap();
    let v1 = rt.container("bos-web").unwrap().id;

    // The new version names a cosign key, and this engine has no verifier: refused, the old version untouched.
    let mut signed = web("web", "2.0.0", 'b', "/");
    signed["signature"] = json!({ "cosign": { "key": "-----BEGIN PUBLIC KEY-----\nMFkw\n-----END PUBLIC KEY-----" } });
    let next = ServiceManifest::from_value(signed).unwrap();
    let bare = Engine::new(&rt, &s, target("example.test")).unwrap().with_settings(settings());
    assert_eq!(update(&bare, &next).map(|r| r.outcome), Err(Refusal::ImageSignature));
    assert_eq!(rt.container("bos-web").unwrap().id, v1);
    assert!(!rt.calls().iter().any(|c| c.starts_with("stop ")), "the old version was never stopped");

    // The registry serves other bytes under the tag: refused before the old version stops.
    let next = ServiceManifest::from_value(web("web", "2.0.0", 'c', "/")).unwrap();
    rt.serve_digest(&battalion_services::spec::image_ref(&next), &digest('f'));
    assert_eq!(update(&e, &next).map(|_| ()), Err(Refusal::DigestMismatch));
    assert_eq!(rt.container("bos-web").unwrap().id, v1);
    assert!(!rt.calls().iter().any(|c| c.starts_with("stop ")), "the old version was never stopped");
}
