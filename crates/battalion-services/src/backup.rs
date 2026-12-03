// SPDX-License-Identifier: MPL-2.0
//! Backups (design section 7.4, slice A11): `backup.run`, `backup.restore` and retention.
//!
//! A backup is made by a short-lived **helper container**: it mounts the service's volumes (read-only for a
//! backup, read-write for a restore) and the backups volume, and is driven with `exec` (argv, never a shell string
//! from outside). Layout in the backups volume:
//!
//! ```text
//! /backup/<service>/<ms, 13 digits>/<volume>.tar.gz   one archive per `backup: true` volume
//! /backup/<service>/<ms, 13 digits>/<alias>.pgdump     one `pg_dump -Fc` per provisioned Postgres database (CM-BKP-1)
//! /backup/<service>/<ms, 13 digits>/manifest.json     {version, imageDigest, stateSchema, kind, files[{volume,file,sha256,sizeBytes,database?}]}
//! ```
//!
//! CM-BKP-1: the helper is the `bos-backup` image (crates/bos-backup: busybox plus the PostgreSQL client), pinned by
//! digest and checked against its cosign key ([`BackupConfig::from_settings`]: `backupImage`, `backupCosignKey`,
//! `keepBackups`). A service's data is its `backup: true` volumes AND the databases a provider provisioned for it
//! ([`BackupSubject::databases`]): the helper joins that provider's private network and runs `bos-backup pg-dump` /
//! `pg-restore` with the binding's password handed over in a file (never an argv). The backups stay in the
//! `battalion-backups` volume on both hosts (the runtime mounts named volumes only, never a host path).
//!
//! Deviations from the design text (kept by A5, which takes its update snapshots through these same calls; the
//! manager image's own `helper` subcommand waits for a manager binary to exist):
//! - the helper runs from a configurable image ([`BackupConfig::helper`]: anything with busybox `tar`, `sha256sum`
//!   and `find`), not yet from the manager's own image;
//! - archives are gzip (`.tar.gz`), because busybox `tar` has no zstd.
//!
//! Consistency: a service with a dump hook runs it first (`BackupSubject::dump`, an argv run with `exec` in the
//! service container); a service without one is stopped for the copy and started again (`quiesce`).

use battalion_services_api::names::{BACKUPS_VOLUME, LABEL_MANAGED, LABEL_SERVICE};
use battalion_services_api::runtime::{
    ContainerRuntime, ContainerSpec, ContainerStatus, ExecResult, ImageRef, Labels, ListFilter, RestartPolicy, VolumeMount,
};
use battalion_services_api::Refusal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// `keepBackups`: snapshots kept per service (CM-BKP-1: 3).
pub const DEFAULT_KEEP_BACKUPS: usize = 3;
/// The largest `keepBackups` accepted.
pub const MAX_KEEP_BACKUPS: usize = 100;
/// The helper's own program for database dumps (crates/bos-backup).
const BOS_BACKUP: &str = "/bos-backup";
/// Where the password hand-over file is written in the helper (`bos-backup` deletes it after reading).
const PASS_DIR: &str = "/tmp";
const HELPER_LABEL: &str = "org.battalionos.helper";
const BACKUP_DIR: &str = "/backup";
const SRC_DIR: &str = "/vol";
/// How long one helper step (a tar of a volume) may take.
const STEP_TIMEOUT_MS: u64 = 600_000;
const STOP_TIMEOUT_MS: u64 = 30_000;

#[derive(Debug, Clone)]
pub struct BackupConfig {
    /// The helper image (pulled by digest).
    pub helper: ImageRef,
    /// The volume the snapshots go in (`battalion-backups`).
    pub backups_volume: String,
    /// The helper container name is `<prefix>-<ms>`.
    pub helper_prefix: String,
    /// How many snapshots of one service are kept.
    pub keep: usize,
    /// The cosign public key (PEM) the helper image must be signed with. The engine checks it before each helper run;
    /// `None` only in tests that build a config by hand.
    pub cosign_key: Option<String>,
}

impl BackupConfig {
    pub fn new(helper: ImageRef) -> BackupConfig {
        BackupConfig { helper, backups_volume: BACKUPS_VOLUME.into(), helper_prefix: "bos-helper".into(), keep: DEFAULT_KEEP_BACKUPS, cosign_key: None }
    }

