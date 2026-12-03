// SPDX-License-Identifier: MPL-2.0
//! CM-A2: the engine core on the fake runtime. Plans for starbase pull in postgres; a cycle is refused; the fit check.
use battalion_services::planner::{plan_install, verify_plan, PlanInput, Target};
use battalion_services::resolver::MemoryCatalog;
use battalion_services::state::{Installed, StateStore, StoredBinding};
use battalion_services::FakeRuntime;
use battalion_services_api::command::{AuditLine, ServiceState};
use battalion_services_api::names;
use battalion_services_api::plan::{BindingAction, ContainerAction, SecretAction};
use battalion_services_api::runtime::{
    ContainerRuntime, ContainerSpec, ContainerStatus, ImageRef, Labels, RestartPolicy, RuntimeErrorKind, RuntimeInfo, VolumeMount,
};
use battalion_services_api::{schemas, Plan, Refusal, ServiceManifest};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn fixture_value(name: &str) -> Value {
    let (_, text) = schemas::fixtures::ALL.iter().find(|(n, _)| *n == name).unwrap();
    serde_json::from_str(text).unwrap()
}
fn fixture(name: &str) -> ServiceManifest {
    ServiceManifest::from_value(fixture_value(name)).unwrap()
}
fn edited(name: &str, edit: impl FnOnce(&mut Value)) -> ServiceManifest {
    let mut v = fixture_value(name);
    edit(&mut v);
    ServiceManifest::from_value(v).unwrap()
}
fn digest(c: char) -> String {
    format!("sha256:{}", c.to_string().repeat(64))
}

/// A small valid manifest: `depends` is a list of (alias, service, range, shared); `provides` names a capability.
fn svc(id: &str, version: &str, depends: &[(&str, &str, &str, bool)], provides: Option<&str>) -> ServiceManifest {
    let mut v = json!({
        "schema": 1, "id": id, "name": id, "version": version,
        "image": { "ref": format!("example.test/{id}"), "digest": digest('a'), "platforms": ["linux/amd64"] },
        "signature": { "cosign": { "key": "-----BEGIN PUBLIC KEY-----\nx\n-----END PUBLIC KEY-----" } },
        "health": { "tcp": { "port": 80 } },
        "resources": { "memoryMb": 64, "memoryMinMb": 32 }
    });
    if !depends.is_empty() {
        v["depends"] = depends.iter().map(|(a, s, r, sh)| json!({"alias": a, "service": s, "version": r, "needs": "thing", "shared": sh})).collect();
    }
    if let Some(cap) = provides {
        v["provides"] = json!({ cap: { "outputs": { "url": "x://${self.id}" } } });
    }
    ServiceManifest::from_value(v).unwrap()
}

fn store() -> (tempfile::TempDir, StateStore) {
    let dir = tempfile::tempdir().unwrap();
    let s = StateStore::open(dir.path().join("state")).unwrap();
    (dir, s)
}

fn target() -> Target {
    Target { domain: Some("example.test".into()), reserve_mb: 0, edge_network: None }
}

fn plan(rt: &FakeRuntime, s: &StateStore, m: &ServiceManifest, cat: &MemoryCatalog, t: &Target) -> Result<Plan, Refusal> {
    let asked = BTreeMap::new();
    plan_install(rt, s, &PlanInput { manifest: m, catalog: cat, target: t, asked: &asked }).map(|(p, _)| p)
}

/// Record a service as installed in the state store.
fn install_state(s: &StateStore, id: &str, m: &ServiceManifest) {
    let text = serde_json::to_string(m).unwrap();
    let sha = s.write_manifest(id, &text, None).unwrap();
    s.write_installed(
        id,
        &Installed {
            version: m.version.clone(),
            manifest_sha256: sha,
            image_digest: m.image.digest.clone(),
            container_id: format!("c-{id}"),
            state: ServiceState::Running,
            service: (m.id != id).then(|| m.id.clone()),
            previous: None,
            adopted: None,
        },
    )
    .unwrap();
}

// ---- plans for starbase pull in postgres ----

