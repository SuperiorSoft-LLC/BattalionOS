// SPDX-License-Identifier: MPL-2.0
//! Threat-model rows with code in the engine (design `CLOUD-MANAGER.md` section 10; CM-SEC3), on the fake runtime:
//!
//! - **T15** the edge: one Caddy site block (one certificate) per service host, and no manifest value or target
//!   setting can write a directive or a site block of its own into the Caddyfile (the `web.path` injection).
//! - **T16** data loss on a failed update: a schema bump with no snapshot is refused before anything stops, a broken
//!   new version rolls back onto the old container with every volume kept.
//! - **T5 on update**: an update whose manifest names a cosign key never runs unverified, and a pulled digest that
//!   differs is refused with the old version untouched.
//! - **CM-SEC4 M2** downgrade: an older signed release is refused unless the plan says `downgrade: true`, which the
//!   signature then covers.
//! - **CM-SEC4 M5** routes: no service may claim a (domain, path) another serves, on install or on update.
//! - **CM-SEC4 M3** image key: an update that drops or swaps the cosign key is refused unless acknowledged, and the
//!   plan names which of the two it is.
use battalion_services::executor::{Engine, EngineSettings, InstallRequest, SignatureVerifier, UpdateAllow, UpdateOutcome, UpdateRequest};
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
    let req = UpdateRequest { manifest: man, manifest_json: None, allow: Default::default() };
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

/// Postgres (a `backup: true` volume) installed, running as the fixture's 17.2.0.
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
    v["version"] = json!("18.0.0");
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
    v["version"] = json!("17.3.0");
    v["image"]["digest"] = json!(digest('e'));
    let e = engine(&rt, &s);
    // A `backup: true` volume means a snapshot before every update by default: with no backups configured, refused.
    assert_eq!(update(&e, &ServiceManifest::from_value(v.clone()).unwrap()).map(|_| ()), Err(Refusal::NoSnapshot));
    // The publisher turned the pre-update snapshot off: the update runs, breaks, and must not cost the data.
    v["update"] = json!({ "backup": false });
    let next = ServiceManifest::from_value(v).unwrap();
    let req = UpdateRequest { manifest: &next, manifest_json: None, allow: Default::default() };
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

// ---- CM-SEC4 M2: downgrade ----

fn plan_with(e: &Engine, man: &ServiceManifest, allow: UpdateAllow) -> Result<battalion_services::Plan, Refusal> {
    e.plan_update(&UpdateRequest { manifest: man, manifest_json: None, allow })
}

#[test]
fn m2_an_older_signed_release_is_refused_unless_the_signed_plan_says_downgrade() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let e = engine(&rt, &s);
    install(&e, &ServiceManifest::from_value(web("web", "2.0.0", 'a', "/")).unwrap()).unwrap();
    let v2 = rt.container("bos-web").unwrap().id;
    let older = ServiceManifest::from_value(web("web", "1.9.9", 'b', "/")).unwrap();

    // Not asked for: refused at plan and at apply, nothing touched.
    assert_eq!(plan_with(&e, &older, UpdateAllow::default()).map(|_| ()), Err(Refusal::Downgrade));
    assert_eq!(update(&e, &older).map(|_| ()), Err(Refusal::Downgrade));
    assert_eq!(rt.container("bos-web").unwrap().id, v2);

    // Asked for: the plan says so (field and warning), so its hash differs from any upgrade plan.
    let allow = UpdateAllow { downgrade: true, ..Default::default() };
    let p = plan_with(&e, &older, allow).unwrap();
    assert!(p.downgrade);
    assert!(p.warnings.iter().any(|w| w.code == "downgrade"), "{:?}", p.warnings);
    assert_eq!(serde_json::to_value(&p).unwrap()["downgrade"], json!(true));
    // A signature over that plan does not carry an apply that does not ask for the downgrade.
    let req_no = UpdateRequest { manifest: &older, manifest_json: None, allow: UpdateAllow::default() };
    assert_eq!(e.update(&req_no, &p.sha256(), "device-1").map(|_| ()), Err(Refusal::Downgrade));
    let req = UpdateRequest { manifest: &older, manifest_json: None, allow };
    assert_eq!(e.update(&req, &p.sha256(), "device-1").unwrap().outcome, UpdateOutcome::Updated);
    assert_eq!(s.installed("web").unwrap().unwrap().version, "1.9.9");

    // An upgrade plan never carries the field (the hash of every other plan is unchanged).
    let newer = ServiceManifest::from_value(web("web", "3.0.0", 'c', "/")).unwrap();
    let up = plan_with(&e, &newer, UpdateAllow::default()).unwrap();
    assert!(!up.downgrade && serde_json::to_value(&up).unwrap().get("downgrade").is_none());
}

// ---- CM-SEC4 M3: the image key ----

const KEY_A: &str = "-----BEGIN PUBLIC KEY-----\nMFkwAAAA\n-----END PUBLIC KEY-----";
const KEY_B: &str = "-----BEGIN PUBLIC KEY-----\nMFkwBBBB\n-----END PUBLIC KEY-----";

fn signed_web(version: &str, d: char, key: Option<&str>) -> ServiceManifest {
    let mut v = web("web", version, d, "/");
    if let Some(k) = key {
        v["signature"] = json!({ "cosign": { "key": k } });
    }
    ServiceManifest::from_value(v).unwrap()
}

