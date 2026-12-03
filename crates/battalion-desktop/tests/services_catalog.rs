// SPDX-License-Identifier: MPL-2.0
//! CM-A7b: the Services app's catalog, update, rollback and settings calls on the embedded engine of This PC, on the
//! engine's fake runtime. A signed catalog file is probed (untrusted: its signer offered), its key trusted, the source
//! added; a service is installed from it, updated, rolled back by hand; a broken update rolls back by itself; and
//! `settings.set` is validated and audited.
//!
//! `write_signed_catalog` is also what the real-engine check uses: run the ignored test `make_signed_catalog` with
//! `BOS_TEST_CATALOG_OUT=<dir>` and `BOS_TEST_IMAGE=<repo>`, `BOS_TEST_DIGEST_1=<sha256:..>`, `BOS_TEST_DIGEST_2=<sha256:..>`.
#![cfg(not(target_os = "android"))]

use battalion_desktop::services_host::{Events, LocalServices};
use battalion_host::armory::devicekey::DeviceKey;
use battalion_services::catalogs;
use battalion_services::FakeRuntime;
use battalion_services_api::runtime::RuntimeErrorKind;
use battalion_services_api::ContainerRuntime;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Recorder(Mutex<Vec<(String, Value)>>);
impl Events for Recorder {
    fn emit(&self, host_event: &str, payload: Value) {
        self.0.lock().unwrap().push((host_event.to_string(), payload));
    }
}

/// A test service's manifest: no cosign key (the desktop has no image verifier yet: unsigned images plan with a warning).
fn manifest(id: &str, version: &str, image: &str, digest: &str) -> String {
    serde_json::to_string_pretty(&json!({
        "schema": 1, "id": id, "name": "BOS test web", "version": version, "publisher": "bos-test",
        "summary": "A throwaway container for the CM-A7b check.",
        "image": {"ref": image, "digest": digest, "platforms": ["linux/amd64"]},
        "health": {"exec": ["true"], "intervalMs": 1000, "timeoutMs": 3000, "retries": 3, "startPeriodMs": 0},
        "update": {"strategy": "recreate", "settleMs": 1000},
        "run": {"command": ["sleep", "86400"], "stopTimeoutMs": 1000},
        "resources": {"memoryMb": 64, "memoryMinMb": 16},
    }))
    .unwrap()
}

/// Writes `<dir>/catalog.json` (+ `.minisig`, signed by a new catalog key) listing `id` at each `(version, digest)`, each
/// `service.json` signed by a new publisher key. Answers the catalog key's public line.
pub fn write_signed_catalog(dir: &Path, id: &str, image: &str, versions: &[(&str, &str)]) -> String {
    std::fs::create_dir_all(dir.join("manifests")).unwrap();
    let publisher = DeviceKey::generate().unwrap();
    let mut listed = Vec::new();
    for (v, digest) in versions {
        let text = manifest(id, v, image, digest);
        let name = format!("manifests/{id}-{v}.json");
        std::fs::write(dir.join(&name), &text).unwrap();
        std::fs::write(dir.join(format!("{name}.minisig")), publisher.sign_with(text.as_bytes(), "bos-test publisher", "signature from bos-test")).unwrap();
        listed.push(json!({"version": v, "manifestUrl": name, "manifestSigUrl": format!("{name}.minisig")}));
    }
    let (secret, public) = catalogs::new_key("bos-test catalog key").unwrap();
    let catalog = serde_json::to_string_pretty(&json!({
        "schema": 1, "name": "bos-test catalog", "signer": {"name": "bos-test catalog", "publicKey": public},
        "services": [{"id": id, "name": "BOS test web", "publisher": "bos-test", "summary": "Test service", "publicKey": publisher.public_line(), "versions": listed}],
    }))
    .unwrap();
    std::fs::write(dir.join("catalog.json"), &catalog).unwrap();
    std::fs::write(dir.join("catalog.json.minisig"), catalogs::sign_catalog(&secret, catalog.as_bytes(), "file:catalog.json").unwrap()).unwrap();
    public
}

fn file_url(p: &Path) -> String {
    format!("file:///{}", p.display().to_string().replace('\\', "/"))
}

const D1: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
const D2: &str = "sha256:2222222222222222222222222222222222222222222222222222222222222222";
const D3: &str = "sha256:3333333333333333333333333333333333333333333333333333333333333333";