#[test]
fn starbase_plan_pulls_in_postgres() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(2048);
    let cat = MemoryCatalog::new().with(fixture("postgres"));
    let p = plan(&rt, &s, &fixture("starbase"), &cat, &target()).unwrap();

    assert_eq!(p.op, "install");
    assert_eq!(p.subject, "starbase");
    assert_eq!(p.instance_id, s.instance_id().unwrap());
    // postgres first: providers are created before their dependents
    let images: Vec<&str> = p.images.iter().map(|i| i.service.as_str()).collect();
    assert_eq!(images, ["postgres", "starbase"]);
    let containers: Vec<(&str, ContainerAction)> = p.containers.iter().map(|c| (c.name.as_str(), c.action)).collect();
    assert_eq!(containers, [("bos-postgres", ContainerAction::Create), ("bos-starbase", ContainerAction::Create)]);
    assert_eq!(p.containers[0].version, "17.2.0");
    assert_eq!(p.networks, ["bos-edge", "bos-postgres"]);
    let vols: Vec<&str> = p.volumes.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(vols, ["bos-postgres-data", "bos-postgres-secrets", "bos-starbase-uploads"]);
    assert_eq!(p.bindings.len(), 1);
    let b = &p.bindings[0];
    assert_eq!((b.dependent.as_str(), b.alias.as_str(), b.provider.as_str(), b.action), ("starbase", "db", "postgres", BindingAction::Provision));
    assert_eq!(b.params.get("database").map(String::as_str), Some("starbase"));
    let secrets: Vec<(&str, &str, SecretAction)> = p.secrets.iter().map(|x| (x.service.as_str(), x.name.as_str(), x.action)).collect();
    assert_eq!(
        secrets,
        [
            ("postgres", "superuser_password", SecretAction::Generate),
            ("starbase", "admin_api_key", SecretAction::Generate),
            ("starbase", "session_secret", SecretAction::Generate)
        ]
    );
    assert_eq!(p.routes.len(), 1);
    assert_eq!(p.routes[0].domain, "starbase.example.test");
    assert_eq!(p.routes[0].upstream, "bos-starbase:3000");
    let fit = p.fit.clone().unwrap();
    assert_eq!((fit.need_mb, fit.free_mb, fit.ok), (192 + 128, 2048, true));
    assert!(p.warnings.is_empty(), "{:?}", p.warnings);
    // planning changed nothing on the target
    assert!(rt.container_names().is_empty());
    assert!(rt.volume_names().is_empty());
    assert!(s.service_ids().unwrap().is_empty());
}

#[test]
fn plan_hash_is_stable_and_apply_check_catches_a_change() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(2048);
    let cat = MemoryCatalog::new().with(fixture("postgres"));
    let a = plan(&rt, &s, &fixture("starbase"), &cat, &target()).unwrap();
    let b = plan(&rt, &s, &fixture("starbase"), &cat, &target()).unwrap();
    assert_eq!(a.sha256(), b.sha256());
    assert_eq!(a.sha256().len(), 64);
    verify_plan(&b, &a.sha256()).unwrap();

    // a newer postgres in the catalog between showing and signing: the fresh plan differs
    let newer = edited("postgres", |v| v["version"] = json!("17.3.0"));
    let cat2 = MemoryCatalog::new().with(fixture("postgres")).with(newer);
    let c = plan(&rt, &s, &fixture("starbase"), &cat2, &target()).unwrap();
    assert_eq!(c.containers[0].version, "17.3.0");
    assert_eq!(verify_plan(&c, &a.sha256()), Err(Refusal::PlanChanged));
}

#[test]
fn installed_postgres_is_reused_not_reinstalled() {
    let (_d, s) = store();
    install_state(&s, "postgres", &fixture("postgres"));
    let rt = FakeRuntime::with_memory(2048);
    let p = plan(&rt, &s, &fixture("starbase"), &MemoryCatalog::new(), &target()).unwrap();
    let images: Vec<&str> = p.images.iter().map(|i| i.service.as_str()).collect();
    assert_eq!(images, ["starbase"]);
    assert_eq!(p.bindings[0].provider, "postgres");
    assert_eq!(p.bindings[0].action, BindingAction::Provision);
    assert!(p.networks.contains(&"bos-postgres".to_string()));
    // the installed postgres's minimum is out of the free memory
    assert_eq!(p.fit.unwrap().free_mb, 2048 - 128);
}

