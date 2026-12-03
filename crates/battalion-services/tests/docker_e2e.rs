// SPDX-License-Identifier: MPL-2.0
//! CM-A4 opt-in e2e against a real Docker engine (Docker Desktop on Windows, the socket on Linux):
//!
//! ```text
//! BOS_DOCKER_IT=1 cargo test -p battalion-services --test docker_e2e -- --ignored --nocapture
//! ```
//!
//! - a local `registry:2` (`bos-test-a4-registry`, a random loopback port) serves two images built here from
//!   `postgres:16-alpine`, so every pull is a real pull by digest;
//! - install starbase-test + postgres, remove them with and without data;
//! - a crash at each journal step of the install is undone at the next start, and a crash at each step of the remove
//!   is finished.
//!
//! Every object it makes is named `bos-test-a4-*` (service ids `test-a4-*`), and everything with that prefix is
//! removed at the end, also when an assertion fails. It binds no fixed host port.

use battalion_docker::DockerRuntime;
use battalion_services::executor::{Engine, EngineSettings, InstallRequest};
use battalion_services::planner::Target;
use battalion_services::resolver::MemoryCatalog;
use battalion_services::state::StateStore;
use battalion_services_api::runtime::{ContainerRuntime, ContainerStatus, HealthStatus};
use battalion_services_api::{schemas, Refusal, ServiceManifest};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::process::Command;

