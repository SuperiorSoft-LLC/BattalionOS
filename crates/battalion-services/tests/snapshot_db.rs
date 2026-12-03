// SPDX-License-Identifier: MPL-2.0
//! CM-BKP-1 on the fake runtime: an update of a service whose data is a provisioned Postgres database (plus its backup
//! volumes) snapshots first through the `bos-backup` helper, and a rollback across the data change restores the dump.
//! The real pg_dump/pg_restore run in `scripts/cm-e2e.ps1` step 5.
use battalion_services::backup::{BackupConfig, BackupManifest};
use battalion_services::executor::{Engine, EngineSettings, InstallRequest, SignatureVerifier, UpdateOutcome, UpdateRequest};
use battalion_services::planner::Target;
use battalion_services::resolver::MemoryCatalog;
use battalion_services::state::StateStore;
use battalion_services::FakeRuntime;
use battalion_services_api::plan::VolumeAction;
use battalion_services_api::runtime::{ContainerStatus, ExecResult, HealthStatus, ImageRef};
use battalion_services_api::{schemas, Refusal, ServiceManifest};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

const KEY: &str = "-----BEGIN PUBLIC KEY-----\nMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE\n-----END PUBLIC KEY-----";
const SHA: &str = "abababababababababababababababababababababababababababababababab";

/// Accepts every image, counting the helper checks; refuses the helper when told to.
#[derive(Default)]
struct Verifier {
    helper_checks: AtomicUsize,
    refuse_helper: Mutex<bool>,
}
impl SignatureVerifier for Verifier {
    fn verify(&self, image: &ImageRef, key: &str) -> Result<(), Refusal> {
        if image.repository == helper().repository {
            assert_eq!(key, KEY, "the helper is checked against its own key");
            self.helper_checks.fetch_add(1, Ordering::SeqCst);
            if *self.refuse_helper.lock().unwrap() {
                return Err(Refusal::ImageSignature);
            }
        }
        Ok(())
    }
}

fn digest(c: char) -> String {
    format!("sha256:{}", c.to_string().repeat(64))
}

fn helper() -> ImageRef {
    ImageRef { repository: "example.test/bos/backup".into(), digest: digest('f') }
}

fn backups() -> BackupConfig {
    let map = json!({"backupImage": format!("{}@{}", helper().repository, helper().digest), "backupCosignKey": KEY});
    BackupConfig::from_settings(map.as_object().unwrap()).unwrap().unwrap()
}

fn engine<'a>(rt: &'a FakeRuntime, s: &'a StateStore, v: &'a Verifier, with_backups: bool) -> Engine<'a> {
    let e = Engine::new(rt, s, Target { domain: Some("example.test".into()), reserve_mb: 0, edge_network: None })
        .unwrap()
        .with_settings(EngineSettings { health_poll_ms: 1, health_grace_ms: 0, ..EngineSettings::default() })
        .with_verifier(v);
    if with_backups {
        e.with_backups(backups())
    } else {
        e
    }
}

fn store() -> (tempfile::TempDir, StateStore) {
    let dir = tempfile::tempdir().unwrap();
    let s = StateStore::open(dir.path().join("state")).unwrap();
    (dir, s)
}

fn fixture(name: &str) -> Value {
    let (_, text) = schemas::fixtures::ALL.iter().find(|(n, _)| *n == name).unwrap();
    serde_json::from_str(text).unwrap()
}

fn m(v: Value) -> ServiceManifest {
    ServiceManifest::from_value(v).unwrap()
}

/// Starbase: a provisioned Postgres database (`db`) and the `uploads` backup volume; a short settle for tests.
fn starbase(version: &str, schema: u32, d: char, volumes: bool) -> Value {
    let mut v = fixture("starbase");
    v["version"] = json!(version);
    v["stateSchema"] = json!(schema);
    v["image"]["digest"] = json!(digest(d));
    v["update"]["settleMs"] = json!(300);
    if !volumes {
        v["volumes"] = json!([]);
    }
    v
}