#[test]
fn m3_dropping_or_swapping_the_image_key_is_refused_unless_acknowledged_and_named_in_the_plan() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let e = engine(&rt, &s);
    install(&e, &signed_web("1.0.0", 'a', Some(KEY_A))).unwrap();
    let v1 = rt.container("bos-web").unwrap().id;

    let dropped = signed_web("1.1.0", 'b', None);
    let swapped = signed_web("1.1.0", 'c', Some(KEY_B));
    for m in [&dropped, &swapped] {
        assert_eq!(plan_with(&e, m, UpdateAllow::default()).map(|_| ()), Err(Refusal::ImageKeyChanged));
        assert_eq!(update(&e, m).map(|_| ()), Err(Refusal::ImageKeyChanged));
    }
    assert_eq!(rt.container("bos-web").unwrap().id, v1, "nothing ran");

    let ack = UpdateAllow { key_change: true, ..Default::default() };
    let codes = |m: &ServiceManifest| plan_with(&e, m, ack).unwrap().warnings.into_iter().map(|w| w.code).collect::<Vec<_>>();
    let d = codes(&dropped);
    assert!(d.contains(&"signature-removed".to_string()) && !d.contains(&"key-changed".to_string()), "{d:?}");
    let w = codes(&swapped);
    assert!(w.contains(&"key-changed".to_string()) && !w.contains(&"signature-removed".to_string()), "{w:?}");

    // The same key (whitespace aside) is no change; neither is a first key on an unsigned image.
    let same = signed_web("1.1.0", 'd', Some("-----BEGIN PUBLIC KEY-----\r\nMFkwAAAA\r\n-----END PUBLIC KEY-----\n"));
    assert!(plan_with(&e, &same, UpdateAllow::default()).is_ok());

    // Acknowledged: the update goes through.
    let req = UpdateRequest { manifest: &swapped, manifest_json: None, allow: ack };
    let sha = e.plan_update(&req).unwrap().sha256();
    assert_eq!(e.update(&req, &sha, "device-1").unwrap().outcome, UpdateOutcome::Updated);
}

#[test]
fn m3_a_first_key_on_an_unsigned_image_needs_no_acknowledgement() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let e = engine(&rt, &s);
    install(&e, &signed_web("1.0.0", 'a', None)).unwrap();
    let p = plan_with(&e, &signed_web("1.1.0", 'b', Some(KEY_A)), UpdateAllow::default()).unwrap();
    assert!(!p.warnings.iter().any(|w| w.code == "key-changed" || w.code == "signature-removed"), "{:?}", p.warnings);
}

// ---- CM-SEC4 M5: two services on one (domain, path) ----

fn on(id: &str, version: &str, d: char, domain: &str, path: &str) -> ServiceManifest {
    let mut v = web(id, version, d, path);
    v["web"]["domain"] = json!(domain);
    ServiceManifest::from_value(v).unwrap()
}

#[test]
fn m5_a_route_another_service_serves_is_refused_on_install_and_on_update() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(8192);
    let e = engine(&rt, &s);
    install(&e, &on("shop", "1.0.0", 'a', "shop.example.test", "/")).unwrap();
    install(&e, &on("api", "1.0.0", 'b', "shop.example.test", "/api")).unwrap();

    // The same domain and path as an installed service: refused, nothing made.
    assert_eq!(install(&e, &on("evil", "1.0.0", 'c', "shop.example.test", "/")), Err(Refusal::RouteInUse));
    // `/api/` is the same Caddy matcher as `/api`.
    assert_eq!(install(&e, &on("evil", "1.0.0", 'c', "shop.example.test", "/api/")), Err(Refusal::RouteInUse));
    // `auto` lands on `<id>.<domain>`: an explicit domain cannot take that host's root either.
    install(&e, &ServiceManifest::from_value(web("blog", "1.0.0", 'd', "/")).unwrap()).unwrap();
    assert_eq!(install(&e, &on("evil", "1.0.0", 'c', "blog.example.test", "/")), Err(Refusal::RouteInUse));
    assert!(rt.container("bos-evil").is_none());

    // An update may not move a service onto another's route.
    assert_eq!(update(&e, &on("api", "1.1.0", 'e', "shop.example.test", "/")).map(|_| ()), Err(Refusal::RouteInUse));
    assert_eq!(s.installed("api").unwrap().unwrap().version, "1.0.0");
    assert!(caddyfile(&s).contains("/api*"), "{}", caddyfile(&s));

    // A free path on the shared domain, and a service keeping its own route on update, are fine.
    install(&e, &on("docs", "1.0.0", 'f', "shop.example.test", "/docs")).unwrap();
    update(&e, &on("api", "1.2.0", '1', "shop.example.test", "/api")).unwrap();
}

// ---- CM-SEC4 L2: what an adopted `manage` keeps in plain text is named in the plan ----

#[test]
fn l2_managing_a_container_with_labels_or_a_command_warns_that_they_are_kept_in_plain_state() {
    use battalion_services::adopt;
    use battalion_services::Foreign;
    use battalion_services_api::adopt::AdoptMode;
    let (_d, s) = store();
    let rt = FakeRuntime::default();
    let f = Foreign {
        image: Some(ImageRef { repository: "example.test/app".into(), digest: digest('a') }),
        repo_digests: vec![format!("example.test/app@{}", digest('a'))],
        labels: [("traefik.http.middlewares.auth.basicauth.users".to_string(), "admin:$apr1$secret".to_string())].into_iter().collect(),
        ..Default::default()
    };
    rt.add_foreign_with("app", f, ContainerStatus::Running);
    let codes: Vec<String> = adopt::plan_adopt(&rt, &s, "app", AdoptMode::Manage).unwrap().warnings.into_iter().map(|w| w.code).collect();
    assert!(codes.contains(&"args-in-state".to_string()), "{codes:?}");
    // Watch records nothing of the container: no warning.
    let codes: Vec<String> = adopt::plan_adopt(&rt, &s, "app", AdoptMode::Watch).unwrap().warnings.into_iter().map(|w| w.code).collect();
    assert!(!codes.contains(&"args-in-state".to_string()), "{codes:?}");
}
