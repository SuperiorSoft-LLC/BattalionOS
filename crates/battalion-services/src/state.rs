// SPDX-License-Identifier: MPL-2.0
//! The state store: the `/state` layout of design section 3.2, on `battalion-host`'s atomic store, journal and lock.
//!
//! ```text
//! <root>/manager.json                   {schema, instanceId (made once), settings}
//! <root>/journal.jsonl                  write-ahead journal (battalion-host::journal)
//! <root>/audit.jsonl                    append-only, hash-chained
//! <root>/services/<id>/installed.json   {version, manifestSha256, imageDigest, containerId, state, previous, adopted}
//! <root>/services/<id>/manifest.json    the exact manifest installed (+ manifest.minisig)
//! <root>/services/<id>/adopted.json     an adopted `manage` container's manifest, read from inspect (section 6)
//! <root>/services/<id>/previous/        the previous manifest (kept for rollback)
//! <root>/bindings.json                  dependency bindings
//! <root>/secrets/<id>.json              generated and asked secrets (0600 on unix)
//! <root>/catalog/                       last good copy of each catalog source
//! <root>/edge/Caddyfile                 the last generated Caddy config
//! <root>/lock                           one writer
//! ```
//!
//! The desktop's This PC engine uses the same layout under `<home>/services/local/` (section 3.3). Devices, pairing
//! and nonces belong to `DeviceSigned` (a later slice) and are not read here. Every write is atomic: a reader sees the
//! old file or the new one. An unreadable file is an error, never "absent".

use battalion_host::{journal::Journal, lock::LockError, store, Lock};
use battalion_services_api::adopt::{AdoptedManifest, AdoptedRecord};
use battalion_services_api::command::{AuditLine, ServiceState};
use battalion_services_api::{sha256_hex, Refusal, ServiceManifest};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const MANAGER_SCHEMA: u32 = 1;
/// The `prevHash` of the first audit line.
pub const AUDIT_GENESIS: &str = "";

/// `manager.json`. Unknown keys in `settings` are kept as they are (the battalion-host rule: unknown keys ignored,
/// missing keys default).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagerFile {
    pub schema: u32,
    pub instance_id: String,
    #[serde(default)]
    pub settings: serde_json::Map<String, Value>,
}

/// What a service had before its last update (manual rollback reads it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Previous {
    pub version: String,
    pub manifest_sha256: String,
    pub image_digest: String,
    pub state_schema: u32,
    /// The snapshot taken before the update (slice A5): a manual rollback across a `stateSchema` change restores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_id: Option<String>,
}

/// `services/<id>/installed.json`. `<id>` is the instance id: the manifest id, or `<service>-<dependent>` for an own
/// provider instance (then `service` names the manifest id).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Installed {
    pub version: String,
    pub manifest_sha256: String,
    pub image_digest: String,
    #[serde(default)]
    pub container_id: String,
    pub state: ServiceState,
    /// The manifest id when it differs from the instance id (an own provider instance).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<Previous>,
    /// Section 6: set for an adopted container (it then has no `manifest.json`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopted: Option<AdoptedRecord>,
}

/// One dependency binding: `dependent`'s `alias` is served by `provider` with `params`. The generated password lives
/// in the provider's secrets file, never here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredBinding {
    pub dependent: String,
    pub alias: String,
    pub provider: String,
    pub capability: String,
    #[serde(default)]
    pub params: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct BindingsFile {
    schema: u32,
    bindings: Vec<StoredBinding>,
}

/// The state store over one folder.
pub struct StateStore {
    root: PathBuf,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// A random v4 uuid (`instanceId`).
pub fn new_uuid() -> io::Result<String> {
    let mut b = [0u8; 16];
    getrandom::getrandom(&mut b).map_err(|e| io::Error::other(e.to_string()))?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32]))
}