const PREFIX: &str = "bos-test-a4-";
const REGISTRY: &str = "bos-test-a4-registry";
const BASE: &str = "postgres:16-alpine";
const PG: &str = "test-a4-postgres";
const SB: &str = "test-a4-starbase";

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().expect("docker CLI");
    assert!(out.status.success(), "docker {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn docker_quiet(args: &[&str]) -> String {
    Command::new("docker").args(args).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

/// Removes every `bos-test-a4-*` container, volume and network and the images pushed under `bos-test-a4/`, on
/// success and on panic. Name-prefix only.
struct Cleanup;
impl Drop for Cleanup {
    fn drop(&mut self) {
        for c in docker_quiet(&["ps", "-a", "--filter", &format!("name={PREFIX}"), "--format", "{{.Names}}"]).lines() {
            if c.starts_with(PREFIX) {
                docker_quiet(&["rm", "-f", c]);
            }
        }
        for v in docker_quiet(&["volume", "ls", "-q", "--filter", &format!("name={PREFIX}")]).lines() {
            if v.starts_with(PREFIX) {
                docker_quiet(&["volume", "rm", v]);
            }
        }
        for n in docker_quiet(&["network", "ls", "--format", "{{.Name}}", "--filter", &format!("name={PREFIX}")]).lines() {
            if n.starts_with(PREFIX) {
                docker_quiet(&["network", "rm", n]);
            }
        }
        // By image id: an untagged image pulled by digest may show no digest in `docker images`.
        for line in docker_quiet(&["images", "--format", "{{.Repository}} {{.ID}}"]).lines() {
            if let Some((repo, id)) = line.split_once(' ') {
                if repo.contains("/bos-test-a4/") {
                    docker_quiet(&["rmi", "-f", id]);
                }
            }
        }
    }
}

/// Build `FROM postgres:16-alpine` with a label (a distinct digest), push it to the local registry, answer
/// (repository, digest) and drop the local tag.
fn build_and_push(dir: &std::path::Path, port: &str, name: &str) -> (String, String) {
    let ctx = dir.join(name);
    std::fs::create_dir_all(&ctx).unwrap();
    std::fs::write(ctx.join("Dockerfile"), format!("FROM {BASE}\nLABEL org.battalionos.test=\"a4-{name}\"\n")).unwrap();
    let repo = format!("localhost:{port}/bos-test-a4/{name}");
    let tag = format!("{repo}:e2e");
    docker(&["build", "-q", "-t", &tag, ctx.to_str().unwrap()]);
    docker(&["push", "-q", &tag]);
    let rd = docker(&["inspect", "--format", "{{range .RepoDigests}}{{println .}}{{end}}", &tag]);
    let digest = rd.lines().find_map(|l| l.strip_prefix(&format!("{repo}@"))).expect("repo digest").to_string();
    docker_quiet(&["rmi", &tag]);
    (repo, digest)
}

fn postgres_manifest(repo: &str, digest: &str) -> ServiceManifest {
    let (_, text) = schemas::fixtures::ALL.iter().find(|(n, _)| *n == "postgres").unwrap();
    let mut v: Value = serde_json::from_str(text).unwrap();
    v["id"] = json!(PG);
    v["version"] = json!("16.4.0");
    v["stateSchema"] = json!(16);
    v["image"] = json!({ "ref": repo, "digest": digest, "platforms": ["linux/amd64", "linux/arm64"] });
    v.as_object_mut().unwrap().remove("signature");
    // Over TCP: the image's first-run init server listens on the socket only, so this is healthy only once the real
    // server is up.
    v["health"] = json!({ "exec": ["pg_isready", "-U", "postgres", "-h", "127.0.0.1"], "intervalMs": 1000, "timeoutMs": 3000, "retries": 30, "startPeriodMs": 30000 });
    let outputs = &mut v["provides"]["database"]["outputs"];
    outputs["host"] = json!(PG);
    outputs["url"] = json!(format!("postgres://${{params.user}}:${{binding.password}}@{PG}:5432/${{params.database}}"));
    ServiceManifest::from_value(v).unwrap()
}

/// A stand-in for StarbaseCMS: healthy only when its `DATABASE_URL` (the provisioned role, password and database)
/// answers and its generated secret is in the environment.
fn starbase_manifest(repo: &str, digest: &str) -> ServiceManifest {
    ServiceManifest::from_value(json!({
        "schema": 1, "id": SB, "name": "Starbase (test)", "version": "1.0.0",
        "image": { "ref": repo, "digest": digest, "platforms": ["linux/amd64", "linux/arm64"] },
        "depends": [ { "alias": "db", "service": PG, "version": ">=16 <18", "needs": "database", "params": { "database": "starbase", "user": "starbase" } } ],
        "ports": [ { "name": "http", "container": 3000, "expose": "loopback" } ],
        "volumes": [ { "name": "uploads", "mount": "/app/uploads", "backup": true } ],
        "secrets": [ { "name": "admin_api_key", "generate": { "bytes": 32 }, "as": "env:STARBASE_ADMIN_KEY" } ],
        "env": { "DATABASE_URL": "${dep.db.url}" },
        "run": { "user": "70:70", "readOnlyRoot": true, "tmpfs": ["/tmp"], "command": ["sh", "-c", "trap 'exit 0' TERM; while true; do sleep 1; done"], "stopTimeoutMs": 5000 },
        "health": { "exec": ["sh", "-c", "test -n \"$STARBASE_ADMIN_KEY\" && psql \"$DATABASE_URL\" -tAc 'select 1' | grep -q 1"], "intervalMs": 1000, "timeoutMs": 3000, "retries": 20, "startPeriodMs": 20000 },
        "resources": { "memoryMb": 128, "memoryMinMb": 64 }
    }))
    .unwrap()
}

struct World {
    rt: DockerRuntime,
    state: StateStore,
    catalog: MemoryCatalog,
    starbase: ServiceManifest,
    postgres: ServiceManifest,
}

impl World {
    fn engine(&self) -> Engine<'_> {
        Engine::new(&self.rt, &self.state, Target { domain: None, reserve_mb: 0, edge_network: None })
            .unwrap()
            .with_settings(EngineSettings { health_poll_ms: 300, ..EngineSettings::default() })
    }

    fn install_with(&self, e: &Engine, m: &ServiceManifest) -> Result<battalion_services::InstallReport, Refusal> {
        let asked = BTreeMap::new();
        let req = InstallRequest { manifest: m, manifest_json: None, catalog: &self.catalog, asked: &asked };
        let sha = e.plan_install(&req)?.sha256();
        e.install(&req, &sha, "e2e-device")
    }

    fn install(&self, m: &ServiceManifest) {
        self.install_with(&self.engine(), m).unwrap_or_else(|r| panic!("install {}: {r:?}", m.id));
    }

    fn remove_with(&self, e: &Engine, id: &str, delete_data: bool) -> Result<battalion_services::RemoveReport, Refusal> {
        let sha = e.plan_remove(id, delete_data)?.sha256();
        e.remove(id, delete_data, &sha, "e2e-device")
    }

    fn remove(&self, id: &str, delete_data: bool) {
        self.remove_with(&self.engine(), id, delete_data).unwrap_or_else(|r| panic!("remove {id}: {r:?}"));
    }

    fn healthy(&self, id: &str) -> bool {
        self.rt.inspect(&format!("bos-{id}")).is_ok_and(|i| i.status == ContainerStatus::Running && i.health == HealthStatus::Healthy)
    }

    /// Whether postgres holds the `starbase` database.
    fn has_database(&self) -> bool {
        let argv: Vec<String> = ["psql", "-U", "postgres", "-tAc", "select 1 from pg_database where datname='starbase'"].iter().map(|s| s.to_string()).collect();
        let r = self.rt.exec(&format!("bos-{PG}"), &argv, 30_000).unwrap();
        assert_eq!(r.exit_code, 0);
        String::from_utf8_lossy(&r.stdout).trim() == "1"
    }

    fn pending(&self) -> usize {
        self.state.journal().unwrap().pending().unwrap().len()
    }

    fn last_tx_steps(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.state.root().join("journal.jsonl")).unwrap();
        let lines: Vec<Value> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        let tx = lines.iter().rev().find(|l| l["kind"] == "begin").unwrap()["tx"].clone();
        lines.iter().filter(|l| l["kind"] == "step" && l["tx"] == tx).map(|l| l["step"].as_str().unwrap().to_string()).collect()
    }
}