    /// The config of a host's settings (`manager.json` `settings`, the desktop's `os.json` `"services"`):
    /// `backupImage` (`<repository>@sha256:<hex>`), `backupCosignKey` (PEM) and `keepBackups` (default 3).
    /// `Ok(None)`: no helper image set, so updates that need a snapshot are refused `no-snapshot`. An image without a key
    /// is refused: the helper mounts every volume of a service, so it is never run unsigned.
    pub fn from_settings(s: &serde_json::Map<String, serde_json::Value>) -> Result<Option<BackupConfig>, String> {
        let Some(image) = s.get("backupImage").and_then(serde_json::Value::as_str).map(str::trim).filter(|v| !v.is_empty()) else { return Ok(None) };
        let helper = parse_image(image).ok_or_else(|| format!("backupImage '{image}' is not <repository>@sha256:<hex>"))?;
        let key = s.get("backupCosignKey").and_then(serde_json::Value::as_str).map(str::trim).filter(|k| !k.is_empty()).ok_or("backupImage is set but backupCosignKey is not")?;
        if !looks_like_pem_key(key) {
            return Err("backupCosignKey is not a PEM public key".into());
        }
        let keep = s.get("keepBackups").and_then(serde_json::Value::as_u64).map(|n| (n as usize).clamp(1, MAX_KEEP_BACKUPS)).unwrap_or(DEFAULT_KEEP_BACKUPS);
        Ok(Some(BackupConfig { keep, cosign_key: Some(key.to_string()), ..BackupConfig::new(helper) }))
    }
}

/// `<repository>@sha256:<64 hex>`.
pub fn parse_image(s: &str) -> Option<ImageRef> {
    let (repo, digest) = s.split_once('@')?;
    let hex = digest.strip_prefix("sha256:")?;
    let ok = !repo.is_empty() && !repo.contains(char::is_whitespace) && hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
    ok.then(|| ImageRef { repository: repo.to_string(), digest: digest.to_string() })
}

/// A PEM public key by its shape (the armour lines around base64).
pub fn looks_like_pem_key(k: &str) -> bool {
    let k = k.trim();
    k.starts_with("-----BEGIN PUBLIC KEY-----") && k.ends_with("-----END PUBLIC KEY-----") && k.len() < 4096
}

/// One database a provider provisioned for the service (a `database` binding whose `url` output is a Postgres URL):
/// where the helper reaches it, and as whom.
#[derive(Clone, PartialEq, Eq)]
pub struct DbTarget {
    /// The dependency alias (`db`): the dump is `<alias>.pgdump`.
    pub alias: String,
    /// The provider's private network (`bos-<provider>`), which the helper joins.
    pub network: String,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub password: String,
}

impl std::fmt::Debug for DbTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbTarget").field("alias", &self.alias).field("network", &self.network).field("host", &self.host).field("port", &self.port).field("database", &self.database).field("user", &self.user).finish_non_exhaustive()
    }
}

/// What is backed up: one installed service.
#[derive(Debug, Clone)]
pub struct BackupSubject {
    /// The instance id (`bos-<id>`).
    pub service: String,
    pub version: String,
    pub image_digest: String,
    pub state_schema: u32,
    /// The service's container (name or id).
    pub container: String,
    /// `(manifest volume name, docker volume name)` of every `backup: true` volume.
    pub volumes: Vec<(String, String)>,
    /// A dump hook: an argv run in the service container before the copy (Postgres: `pg_dump -Fc` into its volume).
    /// With one, the service keeps running; without, it is stopped for the copy.
    pub dump: Option<Vec<String>>,
    /// The provisioned databases dumped with the volumes (CM-BKP-1).
    pub databases: Vec<DbTarget>,
}