#[test]
fn installed_provider_outside_the_range_is_refused() {
    let (_d, s) = store();
    install_state(&s, "postgres", &edited("postgres", |v| v["version"] = json!("15.4.0")));
    let rt = FakeRuntime::with_memory(2048);
    let cat = MemoryCatalog::new().with(fixture("postgres"));
    assert_eq!(plan(&rt, &s, &fixture("starbase"), &cat, &target()), Err(Refusal::NoProvider));
}

#[test]
fn catalog_pick_is_the_newest_in_range() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(2048);
    let mut cat = MemoryCatalog::new();
    for v in ["16.4.0", "17.2.0", "17.9.1", "18.0.0"] {
        cat.add(edited("postgres", |m| m["version"] = json!(v)));
    }
    let p = plan(&rt, &s, &fixture("starbase"), &cat, &target()).unwrap();
    assert_eq!(p.containers[0].version, "17.9.1");
}

#[test]
fn no_provider_in_catalog_is_refused() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(2048);
    assert_eq!(plan(&rt, &s, &fixture("starbase"), &MemoryCatalog::new(), &target()), Err(Refusal::NoProvider));
    // a provider that does not provide the needed capability
    let no_cap = edited("postgres", |v| {
        v.as_object_mut().unwrap().remove("provides");
    });
    let cat = MemoryCatalog::new().with(no_cap);
    assert_eq!(plan(&rt, &s, &fixture("starbase"), &cat, &target()), Err(Refusal::NoProvider));
}

// ---- cycles refused ----

#[test]
fn a_dependency_cycle_is_refused() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(2048);
    let a = svc("svc-a", "1.0.0", &[("b", "svc-b", ">=1", true)], Some("thing"));
    let b = svc("svc-b", "1.0.0", &[("c", "svc-c", ">=1", true)], Some("thing"));
    let c = svc("svc-c", "1.0.0", &[("a", "svc-a", ">=1", true)], Some("thing"));
    let cat = MemoryCatalog::new().with(a.clone()).with(b).with(c);
    assert_eq!(plan(&rt, &s, &a, &cat, &target()), Err(Refusal::DependencyCycle));
}

#[test]
fn a_self_dependency_and_an_own_instance_cycle_are_refused() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(2048);
    // the manifest check already refuses a self-dependency; the resolver refuses it too if one gets past
    let mut me = svc("svc-a", "1.0.0", &[("b", "svc-b", ">=1", true)], Some("thing"));
    assert!(ServiceManifest::parse(&serde_json::to_string(&me).unwrap().replace("\"svc-b\"", "\"svc-a\"")).is_err());
    me.depends[0].service = "svc-a".into();
    let none = BTreeMap::new();
    assert_eq!(
        battalion_services::resolve(&me, &none, &[], &MemoryCatalog::new().with(me.clone()), "linux/amd64").unwrap_err(),
        Refusal::DependencyCycle
    );
    // shared: false makes new instance ids each step (svc-b-svc-a, ...); the cycle is still caught by service
    let a = svc("svc-a", "1.0.0", &[("b", "svc-b", ">=1", false)], Some("thing"));
    let b = svc("svc-b", "1.0.0", &[("a", "svc-a", ">=1", false)], Some("thing"));
    assert_eq!(plan(&rt, &s, &a, &MemoryCatalog::new().with(a.clone()).with(b), &target()), Err(Refusal::DependencyCycle));
}

