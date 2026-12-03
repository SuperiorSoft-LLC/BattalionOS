// SPDX-License-Identifier: MPL-2.0
//! CM-A5 opt-in e2e against a real Docker engine:
//!
//! ```text
//! BOS_DOCKER_IT=1 cargo test -j 2 -p battalion-services --test update_docker -- --ignored --nocapture
//! ```
//!
//! A local `registry:2` (`bos-test-a5-registry`, a random loopback port) serves the app images and the backup helper,
//! so every pull is a real pull by digest. The app keeps a data-format marker in its `backup: true` volume, and each
//! version is healthy only when it can read the format it knows:
//!
//! - a broken next version (exits during the settle, or never healthy) rolls back on its own;
//! - a broken next version that bumps `stateSchema` and rewrites the data rolls back and the snapshot is restored
//!   (the old version is healthy again only because its data format came back);
//! - manual rollback, without and with a restore.
//!
//! Every object it makes is named `bos-test-a5-*` (service id `test-a5-app`) and is removed at the end, also when an
//! assertion fails. It binds no fixed host port.

use battalion_docker::DockerRuntime;
use battalion_services::backup::BackupConfig;
use battalion_services::executor::{Engine, EngineSettings, InstallRequest, UpdateOutcome, UpdateRequest};
use battalion_services::planner::Target;
use battalion_services::resolver::MemoryCatalog;
use battalion_services::state::StateStore;
use battalion_services_api::runtime::{ContainerRuntime, ContainerStatus, HealthStatus, ImageRef};
use battalion_services_api::{Refusal, ServiceManifest};
use serde_json::json;
use std::collections::BTreeMap;
use std::process::Command;

const PREFIX: &str = "bos-test-a5-";
const REGISTRY: &str = "bos-test-a5-registry";
const BASE: &str = "alpine:3.20";
const APP: &str = "test-a5-app";
const C: &str = "bos-test-a5-app";

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().expect("docker CLI");
    assert!(out.status.success(), "docker {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn docker_quiet(args: &[&str]) -> String {
    Command::new("docker").args(args).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

/// Removes every `bos-test-a5-*` container and volume and the images pushed under `bos-test-a5/`. Name-prefix only.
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
        for line in docker_quiet(&["images", "--format", "{{.Repository}} {{.ID}}"]).lines() {
            if let Some((repo, id)) = line.split_once(' ') {
                if repo.contains("/bos-test-a5/") {
                    docker_quiet(&["rmi", "-f", id]);
                }
            }
        }
    }
}

/// `FROM alpine` with a label (a distinct digest), pushed to the local registry: (repository, digest).
fn build_and_push(dir: &std::path::Path, port: &str, name: &str) -> (String, String) {
    let ctx = dir.join(name);
    std::fs::create_dir_all(&ctx).unwrap();
    std::fs::write(ctx.join("Dockerfile"), format!("FROM {BASE}\nLABEL org.battalionos.test=\"a5-{name}\"\n")).unwrap();
    let repo = format!("localhost:{port}/bos-test-a5/{name}");
    let tag = format!("{repo}:e2e");
    docker(&["build", "-q", "-t", &tag, ctx.to_str().unwrap()]);
    docker(&["push", "-q", &tag]);
    let rd = docker(&["inspect", "--format", "{{range .RepoDigests}}{{println .}}{{end}}", &tag]);
    let digest = rd.lines().find_map(|l| l.strip_prefix(&format!("{repo}@"))).expect("repo digest").to_string();
    docker_quiet(&["rmi", &tag]);
    (repo, digest)
}

const LOOP: &str = "trap 'exit 0' TERM; while true; do sleep 1; done";

/// One app version: `format` is the stateSchema; `cmd` runs in the container; healthy while `health` passes.
fn app(image: &(String, String), version: &str, schema: u32, cmd: &str, health: &str) -> ServiceManifest {
    ServiceManifest::from_value(json!({
        "schema": 1, "id": APP, "name": "A5 app", "version": version, "stateSchema": schema,
        "image": { "ref": image.0, "digest": image.1, "platforms": ["linux/amd64", "linux/arm64"] },
        "volumes": [ { "name": "data", "mount": "/data", "backup": true } ],
        "run": { "command": ["sh", "-c", cmd], "stopTimeoutMs": 2000 },
        "health": { "exec": ["sh", "-c", health], "intervalMs": 1000, "timeoutMs": 2000, "retries": 2, "startPeriodMs": 0 },
        "resources": { "memoryMb": 64, "memoryMinMb": 16 },
        "update": { "strategy": "recreate", "settleMs": 8000 }
    }))
    .unwrap()
}

/// v1 knows data format 1: it writes it on first start and is healthy only when it reads it.
fn v1(img: &(String, String), version: &str) -> ServiceManifest {
    app(img, version, 1, &format!("[ -f /data/format ] || echo 1 > /data/format; {LOOP}"), "grep -qx 1 /data/format")
}