impl BackupSubject {
    /// Whether there is anything to snapshot.
    pub fn has_data(&self) -> bool {
        !self.volumes.is_empty() || !self.databases.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackupKind {
    Manual,
    PreUpdate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupFile {
    /// The volume name, or for a database dump its alias.
    pub volume: String,
    pub file: String,
    pub sha256: String,
    pub size_bytes: u64,
    /// `Some(alias)`: a `pg_dump -Fc` of that binding's database, not a volume archive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
}

/// `manifest.json` of one snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupManifest {
    pub version: String,
    pub image_digest: String,
    pub state_schema: u32,
    pub kind: BackupKind,
    pub at: u64,
    pub files: Vec<BackupFile>,
}

/// One backup as the Services app lists it (the A8 `Backup` shape: `{id, at, version, sizeBytes, kind}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupEntry {
    pub id: String,
    /// Ms since the epoch.
    pub at: u64,
    pub version: String,
    pub size_bytes: u64,
    pub kind: BackupKind,
}

fn internal(why: impl std::fmt::Display) -> Refusal {
    eprintln!("backup: {why}");
    Refusal::Internal
}

fn rt_err(e: battalion_services_api::runtime::RuntimeError) -> Refusal {
    eprintln!("backup: {e}");
    e.refusal()
}

pub fn snapshot_id(at: u64) -> String {
    format!("b{at:013}")
}

fn parse_id(id: &str) -> Result<u64, Refusal> {
    id.strip_prefix('b').filter(|d| d.len() == 13 && d.bytes().all(|b| b.is_ascii_digit())).and_then(|d| d.parse().ok()).ok_or(Refusal::BadRequest)
}

/// A name that cannot leave its directory or smuggle an argument.
fn safe(name: &str) -> Result<&str, Refusal> {
    let ok = !name.is_empty() && !name.starts_with('-') && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.') && name != "." && name != "..";
    if ok { Ok(name) } else { Err(Refusal::BadRequest) }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

/// A running helper container, removed when dropped (also on an error path).
struct Helper<'a> {
    rt: &'a dyn ContainerRuntime,
    id: String,
}

impl Drop for Helper<'_> {
    fn drop(&mut self) {
        let _ = self.rt.stop(&self.id, 1_000);
        let _ = self.rt.remove(&self.id);
    }
}