fn install(e: &Engine, man: &ServiceManifest) {
    let cat = MemoryCatalog::new().with(m(fixture("postgres")));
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

fn ok(stdout: &str) -> ExecResult {
    ExecResult { exit_code: 0, stdout: stdout.as_bytes().to_vec(), stderr: vec![] }
}

/// The helper's busybox answers: a fixed checksum and size for every file written.
fn helper_answers(rt: &FakeRuntime) {
    rt.on_exec("sha256sum", ok(&format!("{SHA}  /backup/x")));
    rt.on_exec("stat", ok("4096"));
}

/// What the helper's `ls` and `cat` answer for snapshot `id` of starbase (as `backup_run` wrote it).
fn serve_snapshot(rt: &FakeRuntime, id: &str, volumes: bool) {
    let at: u64 = id.trim_start_matches('b').parse().unwrap();
    let mut files = vec![json!({"volume": "db", "file": "db.pgdump", "sha256": SHA, "sizeBytes": 4096, "database": "db"})];
    if volumes {
        files.push(json!({"volume": "uploads", "file": "uploads.tar.gz", "sha256": SHA, "sizeBytes": 4096}));
    }
    let manifest: BackupManifest = serde_json::from_value(json!({"version": "1.0.0", "imageDigest": digest('a'), "stateSchema": 1, "kind": "pre-update", "at": at, "files": files})).unwrap();
    rt.on_exec("ls", ok(&format!("{at:013}\n")));
    rt.on_exec("cat", ok(&serde_json::to_string(&manifest).unwrap()));
}

fn execs(rt: &FakeRuntime, needle: &str) -> Vec<String> {
    rt.calls().into_iter().filter(|c| c.starts_with("exec ") && c.contains(needle)).collect()
}

/// The binding password the provider made for starbase's `db`.
fn db_password(s: &StateStore) -> String {
    s.secrets("postgres").unwrap().into_iter().find(|(k, _)| k.contains("starbase")).map(|(_, v)| v).expect("a binding password")
}

#[test]
fn an_update_snapshots_the_database_and_volumes_first_and_a_rollback_restores_both() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let v = Verifier::default();
    let e = engine(&rt, &s, &v, true);
    install(&e, &m(starbase("1.0.0", 1, 'a', true)));
    helper_answers(&rt);
    let password = db_password(&s);
    // The install's own provisioning (the catalog's `CREATE ROLE ... PASSWORD`) is not this ticket's: count from here.
    let since = rt.calls().len();

    let next = m(starbase("2.0.0", 2, 'e', true));
    let plan = e.plan_update(&UpdateRequest { manifest: &next, manifest_json: None, allow: Default::default() }).unwrap();
    assert!(plan.backup, "a stateful update snapshots first");
    let r = update(&e, &next).unwrap();
    assert_eq!(r.outcome, UpdateOutcome::Updated);
    let snap = r.backup.clone().expect("a snapshot id");
    assert!(v.helper_checks.load(Ordering::SeqCst) >= 1, "the helper image was checked against its cosign key");

    // The dump: on the provider's database, as the binding's role, into the snapshot dir; the password only in a file.
    let at = snap.trim_start_matches('b');
    let dumps = execs(&rt, "/bos-backup pg-dump");
    assert_eq!(dumps.len(), 1, "{dumps:?}");
    assert!(dumps[0].ends_with(&format!("/bos-backup pg-dump --host postgres --port 5432 --user starbase --db starbase --pass-file /tmp/bos-pass-db --out /backup/starbase/{at}/db.pgdump")), "{}", dumps[0]);
    assert_eq!(execs(&rt, "tar -C /vol/uploads -czf").len(), 1, "the volume is archived too");
    assert!(rt.calls().iter().any(|c| c.starts_with("put_archive ") && c.ends_with(" /tmp")), "the password file is handed over");
    assert!(rt.calls()[since..].iter().all(|c| !c.contains(&password)), "the password is in no backup call's arguments");
    assert_eq!(s.installed("starbase").unwrap().unwrap().previous.unwrap().backup_id.as_deref(), Some(snap.as_str()));
    // The dump is taken while 1.0.0 is stopped (no dump hook): stop, dump, start, then the update's own stop.
    let calls = rt.calls();
    let dump_at = calls.iter().position(|c| c.contains("/bos-backup pg-dump")).unwrap();
    assert!(calls[..dump_at].iter().any(|c| c.starts_with("stop ")), "quiesced first");

    // Manual rollback across the schema change: back up 2.0.0's data, restore the 1.0.0 snapshot (db + volume).
    serve_snapshot(&rt, &snap, true);
    let plan = e.plan_rollback("starbase").unwrap();
    assert!(plan.backup, "the current data is backed up before the restore");
    assert!(plan.volumes.iter().any(|v| v.action == VolumeAction::Restore));
    assert!(plan.warnings.iter().any(|w| w.code == "restore-data"));
    let rb = e.rollback("starbase", &plan.sha256(), "device-1").unwrap();
    assert_eq!(rb.restored.as_deref(), Some(snap.as_str()));
    let restores = execs(&rt, "/bos-backup pg-restore");
    assert_eq!(restores.len(), 1, "{restores:?}");
    assert!(restores[0].ends_with(&format!("--pass-file /tmp/bos-pass-db --in /backup/starbase/{at}/db.pgdump")), "{}", restores[0]);
    assert_eq!(execs(&rt, "tar -C /vol/uploads -xzpf").len(), 1);
    assert_eq!(s.installed("starbase").unwrap().unwrap().version, "1.0.0");
    assert!(rt.calls()[since..].iter().all(|c| !c.contains(&password)));
}