#[test]
fn a_diamond_is_not_a_cycle_and_the_shared_provider_comes_once() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(2048);
    let base = svc("base", "2.1.0", &[], Some("thing"));
    let left = svc("left", "1.0.0", &[("b", "base", ">=2", true)], Some("thing"));
    let right = svc("right", "1.0.0", &[("b", "base", "<3", true)], Some("thing"));
    let top = svc("top", "1.0.0", &[("l", "left", ">=1", true), ("r", "right", ">=1", true)], None);
    let cat = MemoryCatalog::new().with(base).with(left).with(right);
    let p = plan(&rt, &s, &top, &cat, &target()).unwrap();
    let order: Vec<&str> = p.containers.iter().map(|c| c.service.as_str()).collect();
    assert_eq!(order, ["base", "left", "right", "top"]);
    assert_eq!(p.bindings.iter().filter(|b| b.provider == "base").count(), 2);
}

#[test]
fn a_shared_provider_must_fit_every_range() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(2048);
    let base = svc("base", "2.1.0", &[], Some("thing"));
    let left = svc("left", "1.0.0", &[("b", "base", ">=2", true)], Some("thing"));
    let top = svc("top", "1.0.0", &[("l", "left", ">=1", true), ("b", "base", "<2", true)], None);
    let cat = MemoryCatalog::new().with(base).with(left);
    assert_eq!(plan(&rt, &s, &top, &cat, &target()), Err(Refusal::NoProvider));
}

#[test]
fn shared_false_gives_an_own_provider_instance() {
    let (_d, s) = store();
    install_state(&s, "postgres", &fixture("postgres"));
    let rt = FakeRuntime::with_memory(2048);
    let own = edited("starbase", |v| v["depends"][0]["shared"] = json!(false));
    let cat = MemoryCatalog::new().with(fixture("postgres"));
    let p = plan(&rt, &s, &own, &cat, &target()).unwrap();
    let containers: Vec<&str> = p.containers.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(containers, ["bos-postgres-starbase", "bos-starbase"]);
    assert_eq!(p.bindings[0].provider, "postgres-starbase");
    assert!(p.networks.contains(&"bos-postgres-starbase".to_string()));
    assert!(p.volumes.iter().any(|v| v.name == "bos-postgres-starbase-data"));
}

// ---- the fit check ----

#[test]
fn fit_check_ok_warn_and_refuse() {
    let cat = MemoryCatalog::new().with(fixture("postgres"));
    // min 320, max 640
    let run = |mem: u64, reserve: u64| {
        let (_d, s) = store();
        let rt = FakeRuntime::with_memory(mem);
        plan(&rt, &s, &fixture("starbase"), &cat, &Target { domain: Some("example.test".into()), reserve_mb: reserve, edge_network: None })
    };
    let ok = run(1024, 0).unwrap();
    assert!(ok.fit.as_ref().unwrap().ok);
    assert!(ok.warnings.is_empty());

    let tight = run(500, 0).unwrap();
    let fit = tight.fit.as_ref().unwrap();
    assert_eq!((fit.need_mb, fit.free_mb, fit.ok), (320, 500, false));
    assert_eq!(tight.warnings.iter().map(|w| w.code.as_str()).collect::<Vec<_>>(), ["low-memory"]);

    assert_eq!(run(300, 0), Err(Refusal::DoesNotFit));
    // the reserve for the OS and Docker counts
    assert_eq!(run(1024, 800), Err(Refusal::DoesNotFit));
    assert!(run(1024, 300).unwrap().fit.unwrap().free_mb == 724);
}

#[test]
fn fit_check_counts_installed_services() {
    let (_d, s) = store();
    // 900 MB of installed minimums on a 1 GB target
    let big = edited("postgres", |v| {
        v["id"] = json!("bigdb");
        v["resources"] = json!({"memoryMb": 900, "memoryMinMb": 900});
    });
    install_state(&s, "bigdb", &big);
    let rt = FakeRuntime::with_memory(1024);
    let cat = MemoryCatalog::new().with(fixture("postgres"));
    assert_eq!(plan(&rt, &s, &fixture("starbase"), &cat, &target()), Err(Refusal::DoesNotFit));
}

// ---- other plan refusals ----

