// SPDX-License-Identifier: MPL-2.0
//! Backups (design section 7.4, slice A11): `backup.run`, `backup.restore` and retention.
//!
//! A backup is made by a short-lived **helper container**: it mounts the service's volumes (read-only for a
//! backup, read-write for a restore) and the backups volume, and is driven with `exec` (argv, never a shell string
//! from outside). Layout in the backups volume:
//!
//! ```text
//! /backup/<service>/<ms, 13 digits>/<volume>.tar.gz   one archive per `backup: true` volume
//! /backup/<service>/<ms, 13 digits>/manifest.json     {version, imageDigest, stateSchema, kind, files[{volume,file,sha256,sizeBytes}]}
//! ```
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

/// `services.keepBackups`.
pub const DEFAULT_KEEP_BACKUPS: usize = 7;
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
}

impl BackupConfig {
    pub fn new(helper: ImageRef) -> BackupConfig {
        BackupConfig { helper, backups_volume: BACKUPS_VOLUME.into(), helper_prefix: "bos-helper".into(), keep: DEFAULT_KEEP_BACKUPS }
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
    pub volume: String,
    pub file: String,
    pub sha256: String,
    pub size_bytes: u64,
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
    fn start(rt: &'a dyn ContainerRuntime, cfg: &BackupConfig, service: &str, extra: Vec<VolumeMount>, at: u64) -> Result<Helper<'a>, Refusal> {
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
            networks: vec![],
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
}

/// A one-file ustar archive (the engine API takes a tar to write a file).
fn tar_one(name: &str, data: &[u8]) -> Vec<u8> {
    let mut h = [0u8; 512];
    h[..name.len()].copy_from_slice(name.as_bytes());
    h[100..108].copy_from_slice(b"0000644\0");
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
    if subject.volumes.is_empty() {
        return Err(Refusal::BadRequest);
    }
    let at = now_ms();
    rt.ensure_volume(&cfg.backups_volume, &BTreeMap::from([(LABEL_MANAGED.to_string(), "true".to_string())])).map_err(rt_err)?;
    let mounts = subject.volumes.iter().map(|(n, v)| VolumeMount { volume: v.clone(), target: format!("{SRC_DIR}/{n}"), read_only: true }).collect();
    let helper = Helper::start(rt, cfg, &subject.service, mounts, at)?;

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
        files.push(BackupFile { volume: name.clone(), file, sha256: helper.sha256(&path)?, size_bytes: helper.size(&path)? });
    }
    Ok(files)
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
    let helper = Helper::start(rt, cfg, service, vec![], now_ms())?;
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
    let helper = Helper::start(rt, cfg, &subject.service, mounts, now_ms())?;
    let manifest = read_manifest(&helper, &subject.service, at).map_err(|_| Refusal::BadRequest)?;
    let dir = dir_of(&subject.service, at);
    // Check every archive before anything is deleted.
    for f in &manifest.files {
        safe(&f.volume)?;
        safe(&f.file)?;
        if !subject.volumes.iter().any(|(n, _)| *n == f.volume) {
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
            let target = format!("{SRC_DIR}/{}", f.volume);
            helper.run_ok(&["find", &target, "-mindepth", "1", "-delete"])?;
            helper.run_ok(&["tar", "-C", &target, "-xzpf", &format!("{dir}/{}", f.file)])?;
        }
        Ok::<(), Refusal>(())
    })();
    if was_running {
        rt.start(&subject.container).map_err(rt_err)?;
    }
    restored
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