fn containers() -> Vec<String> {
    let mut v: Vec<String> = docker_quiet(&["ps", "-a", "--filter", &format!("name={PREFIX}"), "--format", "{{.Names}}"])
        .lines()
        .filter(|n| n.starts_with(PREFIX) && *n != REGISTRY)
        .map(str::to_string)
        .collect();
    v.sort();
    v
}

fn volumes() -> Vec<String> {
    let mut v: Vec<String> = docker_quiet(&["volume", "ls", "-q", "--filter", &format!("name={PREFIX}")]).lines().filter(|n| n.starts_with(PREFIX)).map(str::to_string).collect();
    v.sort();
    v
}

fn crash<T>(f: impl FnOnce() -> T) {
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    assert!(r.is_err(), "the crash point was not reached");
}

#[test]
#[ignore = "needs a Docker engine: BOS_DOCKER_IT=1 cargo test -p battalion-services --test docker_e2e -- --ignored"]
fn install_remove_and_crash_recovery_against_docker() {
    if std::env::var("BOS_DOCKER_IT").as_deref() != Ok("1") {
        eprintln!("skipped: set BOS_DOCKER_IT=1 to run against Docker");
        return;
    }
    let _cleanup = Cleanup;
    drop(Cleanup); // a clean slate if an earlier run was killed
    let tmp = tempfile::tempdir().unwrap();

    // the local registry on a random loopback port, and two images in it
    docker(&["run", "-d", "--name", REGISTRY, "-p", "127.0.0.1:0:5000", "registry:2"]);
    let port = docker(&["port", REGISTRY, "5000/tcp"]).lines().next().unwrap().rsplit(':').next().unwrap().to_string();
    let (pg_repo, pg_digest) = build_and_push(tmp.path(), &port, "postgres");
    let (sb_repo, sb_digest) = build_and_push(tmp.path(), &port, "starbase-test");
    assert_ne!(pg_digest, sb_digest);
    println!("PASS registry on 127.0.0.1:{port}: {pg_repo}@{pg_digest}, {sb_repo}@{sb_digest}");

    let postgres = postgres_manifest(&pg_repo, &pg_digest);
    let w = World {
        rt: DockerRuntime::connect_local().unwrap(),
        state: StateStore::open(tmp.path().join("state")).unwrap(),
        catalog: MemoryCatalog::new().with(postgres.clone()),
        starbase: starbase_manifest(&sb_repo, &sb_digest),
        postgres,
    };
    w.rt.ping().expect("engine answers");

    // ---- install starbase-test: postgres comes along, the database is provisioned, both are healthy ----
    w.install(&w.starbase);
    let install_steps = w.last_tx_steps();
    assert!(w.healthy(PG) && w.healthy(SB));
    assert!(w.has_database());
    let i = w.rt.inspect(&format!("bos-{SB}")).unwrap();
    assert_eq!(i.image_digest.as_deref(), Some(sb_digest.as_str()));
    let p = i.ports.iter().find(|p| p.container == 3000).unwrap();
    assert_eq!(p.host_ip.as_deref(), Some("127.0.0.1"));
    assert!(p.host_port.is_some_and(|x| x > 0));
    assert_eq!(containers(), [format!("bos-{PG}"), format!("bos-{SB}")]);
    println!("PASS install by digest: {} steps, starbase-test reached its provisioned database", install_steps.len());

    // ---- remove without data, reinstall on the kept data, remove with data ----
    w.remove(SB, false);
    assert_eq!(containers(), [format!("bos-{PG}")]);
    assert!(volumes().contains(&format!("bos-{SB}-uploads")));
    assert!(w.has_database(), "kept");
    w.install(&w.starbase);
    assert!(w.healthy(SB), "the kept binding and password still work");
    println!("PASS remove without data (volume, secrets, database kept) and reinstall");

    w.remove(SB, true);
    assert!(!w.has_database(), "deprovisioned");
    assert_eq!(containers(), [format!("bos-{PG}")]);
    assert!(!volumes().contains(&format!("bos-{SB}-uploads")));
    w.remove(PG, true);
    assert!(containers().is_empty(), "{:?}", containers());
    assert!(volumes().is_empty(), "{:?}", volumes());
    assert!(w.state.service_ids().unwrap().is_empty() && w.state.bindings().unwrap().is_empty());
    println!("PASS remove with data (database dropped, volumes and secrets deleted)");

    // Hide only the deliberate crash-point panics; a real assertion still prints.
    let prev_hook = std::sync::Arc::new(std::panic::take_hook());
    let inner = prev_hook.clone();
    std::panic::set_hook(Box::new(move |info| {
        let msg = info.payload().downcast_ref::<String>().cloned().unwrap_or_default();
        if !msg.starts_with("crash point ") {
            inner(info);
        }
    }));
    // `BOS_A4_FROM_STEP=<step>`: start the install crash loop at that step (a quicker rerun).
    let from = std::env::var("BOS_A4_FROM_STEP").ok();
    let start = from.as_ref().and_then(|f| install_steps.iter().position(|s| s == f)).unwrap_or(0);

    // ---- a crash at each install step is undone at the next start ----
    for step in &install_steps[start..] {
        crash(|| w.install_with(&w.engine().kill_at(step), &w.starbase));
        assert_eq!(w.pending(), 1, "{step}");
        let rec = w.engine().recover().unwrap_or_else(|r| panic!("{step}: recover {r:?}"));
        assert_eq!((rec.len(), rec[0].outcome.as_str()), (1, "install-undone"), "{step}");
        assert!(containers().is_empty(), "{step}: {:?}", containers());
        assert!(volumes().is_empty(), "{step}: {:?}", volumes());
        assert!(w.state.service_ids().unwrap().is_empty() && w.state.bindings().unwrap().is_empty(), "{step}");
        assert!(w.state.secrets(PG).unwrap().is_empty() && w.state.secrets(SB).unwrap().is_empty(), "{step}");
        assert_eq!(w.pending(), 0, "{step}");
        println!("PASS crash at install step {step}: undone");
    }

    // ---- a crash at each remove step is finished at the next start ----
    w.install(&w.starbase);
    w.remove(SB, true);
    let remove_steps = w.last_tx_steps();
    for step in &remove_steps {
        w.install(&w.starbase);
        crash(|| w.remove_with(&w.engine().kill_at(step), SB, true));
        let rec = w.engine().recover().unwrap_or_else(|r| panic!("{step}: recover {r:?}"));
        assert_eq!((rec.len(), rec[0].outcome.as_str()), (1, "remove-finished"), "{step}");
        assert_eq!(containers(), [format!("bos-{PG}")], "{step}");
        assert!(!volumes().contains(&format!("bos-{SB}-uploads")), "{step}");
        assert!(!w.has_database(), "{step}");
        assert_eq!(w.state.service_ids().unwrap(), [PG.to_string()], "{step}");
        assert_eq!(w.pending(), 0, "{step}");
        println!("PASS crash at remove step {step}: finished");
    }
    let _ = std::panic::take_hook();
    drop(prev_hook);

    w.remove(PG, true);
    assert!(containers().is_empty() && volumes().is_empty());
    assert!(w.state.audit_verify().unwrap().is_ok());
    let _ = &w.postgres;
    println!("PASS audit chain holds over {} lines", w.state.audit().unwrap().len());
}