#[test]
fn platform_and_names_and_placeholders() {
    let cat = MemoryCatalog::new().with(fixture("postgres"));
    // starbase is amd64 only
    let (_d, s) = store();
    let arm = FakeRuntime::new(RuntimeInfo { os: "linux".into(), arch: "arm64".into(), total_memory_mb: 2048, engine_version: "f".into() });
    assert_eq!(plan(&arm, &s, &fixture("starbase"), &cat, &target()), Err(Refusal::PlatformUnsupported));

    // a container named bos-starbase that another manager (or a person) made: never touched
    let rt = FakeRuntime::with_memory(2048);
    rt.add_foreign("bos-starbase", Labels::new(), ContainerStatus::Running);
    assert_eq!(plan(&rt, &s, &fixture("starbase"), &cat, &target()), Err(Refusal::NameConflict));
    let rt = FakeRuntime::with_memory(2048);
    rt.add_foreign("bos-postgres", names::labels("another-instance", "postgres", "17.2.0", "r1"), ContainerStatus::Exited);
    assert_eq!(plan(&rt, &s, &fixture("starbase"), &cat, &target()), Err(Refusal::NameConflict));

    // no target domain: ${proxy.url} has no value, and the plan fails rather than filling ""
    let rt = FakeRuntime::with_memory(2048);
    assert_eq!(plan(&rt, &s, &fixture("starbase"), &cat, &Target::default()), Err(Refusal::UnknownPlaceholder));
    // a ${dep.db.<key>} the provider does not output
    let bad = edited("starbase", |v| v["env"]["X"] = json!("${dep.db.nope}"));
    assert_eq!(plan(&rt, &s, &bad, &cat, &target()), Err(Refusal::UnknownPlaceholder));
    // a provider template naming a param the dependent does not pass
    let fewer = edited("starbase", |v| {
        v["depends"][0]["params"].as_object_mut().unwrap().remove("user");
    });
    assert_eq!(plan(&rt, &s, &fewer, &cat, &target()), Err(Refusal::UnknownPlaceholder));
}

#[test]
fn already_installed_and_unsigned_warning() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(2048);
    install_state(&s, "postgres", &fixture("postgres"));
    assert_eq!(plan(&rt, &s, &fixture("postgres"), &MemoryCatalog::new(), &target()), Err(Refusal::AlreadyInstalled));

    let unsigned = edited("starbase", |v| {
        v.as_object_mut().unwrap().remove("signature");
    });
    let p = plan(&rt, &s, &unsigned, &MemoryCatalog::new(), &target()).unwrap();
    assert_eq!(p.warnings.iter().map(|w| w.code.as_str()).collect::<Vec<_>>(), ["unsigned-image"]);
    assert!(!p.images[0].signed);
}

#[test]
fn kept_secrets_existing_bindings_and_ask_hashes() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(2048);
    install_state(&s, "postgres", &fixture("postgres"));
    s.write_secrets("starbase", &[("admin_api_key".to_string(), "v".to_string())].into_iter().collect()).unwrap();
    s.write_bindings(&[StoredBinding {
        dependent: "starbase".into(),
        alias: "db".into(),
        provider: "postgres".into(),
        capability: "database".into(),
        params: Default::default(),
    }])
    .unwrap();
    let ask = edited("starbase", |v| v["secrets"].as_array_mut().unwrap().push(json!({"name": "smtp_password", "ask": {"label": "SMTP"}, "as": "env:SMTP_PASSWORD"})));
    let asked: BTreeMap<(String, String), String> = [(("starbase".to_string(), "smtp_password".to_string()), "ab".repeat(32))].into_iter().collect();
    let cat = MemoryCatalog::new();
    let t = target();
    let (p, _) = plan_install(&rt, &s, &PlanInput { manifest: &ask, catalog: &cat, target: &t, asked: &asked }).unwrap();
    let by_name: BTreeMap<&str, (SecretAction, Option<&String>)> = p.secrets.iter().map(|x| (x.name.as_str(), (x.action, x.value_sha256.as_ref()))).collect();
    assert_eq!(by_name["admin_api_key"].0, SecretAction::Keep);
    assert_eq!(by_name["session_secret"].0, SecretAction::Generate);
    assert_eq!(by_name["smtp_password"], (SecretAction::Ask, Some(&"ab".repeat(32))));
    assert_eq!(p.bindings[0].action, BindingAction::Keep);
    // a different typed value changes the hash a device signs
    let asked2: BTreeMap<(String, String), String> = [(("starbase".to_string(), "smtp_password".to_string()), "cd".repeat(32))].into_iter().collect();
    let (p2, _) = plan_install(&rt, &s, &PlanInput { manifest: &ask, catalog: &cat, target: &t, asked: &asked2 }).unwrap();
    assert_ne!(p.sha256(), p2.sha256());
}