impl<'a> Helper<'a> {
    fn start(rt: &'a dyn ContainerRuntime, cfg: &BackupConfig, service: &str, extra: Vec<VolumeMount>, networks: Vec<String>, at: u64) -> Result<Helper<'a>, Refusal> {
        let digest = rt.pull(&cfg.helper, None).map_err(rt_err)?;
        if digest != cfg.helper.digest {
            return Err(Refusal::DigestMismatch);
        }
        let mut volumes = vec![VolumeMount { volume: cfg.backups_volume.clone(), target: BACKUP_DIR.into(), read_only: false }];
        volumes.extend(extra);
        let labels: Labels = BTreeMap::from([
            (LABEL_MANAGED.to_string(), "true".to_string()),
            (LABEL_SERVICE.to_string(), service.to_string()),
            (HELPER_LABEL.to_string(), "backup".to_string()),
        ]);
        let spec = ContainerSpec {
            name: format!("{}-{at}", cfg.helper_prefix),
            image: cfg.helper.clone(),
            labels,
            env: BTreeMap::new(),
            command: Some(argv(&["sleep", "3600"])),
            entrypoint: None,
            user: Some("0".into()),
            ports: vec![],
            volumes,
            tmpfs: vec![],
            networks,
            network_alias: None,
            memory_mb: Some(128),
            cpus: None,
            // Read other users' files and keep owners on restore; nothing else (all of CAP_ALLOW's reach).
            cap_add: vec!["DAC_OVERRIDE".into(), "CHOWN".into(), "FOWNER".into()],
            read_only_root: false,
            restart: RestartPolicy::No,
            healthcheck: None,
            stop_timeout_ms: Some(1_000),
        };
        let id = rt.create(&spec).map_err(rt_err)?;
        let helper = Helper { rt, id };
        rt.start(&helper.id).map_err(rt_err)?;
        Ok(helper)
    }

    fn run(&self, cmd: &[&str]) -> Result<ExecResult, Refusal> {
        self.rt.exec(&self.id, &argv(cmd), STEP_TIMEOUT_MS).map_err(rt_err)
    }

    /// Runs, and refuses on a non-zero exit.
    fn run_ok(&self, cmd: &[&str]) -> Result<ExecResult, Refusal> {
        let r = self.run(cmd)?;
        if r.exit_code != 0 {
            return Err(internal(format!("{} exited {}: {}", cmd.join(" "), r.exit_code, String::from_utf8_lossy(&r.stderr))));
        }
        Ok(r)
    }

    fn sha256(&self, path: &str) -> Result<String, Refusal> {
        let out = self.run_ok(&["sha256sum", path])?;
        String::from_utf8_lossy(&out.stdout).split_whitespace().next().map(str::to_string).filter(|h| h.len() == 64).ok_or_else(|| internal("no sha256"))
    }

    fn size(&self, path: &str) -> Result<u64, Refusal> {
        let out = self.run_ok(&["stat", "-c", "%s", path])?;
        String::from_utf8_lossy(&out.stdout).trim().parse().map_err(|_| internal("no size"))
    }

    fn read(&self, path: &str) -> Result<Vec<u8>, Refusal> {
        Ok(self.run_ok(&["cat", path])?.stdout)
    }

    /// Runs `bos-backup <cmd>` against `db`, the password handed over in a 0600 file the program deletes.
    fn pg(&self, cmd: &str, db: &DbTarget, file_flag: Option<(&str, &str)>) -> Result<ExecResult, Refusal> {
        safe(&db.alias)?;
        let pass = format!("bos-pass-{}", db.alias);
        self.rt.put_archive(&self.id, PASS_DIR, &tar_one_mode(&pass, db.password.as_bytes(), 0o600)).map_err(rt_err)?;
        let port = db.port.to_string();
        let pass_path = format!("{PASS_DIR}/{pass}");
        let mut argv = vec![BOS_BACKUP, cmd, "--host", &db.host, "--port", &port, "--user", &db.user, "--db", &db.database, "--pass-file", &pass_path];
        if let Some((flag, path)) = file_flag {
            argv.extend([flag, path]);
        }
        self.run_ok(&argv)
    }
}

/// A one-file ustar archive (the engine API takes a tar to write a file).
fn tar_one(name: &str, data: &[u8]) -> Vec<u8> {
    tar_one_mode(name, data, 0o644)
}

fn tar_one_mode(name: &str, data: &[u8], mode: u32) -> Vec<u8> {
    let mut h = [0u8; 512];
    h[..name.len()].copy_from_slice(name.as_bytes());
    h[100..108].copy_from_slice(format!("{mode:07o}\0").as_bytes());
    h[108..116].copy_from_slice(b"0000000\0");
    h[116..124].copy_from_slice(b"0000000\0");
    h[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
    h[136..148].copy_from_slice(b"00000000000\0");
    h[148..156].copy_from_slice(b"        ");
    h[156] = b'0';
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    let sum: u32 = h.iter().map(|b| *b as u32).sum();
    h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    let mut out = h.to_vec();
    out.extend_from_slice(data);
    out.resize(512 + data.len().div_ceil(512) * 512 + 1024, 0);
    out
}

fn dir_of(service: &str, at: u64) -> String {
    format!("{BACKUP_DIR}/{service}/{at:013}")
}

/// `backup.run`: take one snapshot of the service's `backup: true` volumes, then apply retention. Answers the entry.
pub fn backup_run(rt: &dyn ContainerRuntime, cfg: &BackupConfig, subject: &BackupSubject, kind: BackupKind) -> Result<BackupEntry, Refusal> {
    safe(&subject.service)?;
    if !subject.has_data() {
        return Err(Refusal::BadRequest);
    }
    let at = now_ms();
    rt.ensure_volume(&cfg.backups_volume, &BTreeMap::from([(LABEL_MANAGED.to_string(), "true".to_string())])).map_err(rt_err)?;
    let mounts = subject.volumes.iter().map(|(n, v)| VolumeMount { volume: v.clone(), target: format!("{SRC_DIR}/{n}"), read_only: true }).collect();
    let helper = Helper::start(rt, cfg, &subject.service, mounts, db_networks(subject), at)?;

    // Consistency first: a dump hook while it runs, or stop it for the copy.
    let running = rt.inspect(&subject.container).map_err(rt_err)?.status == ContainerStatus::Running;
    let quiesce = subject.dump.is_none() && running;
    match (&subject.dump, running) {
        (Some(hook), true) => {
            let r = rt.exec(&subject.container, hook, STEP_TIMEOUT_MS).map_err(rt_err)?;
            if r.exit_code != 0 {
                return Err(internal(format!("dump hook exited {}: {}", r.exit_code, String::from_utf8_lossy(&r.stderr))));
            }
        }
        _ if quiesce => rt.stop(&subject.container, STOP_TIMEOUT_MS).map_err(rt_err)?,
        _ => {}
    }
    let copied = copy_out(&helper, subject, at);
    if quiesce {
        // Start it again whatever the copy did.
        rt.start(&subject.container).map_err(rt_err)?;
    }
    let files = copied?;

    let manifest = BackupManifest { version: subject.version.clone(), image_digest: subject.image_digest.clone(), state_schema: subject.state_schema, kind, at, files };
    let json = serde_json::to_vec_pretty(&manifest).map_err(internal)?;
    rt.put_archive(&helper.id, &dir_of(&subject.service, at), &tar_one("manifest.json", &json)).map_err(rt_err)?;
    let entry = entry_of(at, &manifest);
    apply_retention(&helper, cfg, &subject.service)?;
    Ok(entry)
}

fn copy_out(helper: &Helper<'_>, subject: &BackupSubject, at: u64) -> Result<Vec<BackupFile>, Refusal> {
    let dir = dir_of(&subject.service, at);
    helper.run_ok(&["mkdir", "-p", &dir])?;
    let mut files = Vec::new();
    for (name, _) in &subject.volumes {
        safe(name)?;
        let file = format!("{name}.tar.gz");
        let path = format!("{dir}/{file}");
        helper.run_ok(&["tar", "-C", &format!("{SRC_DIR}/{name}"), "-czf", &path, "."])?;
        files.push(BackupFile { volume: name.clone(), file, sha256: helper.sha256(&path)?, size_bytes: helper.size(&path)?, database: None });
    }
    for db in &subject.databases {
        let file = format!("{}.pgdump", safe(&db.alias)?);
        let path = format!("{dir}/{file}");
        helper.pg("pg-dump", db, Some(("--out", &path)))?;
        files.push(BackupFile { volume: db.alias.clone(), file, sha256: helper.sha256(&path)?, size_bytes: helper.size(&path)?, database: Some(db.alias.clone()) });
    }
    Ok(files)
}

/// The networks the helper joins to reach the subject's databases.
fn db_networks(subject: &BackupSubject) -> Vec<String> {
    let mut n: Vec<String> = subject.databases.iter().map(|d| d.network.clone()).collect();
    n.sort();
    n.dedup();
    n
}

fn entry_of(at: u64, m: &BackupManifest) -> BackupEntry {
    BackupEntry { id: snapshot_id(at), at, version: m.version.clone(), size_bytes: m.files.iter().map(|f| f.size_bytes).sum(), kind: m.kind }
}

/// The snapshot times of one service, newest first.
fn times(helper: &Helper<'_>, service: &str) -> Result<Vec<u64>, Refusal> {
    let dir = format!("{BACKUP_DIR}/{service}");
    let out = helper.run(&["ls", "-1", &dir])?;
    if out.exit_code != 0 {
        return Ok(vec![]); // no directory yet: no backups
    }
    let mut v: Vec<u64> = String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.trim().parse().ok()).collect();
    v.sort_unstable_by(|a, b| b.cmp(a));
    Ok(v)
}

fn read_manifest(helper: &Helper<'_>, service: &str, at: u64) -> Result<BackupManifest, Refusal> {
    let bytes = helper.read(&format!("{}/manifest.json", dir_of(service, at)))?;
    serde_json::from_slice(&bytes).map_err(internal)
}

/// Keeps the newest `cfg.keep` snapshots of the service, removes the rest.
fn apply_retention(helper: &Helper<'_>, cfg: &BackupConfig, service: &str) -> Result<(), Refusal> {
    for at in times(helper, service)?.into_iter().skip(cfg.keep.max(1)) {
        helper.run_ok(&["rm", "-rf", &dir_of(service, at)])?;
    }
    Ok(())
}

/// The snapshots of one service, newest first. A snapshot without a readable manifest (a crash mid-write) is skipped.
pub fn backup_list(rt: &dyn ContainerRuntime, cfg: &BackupConfig, service: &str) -> Result<Vec<BackupEntry>, Refusal> {
    safe(service)?;
    rt.ensure_volume(&cfg.backups_volume, &BTreeMap::from([(LABEL_MANAGED.to_string(), "true".to_string())])).map_err(rt_err)?;
    let helper = Helper::start(rt, cfg, service, vec![], vec![], now_ms())?;
    let mut out = Vec::new();
    for at in times(&helper, service)? {
        if let Ok(m) = read_manifest(&helper, service, at) {
            out.push(entry_of(at, &m));
        }
    }
    Ok(out)
}

/// `backup.restore`: stop the service, replace the volumes' files with the snapshot's (checked against the manifest's
/// sha256), start it again. The caller waits for health.
pub fn backup_restore(rt: &dyn ContainerRuntime, cfg: &BackupConfig, subject: &BackupSubject, backup_id: &str) -> Result<(), Refusal> {
    safe(&subject.service)?;
    let at = parse_id(backup_id)?;
    let mounts = subject.volumes.iter().map(|(n, v)| VolumeMount { volume: v.clone(), target: format!("{SRC_DIR}/{n}"), read_only: false }).collect();
    let helper = Helper::start(rt, cfg, &subject.service, mounts, db_networks(subject), now_ms())?;
    let manifest = read_manifest(&helper, &subject.service, at).map_err(|_| Refusal::BadRequest)?;
    let dir = dir_of(&subject.service, at);
    // Check every archive before anything is deleted.
    for f in &manifest.files {
        safe(&f.volume)?;
        safe(&f.file)?;
        let known = match &f.database {
            Some(alias) => subject.databases.iter().any(|d| &d.alias == alias),
            None => subject.volumes.iter().any(|(n, _)| *n == f.volume),
        };
        if !known {
            return Err(Refusal::BadRequest);
        }
        if helper.sha256(&format!("{dir}/{}", f.file))? != f.sha256 {
            return Err(internal(format!("{} does not match its checksum", f.file)));
        }
    }
    let was_running = rt.inspect(&subject.container).map_err(rt_err)?.status == ContainerStatus::Running;
    if was_running {
        rt.stop(&subject.container, STOP_TIMEOUT_MS).map_err(rt_err)?;
    }
    let restored = (|| {
        for f in &manifest.files {
            let path = format!("{dir}/{}", f.file);
            if let Some(alias) = &f.database {
                let db = subject.databases.iter().find(|d| &d.alias == alias).ok_or(Refusal::BadRequest)?;
                helper.pg("pg-restore", db, Some(("--in", &path)))?;
                continue;
            }
            let target = format!("{SRC_DIR}/{}", f.volume);
            helper.run_ok(&["find", &target, "-mindepth", "1", "-delete"])?;
            helper.run_ok(&["tar", "-C", &target, "-xzpf", &path])?;
        }
        Ok::<(), Refusal>(())
    })();
    if was_running {
        rt.start(&subject.container).map_err(rt_err)?;
    }
    restored
}

/// What a snapshot of `subject` would hold, in bytes, before compression: the volumes' disk usage (`du`) plus each
/// database's `pg_database_size`. Shown in the plan as "Backup before update: <size>"; never part of the signed plan.
pub fn backup_estimate(rt: &dyn ContainerRuntime, cfg: &BackupConfig, subject: &BackupSubject) -> Result<u64, Refusal> {
    safe(&subject.service)?;
    let mounts = subject.volumes.iter().map(|(n, v)| VolumeMount { volume: v.clone(), target: format!("{SRC_DIR}/{n}"), read_only: true }).collect();
    rt.ensure_volume(&cfg.backups_volume, &BTreeMap::from([(LABEL_MANAGED.to_string(), "true".to_string())])).map_err(rt_err)?;
    let helper = Helper::start(rt, cfg, &subject.service, mounts, db_networks(subject), now_ms())?;
    let mut total = 0u64;
    for (name, _) in &subject.volumes {
        let out = helper.run_ok(&["du", "-sk", &format!("{SRC_DIR}/{}", safe(name)?)])?;
        let kib: u64 = String::from_utf8_lossy(&out.stdout).split_whitespace().next().and_then(|n| n.parse().ok()).ok_or_else(|| internal("du answered no size"))?;
        total += kib * 1024;
    }
    for db in &subject.databases {
        let out = helper.pg("pg-size", db, None)?;
        total += String::from_utf8_lossy(&out.stdout).trim().parse::<u64>().map_err(|_| internal("pg-size answered no size"))?;
    }
    Ok(total)
}

/// "12.3 MB" (decimal units, as Docker shows sizes).
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1000.0 && u < UNITS.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    if u == 0 { format!("{bytes} B") } else { format!("{v:.1} {}", UNITS[u]) }
}