/// A service or instance id is used as a folder name only after this check (no `..`, no separators).
fn safe_id(id: &str) -> io::Result<&str> {
    if battalion_services_api::ids::valid_service_id(id) {
        Ok(id)
    } else {
        Err(io::Error::new(io::ErrorKind::InvalidInput, "not a service id"))
    }
}

impl StateStore {
    /// Open (and create) the store. Sweeps temp files a crashed writer left, and makes `manager.json` with a fresh
    /// `instanceId` the first time.
    pub fn open(root: impl Into<PathBuf>) -> io::Result<StateStore> {
        let root = root.into();
        std::fs::create_dir_all(&root)?;
        store::sweep_temp(&root)?;
        let s = StateStore { root };
        if s.read_manager()?.is_none() {
            store::write_json(&s.path("manager.json"), &ManagerFile { schema: MANAGER_SCHEMA, instance_id: new_uuid()?, settings: Default::default() })?;
        }
        Ok(s)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    fn service_dir(&self, id: &str) -> io::Result<PathBuf> {
        Ok(self.root.join("services").join(safe_id(id)?))
    }

    // ---- manager.json ----

    fn read_manager(&self) -> io::Result<Option<ManagerFile>> {
        store::read_json(&self.path("manager.json"))
    }

    pub fn manager(&self) -> io::Result<ManagerFile> {
        self.read_manager()?.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "manager.json is missing"))
    }

    /// The manager's `instanceId`, made once and never changed.
    pub fn instance_id(&self) -> io::Result<String> {
        Ok(self.manager()?.instance_id)
    }

    /// Replace `settings` (the instance id is kept).
    pub fn set_settings(&self, settings: serde_json::Map<String, Value>) -> io::Result<()> {
        let mut m = self.manager()?;
        m.settings = settings;
        store::write_json(&self.path("manager.json"), &m)
    }

    // ---- one writer, the journal ----

    /// The one-writer lock (`<root>/lock`). Another holder answers `busy`.
    pub fn lock(&self) -> Result<Lock, Refusal> {
        match Lock::try_acquire(&self.path("lock")) {
            Ok(l) => Ok(l),
            Err(LockError::Busy) => Err(Refusal::Busy),
            Err(LockError::Io(_)) => Err(Refusal::Internal),
        }
    }

    /// The write-ahead journal (`journal.jsonl`).
    pub fn journal(&self) -> io::Result<Journal> {
        Journal::open(self.path("journal.jsonl"))
    }

    // ---- services ----

    pub fn installed(&self, id: &str) -> io::Result<Option<Installed>> {
        store::read_json(&self.service_dir(id)?.join("installed.json"))
    }

    pub fn write_installed(&self, id: &str, installed: &Installed) -> io::Result<()> {
        store::write_json(&self.service_dir(id)?.join("installed.json"), installed)
    }

    /// The installed manifest (exact bytes as given at install), parsed.
    pub fn manifest(&self, id: &str) -> io::Result<Option<ServiceManifest>> {
        let p = self.service_dir(id)?.join("manifest.json");
        match std::fs::read_to_string(&p) {
            Ok(t) => ServiceManifest::parse(&t).map(Some).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {e}", p.display()))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Store the exact manifest text (and its minisign signature). Answers the manifest's sha256.
    pub fn write_manifest(&self, id: &str, manifest_json: &str, minisig: Option<&str>) -> io::Result<String> {
        let dir = self.service_dir(id)?;
        store::write_atomic(&dir.join("manifest.json"), manifest_json.as_bytes())?;
        match minisig {
            Some(sig) => store::write_atomic(&dir.join("manifest.minisig"), sig.as_bytes())?,
            None => remove_if_present(&dir.join("manifest.minisig"))?,
        }
        Ok(sha256_hex(manifest_json.as_bytes()))
    }

    /// Copy the current manifest (and signature) into `previous/`, before an update replaces it.
    pub fn keep_previous(&self, id: &str) -> io::Result<()> {
        let dir = self.service_dir(id)?;
        for f in ["manifest.json", "manifest.minisig"] {
            match std::fs::read(dir.join(f)) {
                Ok(b) => store::write_atomic(&dir.join("previous").join(f), &b)?,
                Err(e) if e.kind() == io::ErrorKind::NotFound => remove_if_present(&dir.join("previous").join(f))?,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    pub fn previous_manifest(&self, id: &str) -> io::Result<Option<ServiceManifest>> {
        let p = self.service_dir(id)?.join("previous").join("manifest.json");
        match std::fs::read_to_string(&p) {
            Ok(t) => ServiceManifest::parse(&t).map(Some).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {e}", p.display()))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The exact manifest text installed (an update keeps it in its journal record, to put back on a rollback).
    pub fn manifest_text(&self, id: &str) -> io::Result<Option<String>> {
        read_text(&self.service_dir(id)?.join("manifest.json"))
    }

    pub fn previous_manifest_text(&self, id: &str) -> io::Result<Option<String>> {
        read_text(&self.service_dir(id)?.join("previous").join("manifest.json"))
    }

    /// Write `previous/manifest.json` from a manifest text (an update's record step; idempotent, unlike
    /// [`StateStore::keep_previous`], which copies whatever is current).
    pub fn write_previous_manifest(&self, id: &str, manifest_json: &str) -> io::Result<()> {
        let dir = self.service_dir(id)?.join("previous");
        store::write_atomic(&dir.join("manifest.json"), manifest_json.as_bytes())?;
        remove_if_present(&dir.join("manifest.minisig"))
    }

    /// Drop `previous/` (after a manual rollback there is nothing left to go back to).
    pub fn remove_previous(&self, id: &str) -> io::Result<()> {
        match std::fs::remove_dir_all(self.service_dir(id)?.join("previous")) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Instance ids with an `installed.json`, sorted.
    pub fn service_ids(&self) -> io::Result<Vec<String>> {
        let dir = self.path("services");
        let mut out = Vec::new();
        let rd = match std::fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(e),
        };
        for e in rd {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            if battalion_services_api::ids::valid_service_id(&name) && e.path().join("installed.json").is_file() {
                out.push(name);
            }
        }
        out.sort();
        Ok(out)
    }

    /// Every installed service: (instance id, installed.json, manifest). Adopted containers are not here (they have
    /// no `service.json`); see [`StateStore::adopted_all`].
    pub fn installed_all(&self) -> io::Result<Vec<(String, Installed, ServiceManifest)>> {
        let mut out = Vec::new();
        for id in self.service_ids()? {
            let inst = self.installed(&id)?.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{id}: installed.json vanished")))?;
            if inst.adopted.is_some() {
                continue;
            }
            let man = self.manifest(&id)?.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("{id}: manifest.json is missing")))?;
            out.push((id, inst, man));
        }
        Ok(out)
    }

    /// Every adopted service: (service id, installed.json, its record).
    pub fn adopted_all(&self) -> io::Result<Vec<(String, Installed, AdoptedRecord)>> {
        let mut out = Vec::new();
        for id in self.service_ids()? {
            let Some(inst) = self.installed(&id)? else { continue };
            if let Some(rec) = inst.adopted.clone() {
                out.push((id, inst, rec));
            }
        }
        Ok(out)
    }

    /// An adopted `manage` container's manifest (`adopted.json`).
    pub fn adopted_manifest(&self, id: &str) -> io::Result<Option<AdoptedManifest>> {
        store::read_json(&self.service_dir(id)?.join("adopted.json"))
    }

    /// Write `adopted.json`. Answers its sha256 (the `manifestSha256` in `installed.json`).
    pub fn write_adopted_manifest(&self, id: &str, m: &AdoptedManifest) -> io::Result<String> {
        let mut bytes = serde_json::to_vec_pretty(m).map_err(io::Error::other)?;
        bytes.push(b'\n');
        store::write_atomic(&self.service_dir(id)?.join("adopted.json"), &bytes)?;
        Ok(sha256_hex(&bytes))
    }

    /// Forget a service (its folder). Its secrets and bindings are separate calls.
    pub fn remove_service(&self, id: &str) -> io::Result<()> {
        match std::fs::remove_dir_all(self.service_dir(id)?) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    // ---- bindings ----

    pub fn bindings(&self) -> io::Result<Vec<StoredBinding>> {
        Ok(store::read_json::<BindingsFile>(&self.path("bindings.json"))?.map(|f| f.bindings).unwrap_or_default())
    }

    pub fn write_bindings(&self, bindings: &[StoredBinding]) -> io::Result<()> {
        store::write_json(&self.path("bindings.json"), &BindingsFile { schema: 1, bindings: bindings.to_vec() })
    }

    // ---- secrets ----

    /// A service's secrets (`name` → value). Never logged, never in a plan.
    pub fn secrets(&self, id: &str) -> io::Result<BTreeMap<String, String>> {
        Ok(store::read_json(&self.root.join("secrets").join(format!("{}.json", safe_id(id)?)))?.unwrap_or_default())
    }

    /// Write a service's secrets file. On unix the file is made 0600 before the rename, so it is never readable by
    /// others, even for a moment.
    pub fn write_secrets(&self, id: &str, secrets: &BTreeMap<String, String>) -> io::Result<()> {
        let path = self.root.join("secrets").join(format!("{}.json", safe_id(id)?));
        let mut bytes = serde_json::to_vec_pretty(secrets).map_err(io::Error::other)?;
        bytes.push(b'\n');
        write_private(&path, &bytes)
    }

    pub fn remove_secrets(&self, id: &str) -> io::Result<()> {
        remove_if_present(&self.root.join("secrets").join(format!("{}.json", safe_id(id)?)))
    }

    // ---- paths later slices write ----

    pub fn catalog_dir(&self) -> PathBuf {
        self.path("catalog")
    }

    pub fn caddyfile_path(&self) -> PathBuf {
        self.path("edge").join("Caddyfile")
    }

    // ---- audit ----

    /// Every audit line, in order. A torn last line (crash mid-append) is skipped.
    pub fn audit(&self) -> io::Result<Vec<AuditLine>> {
        let text = match std::fs::read(self.path("audit.jsonl")) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        Ok(text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
    }

    /// Append one audit line, chained to the last. Fill every field but `seq`, `at`, `prevHash` and `hash`.
    pub fn audit_append(&self, mut line: AuditLine) -> io::Result<AuditLine> {
        let last = self.audit()?.pop();
        line.seq = last.as_ref().map_or(1, |l| l.seq + 1);
        line.at = now_ms();
        line.prev_hash = last.map_or_else(|| AUDIT_GENESIS.to_string(), |l| l.hash);
        line.hash = line.compute_hash();
        let mut bytes = serde_json::to_vec(&line).map_err(io::Error::other)?;
        bytes.push(b'\n');
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(self.path("audit.jsonl"))?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        Ok(line)
    }

    /// Whether the chain holds: each line's hash is right and names the previous one. Answers the first bad `seq`.
    pub fn audit_verify(&self) -> io::Result<Result<(), u64>> {
        let mut prev = AUDIT_GENESIS.to_string();
        for l in self.audit()? {
            if l.prev_hash != prev || l.hash != l.compute_hash() {
                return Ok(Err(l.seq));
            }
            prev = l.hash;
        }
        Ok(Ok(()))
    }
}

fn read_text(p: &Path) -> io::Result<Option<String>> {
    match std::fs::read_to_string(p) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn remove_if_present(p: &Path) -> io::Result<()> {
    match std::fs::remove_file(p) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = path.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no parent"))?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{}.{}.tmp", path.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
    let r = (|| {
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// Windows: the BattalionOS folder's ACL (the user's profile) is the protection; the write is still atomic.
#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    store::write_atomic(path, bytes)
}