#[test]
fn docker_down_is_runtime_unavailable() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(2048);
    rt.set_unavailable(true);
    let cat = MemoryCatalog::new().with(fixture("postgres"));
    assert_eq!(plan(&rt, &s, &fixture("starbase"), &cat, &target()), Err(Refusal::RuntimeUnavailable));
}

// ---- the state store ----

#[test]
fn state_store_layout_and_instance_id() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("state");
    let id = {
        let s = StateStore::open(&root).unwrap();
        s.instance_id().unwrap()
    };
    assert_eq!(id.len(), 36);
    assert_eq!(&id[14..15], "4");
    // made once: reopening keeps it
    let s = StateStore::open(&root).unwrap();
    assert_eq!(s.instance_id().unwrap(), id);
    let mut settings = serde_json::Map::new();
    settings.insert("domain".into(), json!("example.test"));
    s.set_settings(settings).unwrap();
    assert_eq!(s.instance_id().unwrap(), id);
    assert_eq!(s.manager().unwrap().settings["domain"], json!("example.test"));

    install_state(&s, "postgres", &fixture("postgres"));
    assert!(root.join("services/postgres/installed.json").is_file());
    assert!(root.join("services/postgres/manifest.json").is_file());
    let all = s.installed_all().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].2, fixture("postgres"));
    s.keep_previous("postgres").unwrap();
    assert_eq!(s.previous_manifest("postgres").unwrap(), Some(fixture("postgres")));

    let mut sec = BTreeMap::new();
    sec.insert("superuser_password".to_string(), "x".repeat(32));
    s.write_secrets("postgres", &sec).unwrap();
    assert_eq!(s.secrets("postgres").unwrap(), sec);
    assert!(root.join("secrets/postgres.json").is_file());

    // a path-like id is never used as a folder name
    assert!(s.installed("../x").is_err());
    assert!(s.secrets("..").is_err());

    s.remove_service("postgres").unwrap();
    s.remove_secrets("postgres").unwrap();
    assert!(s.service_ids().unwrap().is_empty());
    assert!(s.secrets("postgres").unwrap().is_empty());

    // a corrupt installed.json is an error, never "not installed"
    std::fs::create_dir_all(root.join("services/broken")).unwrap();
    std::fs::write(root.join("services/broken/installed.json"), "{not json").unwrap();
    assert!(s.installed("broken").is_err());
}

#[test]
fn state_store_lock_journal_and_audit_chain() {
    let (_d, s) = store();
    let held = s.lock().unwrap();
    assert_eq!(s.lock().unwrap_err(), Refusal::Busy);
    drop(held);
    s.lock().unwrap();

    let mut j = s.journal().unwrap();
    let tx = j.begin("starbase", "install", "").unwrap();
    j.step(tx, "pull").unwrap();
    let pending = s.journal().unwrap().pending().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].steps, ["pull"]);
    j.commit(tx).unwrap();
    assert!(s.journal().unwrap().pending().unwrap().is_empty());

    let line = |op: &str| AuditLine {
        seq: 0,
        at: 0,
        actor: "local".into(),
        op: op.into(),
        subject: "starbase".into(),
        rid: None,
        plan_sha256: Some("ab".repeat(32)),
        outcome: "ok".into(),
        refusal: None,
        prev_hash: String::new(),
        hash: String::new(),
    };
    let a = s.audit_append(line("install")).unwrap();
    let b = s.audit_append(line("stop")).unwrap();
    assert_eq!((a.seq, b.seq), (1, 2));
    assert_eq!(b.prev_hash, a.hash);
    assert_eq!(s.audit_verify().unwrap(), Ok(()));
    // tamper with the first line: the chain breaks there
    let path = s.root().join("audit.jsonl");
    let text = std::fs::read_to_string(&path).unwrap().replacen("\"install\"", "\"remove\"", 1);
    std::fs::write(&path, text).unwrap();
    assert_eq!(s.audit_verify().unwrap(), Err(1));
}