struct World {
    rt: DockerRuntime,
    state: StateStore,
    catalog: MemoryCatalog,
    backups: BackupConfig,
}

impl World {
    fn engine(&self) -> Engine<'_> {
        Engine::new(&self.rt, &self.state, Target { domain: None, reserve_mb: 0, edge_network: None })
            .unwrap()
            .with_settings(EngineSettings { health_poll_ms: 300, health_grace_ms: 3_000, ..EngineSettings::default() })
            .with_backups(self.backups.clone())
    }

    fn install(&self, m: &ServiceManifest) {
        let asked = BTreeMap::new();
        let req = InstallRequest { manifest: m, manifest_json: None, catalog: &self.catalog, asked: &asked };
        let e = self.engine();
        let sha = e.plan_install(&req).unwrap().sha256();
        e.install(&req, &sha, "e2e-device").unwrap_or_else(|r| panic!("install: {r:?}"));
    }

    fn update(&self, m: &ServiceManifest) -> battalion_services::UpdateReport {
        let e = self.engine();
        let req = UpdateRequest { manifest: m, manifest_json: None, allow: Default::default() };
        let sha = e.plan_update(&req).unwrap_or_else(|r| panic!("plan update {}: {r:?}", m.version)).sha256();
        e.update(&req, &sha, "e2e-device").unwrap_or_else(|r| panic!("update {}: {r:?}", m.version))
    }

    fn rollback(&self) -> battalion_services::RollbackReport {
        let e = self.engine();
        let sha = e.plan_rollback(APP).unwrap_or_else(|r| panic!("plan rollback: {r:?}")).sha256();
        e.rollback(APP, &sha, "e2e-device").unwrap_or_else(|r| panic!("rollback: {r:?}"))
    }

    fn sh(&self, cmd: &str) -> String {
        let r = self.rt.exec(C, &["sh".into(), "-c".into(), cmd.into()], 30_000).unwrap();
        String::from_utf8_lossy(&r.stdout).trim().to_string()
    }

    /// bos-test-a5-app runs `version`, healthy, and the state agrees.
    fn running(&self, version: &str) {
        let i = self.rt.inspect(C).unwrap();
        assert_eq!((i.status, i.health), (ContainerStatus::Running, HealthStatus::Healthy), "{version}");
        assert_eq!(i.labels["org.battalionos.version"], version);
        let st = self.state.installed(APP).unwrap().unwrap();
        assert_eq!((st.version.as_str(), st.container_id.as_str()), (version, i.id.as_str()));
        assert_eq!(self.state.journal().unwrap().pending().unwrap().len(), 0);
    }

    fn audit_has(&self, outcome: &str) -> bool {
        self.state.audit().unwrap().iter().any(|l| l.outcome == outcome)
    }
}

fn app_containers() -> Vec<String> {
    let mut v: Vec<String> = docker_quiet(&["ps", "-a", "--filter", &format!("name={C}"), "--format", "{{.Names}}"]).lines().map(str::to_string).collect();
    v.sort();
    v
}