#[test]
fn a_database_only_service_has_data_and_is_refused_without_a_helper() {
    // CM-E2E-1's refusal: no helper configured, so the update of a service with data cannot snapshot.
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let v = Verifier::default();
    install(&engine(&rt, &s, &v, false), &m(starbase("1.0.0", 1, 'a', false)));
    let next = m(starbase("1.0.1", 1, 'b', false));
    assert_eq!(update(&engine(&rt, &s, &v, false), &next).map(|_| ()), Err(Refusal::NoSnapshot), "a database is data even with no volume");

    // With the helper: the snapshot holds the dump alone.
    helper_answers(&rt);
    let e = engine(&rt, &s, &v, true);
    let r = update(&e, &next).unwrap();
    assert_eq!(r.outcome, UpdateOutcome::Updated);
    assert!(r.backup.is_some());
    assert_eq!(execs(&rt, "/bos-backup pg-dump").len(), 1);
    assert!(execs(&rt, "tar ").is_empty(), "no volume, no tarball");
    // Same stateSchema: a rollback needs no restore (the data format did not change).
    let plan = e.plan_rollback("starbase").unwrap();
    assert!(!plan.backup && plan.warnings.iter().all(|w| w.code != "restore-data"));
}

#[test]
fn an_unsigned_helper_stops_the_update_before_any_change() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let v = Verifier::default();
    let e = engine(&rt, &s, &v, true);
    install(&e, &m(starbase("1.0.0", 1, 'a', false)));
    let old = rt.container("bos-starbase").unwrap().id;
    *v.refuse_helper.lock().unwrap() = true;
    assert_eq!(update(&e, &m(starbase("1.0.1", 1, 'b', false))).map(|_| ()), Err(Refusal::ImageSignature));
    assert!(execs(&rt, "/bos-backup").is_empty(), "the helper never ran");
    assert_eq!(rt.container("bos-starbase").unwrap().id, old, "1.0.0 untouched");
    assert_eq!(s.installed("starbase").unwrap().unwrap().version, "1.0.0");
}

#[test]
fn a_new_version_failing_after_its_migration_rolls_back_with_the_dump_restored() {
    let (_d, s) = store();
    let rt = FakeRuntime::with_memory(4096);
    let v = Verifier::default();
    let e = engine(&rt, &s, &v, true);
    install(&e, &m(starbase("1.0.0", 1, 'a', false)));
    helper_answers(&rt);
    let mut nv = starbase("2.0.0", 2, 'e', false);
    nv["update"]["settleMs"] = json!(3_000);
    let next = m(nv);
    let req = UpdateRequest { manifest: &next, manifest_json: None, allow: Default::default() };
    let sha = e.plan_update(&req).unwrap().sha256();

    // 2.0.0 starts healthy (so it ran its migration), then turns unhealthy while it settles.
    let r = std::thread::scope(|sc| {
        sc.spawn(|| {
            for _ in 0..5_000 {
                let running_next = |c: &battalion_services::fake::FakeContainer| c.status == ContainerStatus::Running && c.spec.labels.get("org.battalionos.version").is_some_and(|v| v == "2.0.0");
                if let Some(c) = rt.container("bos-starbase").filter(running_next) {
                    // The snapshot id is known once the update journaled it; serve it for the restore.
                    if let Some(id) = rt.calls().iter().find_map(|c| c.split("/backup/starbase/").nth(1).map(|t| t[..13].to_string())) {
                        serve_snapshot(&rt, &format!("b{id}"), false);
                    }
                    rt.set_health(&c.id, HealthStatus::Unhealthy);
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        });
        e.update(&req, &sha, "device-1").unwrap()
    });
    assert_eq!(r.outcome, UpdateOutcome::RolledBackRestored, "{r:?}");
    let restores = execs(&rt, "/bos-backup pg-restore");
    assert_eq!(restores.len(), 1, "{restores:?}");
    let i = s.installed("starbase").unwrap().unwrap();
    assert_eq!(i.version, "1.0.0");
    // The restore ran before 1.0.0 was started again.
    let calls = rt.calls();
    let restore_at = calls.iter().position(|c| c.contains("/bos-backup pg-restore")).unwrap();
    assert!(calls[restore_at..].iter().any(|c| c == &format!("start {}", i.container_id)), "1.0.0 starts after the restore");
}