/// Removes helper containers a crash left behind (a manager start calls it).
pub fn remove_stale_helpers(rt: &dyn ContainerRuntime) -> Result<usize, Refusal> {
    let filter = ListFilter { all: true, labels: BTreeMap::from([(HELPER_LABEL.to_string(), "backup".to_string())]) };
    let mut n = 0;
    for c in rt.list(&filter).map_err(rt_err)? {
        let _ = rt.stop(&c.id, 1_000);
        rt.remove(&c.id).map_err(rt_err)?;
        n += 1;
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_roundtrip_and_refuse_junk() {
        assert_eq!(parse_id(&snapshot_id(1_700_000_000_123)), Ok(1_700_000_000_123));
        for bad in ["", "b1", "../x", "b17000000001234", "x1700000000123", "b17000000001x3"] {
            assert_eq!(parse_id(bad), Err(Refusal::BadRequest), "{bad}");
        }
    }

    #[test]
    fn names_cannot_escape_or_become_flags() {
        for bad in ["", "-rf", "..", "a/b", "a b", "a;b"] {
            assert!(safe(bad).is_err(), "{bad}");
        }
        assert!(safe("postgres-data_1.x").is_ok());
    }

    #[test]
    fn settings_make_a_signed_helper_config_or_none() {
        let key = "-----BEGIN PUBLIC KEY-----\nMFkw\n-----END PUBLIC KEY-----";
        let img = format!("127.0.0.1:18980/bos/backup@sha256:{}", "a".repeat(64));
        let map = |v: serde_json::Value| v.as_object().unwrap().clone();
        assert_eq!(BackupConfig::from_settings(&map(serde_json::json!({}))).unwrap().map(|c| c.keep), None);
        let c = BackupConfig::from_settings(&map(serde_json::json!({"backupImage": img, "backupCosignKey": key}))).unwrap().unwrap();
        assert_eq!((c.helper.repository.as_str(), c.keep, c.cosign_key.as_deref()), ("127.0.0.1:18980/bos/backup", 3, Some(key)));
        let c = BackupConfig::from_settings(&map(serde_json::json!({"backupImage": img, "backupCosignKey": key, "keepBackups": 0}))).unwrap().unwrap();
        assert_eq!(c.keep, 1, "at least one snapshot is kept");
        assert!(BackupConfig::from_settings(&map(serde_json::json!({"backupImage": img}))).is_err(), "never an unsigned helper");
        assert!(BackupConfig::from_settings(&map(serde_json::json!({"backupImage": "bos/backup:latest", "backupCosignKey": key}))).is_err(), "digest-pinned only");
        assert!(BackupConfig::from_settings(&map(serde_json::json!({"backupImage": img, "backupCosignKey": "nope"}))).is_err());
    }

    #[test]
    fn sizes_read_like_docker() {
        assert_eq!(human_size(999), "999 B");
        assert_eq!(human_size(12_345_678), "12.3 MB");
        assert_eq!(human_size(1_000), "1.0 kB");
    }

    #[test]
    fn the_password_file_is_private_and_debug_hides_the_password() {
        let t = tar_one_mode("bos-pass-db", b"x", 0o600);
        assert_eq!(&t[100..108], b"0000600\0");
        let d = DbTarget { alias: "db".into(), network: "bos-postgres".into(), host: "postgres".into(), port: 5432, database: "s".into(), user: "s".into(), password: "hunter2".into() };
        assert!(!format!("{d:?}").contains("hunter2"));
    }

    #[test]
    fn tar_one_is_a_valid_block_stream() {
        let t = tar_one("manifest.json", b"{}");
        assert_eq!(t.len() % 512, 0);
        assert_eq!(&t[..13], b"manifest.json");
        assert_eq!(&t[512..514], b"{}");
        // checksum field: sum of bytes with the field as spaces.
        let mut h = t[..512].to_vec();
        let stored = u32::from_str_radix(std::str::from_utf8(&h[148..154]).unwrap(), 8).unwrap();
        h[148..156].copy_from_slice(b"        ");
        assert_eq!(h.iter().map(|b| *b as u32).sum::<u32>(), stored);
    }
}