// ---- the fake runtime behaves like Docker where the engine relies on it ----

fn spec(name: &str, image: &ImageRef, volume: Option<&str>) -> ContainerSpec {
    ContainerSpec {
        name: name.into(),
        image: image.clone(),
        labels: names::labels("inst", "svc", "1.0.0", "r1"),
        env: Default::default(),
        command: None,
        entrypoint: None,
        user: None,
        ports: vec![],
        volumes: volume.map(|v| VolumeMount { volume: v.into(), target: "/data".into(), read_only: false }).into_iter().collect(),
        tmpfs: vec![],
        networks: vec![],
        network_alias: None,
        memory_mb: Some(64),
        cpus: None,
        cap_add: vec![],
        read_only_root: false,
        restart: RestartPolicy::UnlessStopped,
        healthcheck: None,
        stop_timeout_ms: None,
    }
}

#[test]
fn fake_runtime_semantics() {
    let rt = FakeRuntime::default();
    let img = ImageRef { repository: "example.test/svc".into(), digest: digest('b') };
    // create needs the image pulled
    assert_eq!(rt.create(&spec("bos-svc", &img, None)).unwrap_err().kind, RuntimeErrorKind::NotFound);
    assert_eq!(rt.pull(&img, None).unwrap(), img.digest);

    // a registry serving another digest
    let other = ImageRef { repository: "example.test/other".into(), digest: digest('c') };
    rt.serve_digest(&other, &digest('d'));
    assert_eq!(rt.pull(&other, None).unwrap_err().kind, RuntimeErrorKind::DigestMismatch);

    assert!(rt.ensure_volume("bos-svc-data", &Labels::new()).unwrap().created);
    assert!(!rt.ensure_volume("bos-svc-data", &Labels::new()).unwrap().created);
    let id = rt.create(&spec("bos-svc", &img, Some("bos-svc-data"))).unwrap();
    assert_eq!(rt.create(&spec("bos-svc", &img, None)).unwrap_err().kind, RuntimeErrorKind::Conflict);
    rt.start(&id).unwrap();
    assert_eq!(rt.list(&Default::default()).unwrap().len(), 1);
    assert_eq!(rt.remove(&id).unwrap_err().kind, RuntimeErrorKind::Conflict);
    rt.stop(&id, 1000).unwrap();
    assert!(rt.list(&Default::default()).unwrap().is_empty());
    let mut f = battalion_services_api::runtime::ListFilter { all: true, labels: Labels::new() };
    f.labels.insert(names::LABEL_INSTANCE.into(), "inst".into());
    assert_eq!(rt.list(&f).unwrap().len(), 1);
    rt.rename(&id, "bos-svc-prev").unwrap();
    assert_eq!(rt.inspect("bos-svc-prev").unwrap().id, id);
    // a volume in use is not removed; remove never removes volumes
    assert_eq!(rt.remove_volume("bos-svc-data").unwrap_err().kind, RuntimeErrorKind::Conflict);
    rt.remove(&id).unwrap();
    assert_eq!(rt.volume_names(), ["bos-svc-data"]);
    rt.remove_volume("bos-svc-data").unwrap();

    // an injected failure answers once
    rt.fail_next("start", RuntimeErrorKind::Timeout);
    let id = rt.create(&spec("bos-svc", &img, None)).unwrap();
    assert_eq!(rt.start(&id).unwrap_err().kind, RuntimeErrorKind::Timeout);
    rt.start(&id).unwrap();
    assert!(rt.calls().iter().any(|c| *c == format!("pull example.test/svc@sha256:{}", "b".repeat(64))));
}