#[test]
#[ignore = "needs a Docker engine: BOS_DOCKER_IT=1 cargo test -p battalion-services --test update_docker -- --ignored"]
fn update_rollback_and_snapshot_restore_against_docker() {
    if std::env::var("BOS_DOCKER_IT").as_deref() != Ok("1") {
        eprintln!("skipped: set BOS_DOCKER_IT=1 to run against Docker");
        return;
    }
    let _cleanup = Cleanup;
    drop(Cleanup); // a clean slate if an earlier run was killed
    let tmp = tempfile::tempdir().unwrap();

    docker(&["run", "-d", "--name", REGISTRY, "-p", "127.0.0.1:0:5000", "registry:2"]);
    let port = docker(&["port", REGISTRY, "5000/tcp"]).lines().next().unwrap().rsplit(':').next().unwrap().to_string();
    let img1 = build_and_push(tmp.path(), &port, "app-v1");
    let img2 = build_and_push(tmp.path(), &port, "app-v2");
    let helper = build_and_push(tmp.path(), &port, "helper");
    println!("PASS registry on 127.0.0.1:{port}: app-v1, app-v2 and the helper pushed by digest");

    let mut backups = BackupConfig::new(ImageRef { repository: helper.0.clone(), digest: helper.1.clone() });
    backups.backups_volume = format!("{PREFIX}backups");
    backups.helper_prefix = format!("{PREFIX}helper");
    let w = World { rt: DockerRuntime::connect_local().unwrap(), state: StateStore::open(tmp.path().join("state")).unwrap(), catalog: MemoryCatalog::new(), backups };
    w.rt.ping().expect("engine answers");

    w.install(&v1(&img1, "1.0.0"));
    w.running("1.0.0");
    let v1_cid = w.rt.inspect(C).unwrap().id;
    w.sh("echo precious > /data/note");

    // ---- 1. a broken next version (healthy, then exits during the settle) rolls back on its own ----
    let crashy = app(&img2, "1.1.0", 1, "trap 'exit 0' TERM; sleep 4; exit 1", "true");
    let r = w.update(&crashy);
    assert_eq!(r.outcome, UpdateOutcome::RolledBack, "{r:?}");
    assert_eq!((r.reason, r.failed_step.as_deref()), (Some(Refusal::Unhealthy), Some("settle:test-a5-app")));
    assert!(r.backup.is_some(), "update.backup defaults on with a backup volume");
    w.running("1.0.0");
    assert_eq!(w.rt.inspect(C).unwrap().id, v1_cid, "the same old container");
    assert_eq!(w.sh("cat /data/note"), "precious");
    assert_eq!(app_containers(), [C.to_string()]);
    assert!(w.audit_has("rolled-back"));
    println!("PASS broken next version (exits during settle) rolled back on its own");

    // ---- 1b. never healthy: caught at the health step ----
    let sick = app(&img2, "1.1.1", 1, LOOP, "false");
    let r = w.update(&sick);
    assert_eq!((r.outcome, r.failed_step.as_deref()), (UpdateOutcome::RolledBack, Some("health:test-a5-app")), "{r:?}");
    w.running("1.0.0");
    println!("PASS broken next version (never healthy) rolled back on its own");

    // ---- 2. manual rollback, same stateSchema: no restore ----
    let r = w.update(&v1(&img2, "1.2.0"));
    assert_eq!(r.outcome, UpdateOutcome::Updated);
    w.running("1.2.0");
    assert_eq!(app_containers(), [C.to_string(), format!("{C}-prev")]);
    let rb = w.rollback();
    assert_eq!(rb.restored, None);
    w.running("1.0.0");
    assert_eq!(w.rt.inspect(C).unwrap().id, v1_cid);
    assert_eq!(app_containers(), [C.to_string()]);
    assert_eq!(w.sh("cat /data/note"), "precious");
    println!("PASS manual rollback 1.2.0 -> 1.0.0 (same stateSchema, data kept)");

    // ---- 3. a schema bump that rewrites the data, then dies: the snapshot is restored ----
    let migrate_then_die = app(&img2, "2.0.0", 2, "echo 2 > /data/format; rm -f /data/note; trap 'exit 0' TERM; sleep 4; exit 1", "grep -qx 2 /data/format");
    let plan = w.engine().plan_update(&UpdateRequest { manifest: &migrate_then_die, manifest_json: None, allow: Default::default() }).unwrap();
    assert!(plan.backup && plan.warnings.iter().any(|x| x.code == "state-schema-up"));
    let r = w.update(&migrate_then_die);
    assert_eq!(r.outcome, UpdateOutcome::RolledBackRestored, "{r:?}");
    w.running("1.0.0"); // healthy only because format 1 came back
    assert_eq!(w.sh("cat /data/format"), "1");
    assert_eq!(w.sh("cat /data/note"), "precious");
    assert!(w.audit_has("rolled-back-restored"));
    println!("PASS schema bump 1 -> 2 failed during settle: snapshot {} restored, 1.0.0 healthy on format 1", r.backup.unwrap());

    // ---- 4. a good schema bump, then a manual rollback across it: restore, after a backup of the new data ----
    let migrate = app(&img2, "2.1.0", 2, &format!("echo 2 > /data/format; {LOOP}"), "grep -qx 2 /data/format");
    let r = w.update(&migrate);
    assert_eq!(r.outcome, UpdateOutcome::Updated, "{r:?}");
    let snap = r.backup.clone().expect("a snapshot before the schema bump");
    w.running("2.1.0");
    assert_eq!(w.sh("cat /data/format"), "2");
    assert_eq!(w.state.installed(APP).unwrap().unwrap().previous.unwrap().backup_id.as_deref(), Some(snap.as_str()));
    w.sh("echo written-on-v2 > /data/after");
    let plan = w.engine().plan_rollback(APP).unwrap();
    assert!(plan.backup && plan.warnings.iter().any(|x| x.code == "restore-data"));
    let rb = w.rollback();
    assert_eq!(rb.restored.as_deref(), Some(snap.as_str()));
    assert!(rb.backup.is_some(), "the v2 data was backed up before the restore");
    w.running("1.0.0");
    assert_eq!(w.sh("cat /data/format"), "1");
    assert_eq!(w.sh("test -e /data/after && echo yes || echo no"), "no");
    assert_eq!(app_containers(), [C.to_string()]);
    println!("PASS manual rollback 2.1.0 -> 1.0.0 across the schema bump: snapshot {snap} restored (v2 data kept in {})", rb.backup.unwrap());

    // A manual rollback with no previous version is refused.
    assert_eq!(w.engine().plan_rollback(APP).map(|_| ()), Err(Refusal::NoPrevious));
    assert!(w.state.audit_verify().unwrap().is_ok());
    println!("PASS audit chain holds over {} lines", w.state.audit().unwrap().len());
}