fn host() -> (tempfile::TempDir, Arc<FakeRuntime>, Arc<LocalServices>) {
    let home = tempfile::tempdir().unwrap();
    // Fast health polling, as a test would set it in os.json.
    std::fs::write(home.path().join("os.json"), r#"{"services": {"healthPollMs": 1, "healthGraceMs": 0}}"#).unwrap();
    let rt = Arc::new(FakeRuntime::with_memory(8192));
    let r = rt.clone();
    let svc = LocalServices::open(home.path(), Box::new(move || Ok(r.clone() as Arc<dyn ContainerRuntime>))).unwrap();
    (home, rt, svc)
}

/// Plan, apply with the plan's hash, and wait for the engine's `done` event. Answers the plan and the event.
fn run(svc: &Arc<LocalServices>, events: &Recorder, req: Value) -> (Value, Value) {
    let done_count = || events.0.lock().unwrap().iter().filter(|(e, _)| e == "os://services-done").count();
    let before = done_count();
    let planned = svc.plan(&req).unwrap();
    let mut apply = req.clone();
    apply["planSha256"] = planned["planSha256"].clone();
    svc.apply(&apply).unwrap();
    for _ in 0..1000 {
        if done_count() > before {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(done_count() > before, "no done event for {req}: {:?}", events.0.lock().unwrap());
    let done = events.0.lock().unwrap().iter().filter(|(e, _)| e == "os://services-done").map(|(_, p)| p.clone()).last().expect("done");
    (planned["plan"].clone(), done)
}

fn installed_version(svc: &LocalServices, id: &str) -> String {
    svc.state().installed(id).unwrap().unwrap().version
}

#[test]
fn a_signed_catalog_is_probed_trusted_added_and_installed_updated_and_rolled_back() {
    let (home, rt, svc) = host();
    let cat_dir = home.path().join("my catalog");
    let public = write_signed_catalog(&cat_dir, "test-web", "bos-test/web", &[("1.0.0", D1), ("1.1.0", D2), ("1.2.0", D3)]);
    let url = file_url(&cat_dir.join("catalog.json"));
    let events = Arc::new(Recorder::default());
    svc.set_events(events.clone());

    // Probe: signed by a key this PC does not trust; the key the catalog names verified it, so it is offered.
    let p = svc.catalog_probe(&url).unwrap();
    assert_eq!(p["state"], "untrusted", "{p}");
    let info = catalogs::key_info(&public).unwrap();
    assert_eq!((p["keyId"].as_str(), p["publicKey"].as_str(), p["fingerprint"].as_str()), (Some(info.key_id.as_str()), Some(public.as_str()), Some(info.fingerprint.as_str())));
    // Adding it before trusting is refused; a probe saved nothing.
    assert!(svc.catalog_add(&url, false).unwrap_err().starts_with("catalog-untrusted-key:"));
    assert!(!home.path().join("trust").join("catalog-keys.json").exists());
    assert!(!home.path().join("services/local/catalog").exists(), "a probe keeps no copy");

    // Trust: the key must be the one the id names.
    assert!(svc.catalog_trust("0000000000000000", &public, "x").unwrap_err().starts_with("bad_args:"));
    let t = svc.catalog_trust(&info.key_id, &public, "bos-test catalog").unwrap();
    assert_eq!(t["fingerprint"], info.fingerprint);
    assert!(home.path().join("trust").join("catalog-keys.json").is_file(), "the trust list lives under the BattalionOS dir");
    let p = svc.catalog_probe(&url).unwrap();
    assert_eq!((p["state"].as_str(), p["signer"]["label"].as_str(), p["services"].as_u64()), (Some("trusted"), Some("bos-test catalog"), Some(1)));

    // Add: kept once, last good copy kept, entries listed.
    let a = svc.catalog_add(&url, false).unwrap();
    assert_eq!(a["signer"]["keyId"], info.key_id);
    svc.catalog_add(&url, false).unwrap();
    let c = svc.catalog("this-pc").unwrap();
    assert_eq!(c["sources"].as_array().unwrap().len(), 1, "{c}");
    assert_eq!(c["sources"][0]["ok"], true);
    assert_eq!(c["entries"][0]["id"], "test-web");
    assert_eq!(c["entries"][0]["versions"][0]["version"], "1.2.0", "newest first");

    // Install 1.0.0 from it.
    let (plan, done) = run(&svc, &events, json!({"target": "this-pc", "op": "install", "service": "test-web", "version": "1.0.0"}));
    assert_eq!(plan["toVersion"], "1.0.0");
    assert_eq!(done["ok"], true, "{done}");
    assert_eq!(installed_version(&svc, "test-web"), "1.0.0");
    let list = svc.list("this-pc").unwrap();
    assert_eq!(list[0]["available"], "1.2.0", "{list}");

    // Update: to 1.1.0.
    let (plan, done) = run(&svc, &events, json!({"target": "this-pc", "op": "update", "service": "test-web", "version": "1.1.0"}));
    assert_eq!((plan["op"].as_str(), plan["fromVersion"].as_str(), plan["toVersion"].as_str()), (Some("update"), Some("1.0.0"), Some("1.1.0")), "{plan}");
    assert_eq!(done["ok"], true, "{done}");
    assert_eq!(installed_version(&svc, "test-web"), "1.1.0");
    assert_eq!(svc.list("this-pc").unwrap()[0]["previous"], "1.0.0");

    // Manual rollback: back to 1.0.0.
    let (plan, done) = run(&svc, &events, json!({"target": "this-pc", "op": "rollback", "service": "test-web"}));
    assert_eq!((plan["op"].as_str(), plan["toVersion"].as_str()), (Some("rollback"), Some("1.0.0")), "{plan}");
    assert_eq!(done["ok"], true, "{done}");
    assert_eq!(installed_version(&svc, "test-web"), "1.0.0");

    // An update whose new version fails to start rolls back by itself; the page hears rolledBack.
    rt.fail_next("start", RuntimeErrorKind::Other);
    let (plan, done) = run(&svc, &events, json!({"target": "this-pc", "op": "update", "service": "test-web"}));
    assert_eq!(plan["toVersion"], "1.2.0", "no version named: the newest");
    let last = &done;
    assert_eq!((last["op"].as_str(), last["ok"].as_bool(), last["rolledBack"].as_bool()), (Some("update"), Some(false), Some(true)), "{last}");
    assert_eq!(installed_version(&svc, "test-web"), "1.0.0", "the old version runs again");
    let audit = svc.audit("this-pc").unwrap();
    assert_eq!(audit["chain"]["ok"], true);
    let ops: Vec<&str> = audit["entries"].as_array().unwrap().iter().filter_map(|e| e["op"].as_str()).collect();
    for op in ["install", "update", "rollback"] {
        assert!(ops.contains(&op), "{op} audited: {ops:?}");
    }

    // The source going away: the last good copy serves.
    std::fs::remove_dir_all(&cat_dir).unwrap();
    let c = svc.catalog("this-pc").unwrap();
    assert_eq!((c["sources"][0]["ok"].as_bool(), c["sources"][0]["fromCache"].as_bool()), (Some(true), Some(true)), "{c}");
}

#[test]
fn tampered_and_unsigned_catalogs() {
    let (home, _rt, svc) = host();
    let dir = home.path().join("cat");
    let public = write_signed_catalog(&dir, "test-web", "bos-test/web", &[("1.0.0", D1)]);
    svc.catalog_trust(&catalogs::key_info(&public).unwrap().key_id, &public, "k").unwrap();
    let url = file_url(&dir.join("catalog.json"));
    // Tampered after signing: refused.
    let text = std::fs::read_to_string(dir.join("catalog.json")).unwrap();
    std::fs::write(dir.join("catalog.json"), text.replace("Test service", "Evil service")).unwrap();
    let p = svc.catalog_probe(&url).unwrap();
    assert_eq!((p["state"].as_str(), p["code"].as_str()), (Some("refused"), Some("catalog-bad-signature")), "{p}");
    assert!(svc.catalog_add(&url, false).unwrap_err().starts_with("catalog-bad-signature:"));
    // No signature: an unsigned local file, added only with the person's allow, and listed with its warning.
    std::fs::remove_file(dir.join("catalog.json.minisig")).unwrap();
    assert_eq!(svc.catalog_probe(&url).unwrap()["state"], "unsigned");
    assert!(svc.catalog_add(&url, false).unwrap_err().starts_with("catalog-unsigned:"));
    let a = svc.catalog_add(&url, true).unwrap();
    assert_eq!(a["signer"]["unsigned"], true);
    assert_eq!(svc.catalog("this-pc").unwrap()["sources"][0]["warning"], catalogs::UNSIGNED_WARNING);
}

#[test]
fn settings_set_is_validated_stored_and_audited() {
    let (home, _rt, svc) = host();
    assert!(svc.settings_set("this-pc", "edgeTls", &json!("public")).unwrap_err().starts_with("bad_args:"));
    assert!(svc.settings_set("this-pc", "controlPublicKey", &json!("x")).unwrap_err().starts_with("bad_args:"));
    assert!(svc.settings_set("home-server", "edgeTls", &json!("auto")).unwrap_err().starts_with("not_available:"));
    assert_eq!(svc.settings_set("this-pc", "edgeTls", &json!("internal")).unwrap(), json!({"key": "edgeTls", "value": "internal"}));
    let os: Value = serde_json::from_str(&std::fs::read_to_string(home.path().join("os.json")).unwrap()).unwrap();
    assert_eq!(os["services"]["edgeTls"], "internal");
    assert_eq!(os["services"]["healthPollMs"], 1, "other settings kept");
    svc.settings_set("this-pc", "edgeTls", &Value::Null).unwrap();
    let os: Value = serde_json::from_str(&std::fs::read_to_string(home.path().join("os.json")).unwrap()).unwrap();
    assert!(os["services"].get("edgeTls").is_none(), "null takes the default again");
    let audit = svc.audit("this-pc").unwrap();
    let sets: Vec<&Value> = audit["entries"].as_array().unwrap().iter().filter(|e| e["op"] == "settings.set").collect();
    assert_eq!(sets.len(), 2, "{audit}");
    assert_eq!(audit["chain"]["ok"], true);
}

/// Not a test: writes the signed catalog the real-engine check adds (see the module text).
#[test]
#[ignore]
fn make_signed_catalog() {
    let out = std::env::var("BOS_TEST_CATALOG_OUT").expect("BOS_TEST_CATALOG_OUT");
    let image = std::env::var("BOS_TEST_IMAGE").expect("BOS_TEST_IMAGE");
    let (d1, d2) = (std::env::var("BOS_TEST_DIGEST_1").expect("BOS_TEST_DIGEST_1"), std::env::var("BOS_TEST_DIGEST_2").expect("BOS_TEST_DIGEST_2"));
    let public = write_signed_catalog(Path::new(&out), "test-web", &image, &[("1.0.0", &d1), ("1.1.0", &d2)]);
    println!("catalog key: {public}");
}

/// CM-A7b on the REAL engine: Docker Desktop, a sandboxed home, only `bos-test-*` objects (the service `test-a7b` is the
/// container `bos-test-a7b`, and `bos-test-a7b-prev` during an update). Run with `BOS_TEST_DOCKER=1` and
/// `--ignored --nocapture`; prints each step as text proof. Removes what it made.
#[test]
#[ignore]
fn real_docker_signed_catalog_install_update_rollback() {
    if std::env::var("BOS_TEST_DOCKER").as_deref() != Ok("1") {
        eprintln!("skipped: set BOS_TEST_DOCKER=1");
        return;
    }
    let image = std::env::var("BOS_TEST_IMAGE").unwrap_or_else(|_| "alpine".into());
    let d1 = std::env::var("BOS_TEST_DIGEST_1").unwrap_or_else(|_| "sha256:d9e853e87e55526f6b2917df91a2115c36dd7c696a35be12163d44e6e2a4b6bc".into()); // alpine:3.20
    let d2 = std::env::var("BOS_TEST_DIGEST_2").unwrap_or_else(|_| "sha256:f59abe656b692d901e184be3445e084786602108599d2a51d229c0f5a48c71bf".into()); // alpine:3
    let home = tempfile::tempdir().unwrap();
    println!("sandboxed home: {}", home.path().display());
    std::fs::write(home.path().join("os.json"), r#"{"services": {"healthPollMs": 250}}"#).unwrap();
    let svc = LocalServices::open(home.path(), LocalServices::docker()).unwrap();
    let events = Arc::new(Recorder::default());
    svc.set_events(events.clone());
    let t = svc.targets();
    println!("targets: {}", t[0]);
    assert_eq!(t[0]["reachable"], true, "Docker Desktop must be running");

    let cat = home.path().join("catalog");
    let public = write_signed_catalog(&cat, "test-a7b", &image, &[("1.0.0", &d1), ("1.1.0", &d2)]);
    let url = file_url(&cat.join("catalog.json"));
    let p = svc.catalog_probe(&url).unwrap();
    println!("probe (before trust): {p}");
    assert_eq!(p["state"], "untrusted");
    let info = catalogs::key_info(&public).unwrap();
    println!("trust: {}", svc.catalog_trust(&info.key_id, &public, "bos-test catalog").unwrap());
    println!("add: {}", svc.catalog_add(&url, false).unwrap());
    let c = svc.catalog("this-pc").unwrap();
    println!("catalog: sources={} entries={}", c["sources"], c["entries"].as_array().unwrap().iter().map(|e| e["id"].to_string()).collect::<Vec<_>>().join(","));

    let step = |name: &str, req: Value| {
        let (plan, done) = run(&svc, &events, req);
        let changes: Vec<&str> = plan["changes"].as_array().unwrap().iter().filter_map(|c| c["text"].as_str()).collect();
        println!("{name}: plan {} {:?} -> {:?}; changes {changes:?}; done {done}", plan["op"], plan["fromVersion"].as_str(), plan["toVersion"].as_str());
        assert_eq!(done["ok"], true, "{name}: {done}");
    };
    let show = |when: &str| {
        let l = svc.list("this-pc").unwrap();
        let s = &l[0];
        println!("{when}: list {} {} state={} health={} image={} previous={:?}", s["id"], s["version"], s["state"], s["health"], s["image"]["digest"], s["previous"].as_str());
        s["version"].as_str().unwrap().to_string()
    };
    step("install", json!({"target": "this-pc", "op": "install", "service": "test-a7b", "version": "1.0.0"}));
    assert_eq!(show("after install"), "1.0.0");
    step("update", json!({"target": "this-pc", "op": "update", "service": "test-a7b"}));
    assert_eq!(show("after update"), "1.1.0");
    step("rollback", json!({"target": "this-pc", "op": "rollback", "service": "test-a7b"}));
    assert_eq!(show("after rollback"), "1.0.0");
    let audit = svc.audit("this-pc").unwrap();
    let lines: Vec<String> = audit["entries"].as_array().unwrap().iter().map(|e| format!("{} {} {}", e["op"], e["subject"], e["outcome"])).collect();
    println!("audit (chain ok={}): {lines:?}", audit["chain"]["ok"]);
    step("remove", json!({"target": "this-pc", "op": "remove", "service": "test-a7b", "deleteData": true}));
    assert!(svc.list("this-pc").unwrap().as_array().unwrap().is_empty());
    println!("removed: nothing of test-a7b is left");
}

/// An unsigned catalog listing `id` 1.0.0 whose entry `publicKey` is `entry_key`, the `service.json` signed by `signer`.
fn write_unsigned_catalog(dir: &Path, id: &str, entry_key: &str, signer: &dyn Fn(&[u8]) -> String) {
    std::fs::create_dir_all(dir.join("manifests")).unwrap();
    let text = manifest(id, "1.0.0", "bos-test/web", D1);
    let name = format!("manifests/{id}-1.0.0.json");
    std::fs::write(dir.join(&name), &text).unwrap();
    std::fs::write(dir.join(format!("{name}.minisig")), signer(text.as_bytes())).unwrap();
    let catalog = serde_json::to_string_pretty(&json!({
        "schema": 1, "name": "bos-test unsigned",
        "services": [{"id": id, "name": "BOS test web", "publisher": "bos-test", "publicKey": entry_key, "versions": [{"version": "1.0.0", "manifestUrl": name, "manifestSigUrl": format!("{name}.minisig")}]}],
    }))
    .unwrap();
    std::fs::write(dir.join("catalog.json"), catalog).unwrap();
}

/// CM-SEC4 M4: in an unsigned catalog, the entry's `publicKey` sits in the same unsigned file, so a manifest signed by
/// it is not verified; only a key in this PC's trust list counts there.
#[test]
fn m4_an_unsigned_catalog_cannot_vouch_for_its_own_manifest_key() {
    let (home, _rt, svc) = host();
    // The attacker's catalog: their own key in the entry, their manifest signed by it.
    let attacker = DeviceKey::generate().unwrap();
    let dir = home.path().join("evil");
    write_unsigned_catalog(&dir, "evil-web", &attacker.public_line(), &|b| attacker.sign_with(b, "evil", "evil"));
    let url = file_url(&dir.join("catalog.json"));
    svc.catalog_add(&url, true).unwrap();
    let c = svc.catalog("this-pc").unwrap();
    assert!(c["entries"].as_array().unwrap().is_empty(), "{c}");
    let why = c["rejected"].as_array().unwrap().iter().find(|r| r["id"] == "evil-web").expect("rejected")["reason"].as_str().unwrap().to_string();
    assert!(why.contains("unsigned"), "{why}");
    let plan = svc.plan(&json!({"target": "this-pc", "op": "install", "service": "evil-web"}));
    assert!(plan.is_err(), "{plan:?}");

    // The same unsigned file, but the manifest signed by a catalog key this PC trusts: listed.
    let (secret, public) = catalogs::new_key("bos-test trusted").unwrap();
    svc.catalog_trust(&catalogs::key_info(&public).unwrap().key_id, &public, "trusted").unwrap();
    let dir2 = home.path().join("mine");
    write_unsigned_catalog(&dir2, "my-web", &attacker.public_line(), &|b| catalogs::sign_manifest(&secret, b, "bos-test").unwrap());
    svc.catalog_add(&file_url(&dir2.join("catalog.json")), true).unwrap();
    let c = svc.catalog("this-pc").unwrap();
    assert!(c["entries"].as_array().unwrap().iter().any(|e| e["id"] == "my-web"), "{c}");
}
