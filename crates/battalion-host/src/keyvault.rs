// SPDX-License-Identifier: MPL-2.0
//! SVC-APP-2: the OS keystore, a capability every app may ask for (`keystore` permission). One vault per BattalionOS folder
//! at `<root>/vault/` (the generic `battalion-keystore`), one passphrase, and the OS owns it: the person creates and unlocks it
//! in the OS's own sheet (`os_keystore_*`, main window only); no app ever sees the passphrase.
//!
//! - Each app reaches only its own records: [`KeyVault::app`] scopes every name to `app/<id>/<name>`. An app names its keys and
//!   values freely ([`battalion_keystore::valid_name`]); it can never name another app's.
//! - Keys sign inside the vault (minisign or SSH, one use per key) and never leave it; a value comes back as the app put it.
//! - The idle lock (`keystore.lockAfterMs`, default 30 minutes) and "lock when the OS session locks" (`keystore.lockOnOsLock`,
//!   default on) are os.json settings, changed from the OS's Settings.
//! - Locked: every app call that needs the keys fails with [`VaultError::Locked`] (code `locked`); the app asks the OS to show
//!   its unlock sheet (`keystore.unlock_prompt`) and waits for the `keystore` event.
//!
//! - UR-4: one vault per user. The owner's is `<root>/vault/` (`users/owner/vault` once migrated); another user's is
//!   `users/<uid>/vault/` ([`KeyVault::for_user`]), with its own passphrase and its own lock. An app call reaches the vault of
//!   the user whose process made it.
//!
//! Hard rule: nothing goes to Windows Credential Manager or DPAPI; the keys live only in the vault files.

use crate::Paths;
use base64::Engine;
use battalion_keystore::{Error as KsError, KdfParams, Keystore, Options, RecordKind};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use battalion_keystore::KeyUse;
pub use zeroize::Zeroizing;

/// The vault settings (os.json `keystore` section).
///
/// The KDF defaults were tuned on the reference PC (CM-K1, 2026-12-02: `kdf_tune` example, release build) to about 0.5 s per
/// unlock: Argon2id m = 256 MiB, t = 3, p = 1. A new passphrase uses the current values; an existing vault keeps the values
/// written in its `vault.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct VaultSettings {
    /// `keystore.lockAfterMs`: lock after this long with no use (default 30 minutes).
    pub lock_after_ms: u64,
    /// `keystore.kdfMemoryKib`: Argon2id memory for a new vault or passphrase.
    pub kdf_memory_kib: u32,
    /// `keystore.kdfIterations`: Argon2id passes.
    pub kdf_iterations: u32,
    /// `keystore.kdfParallelism`: Argon2id lanes.
    pub kdf_parallelism: u32,
    /// `keystore.kdfMaxMemoryKib`: the most memory an existing `vault.json` may ask for.
    pub kdf_max_memory_kib: u32,
    /// `keystore.minPassphraseChars`: the shortest new passphrase accepted.
    pub min_passphrase_chars: usize,
    /// `keystore.lockOnOsLock`: lock when the OS session locks (Windows: Win+L, the screen lock). Default on.
    pub lock_on_os_lock: bool,
    /// KEEP-OPEN-1 `keystore.stayOpenChoice`: the unlock sheet's "stay open until I lock it or close" box as the person last left it
    /// (only the choice; never a passphrase). Default off.
    pub stay_open_choice: bool,
    /// `keystore.maxValueBytes`: the largest value one app may keep under one name.
    pub max_value_bytes: usize,
    /// `keystore.maxRecords`: the most records the vault holds (all apps together).
    pub max_records: usize,
}

/// The shortest idle lock the Settings control may save (`keystore.lockAfterMs`): one minute.
pub const MIN_LOCK_AFTER_MS: u64 = 60 * 1000;
/// The longest idle lock the Settings control may save: one day.
pub const MAX_LOCK_AFTER_MS: u64 = 24 * 60 * 60 * 1000;

impl Default for VaultSettings {
    fn default() -> Self {
        VaultSettings {
            lock_after_ms: 30 * 60 * 1000,
            kdf_memory_kib: 256 * 1024,
            kdf_iterations: 3,
            kdf_parallelism: 1,
            kdf_max_memory_kib: 1024 * 1024,
            min_passphrase_chars: 8,
            lock_on_os_lock: true,
            stay_open_choice: false,
            max_value_bytes: 64 * 1024,
            max_records: 4096,
        }
    }
}

impl VaultSettings {
    pub fn load(paths: &Paths) -> VaultSettings {
        battalion_app_api::settings::section_for(&paths.os_json(), Some(&paths.user_json()), "keystore")
    }

    fn options(&self) -> Options {
        Options {
            lock_after: Duration::from_millis(self.lock_after_ms),
            kdf: KdfParams { memory_kib: self.kdf_memory_kib, iterations: self.kdf_iterations, parallelism: self.kdf_parallelism },
            max_kdf_memory_kib: self.kdf_max_memory_kib,
            min_passphrase_chars: self.min_passphrase_chars,
            max_value_bytes: self.max_value_bytes,
            max_records: self.max_records,
            ..Options::default()
        }
    }
}

/// Why a vault call failed. [`VaultError::code`] is stable for UIs and apps; the `Display` text starts with the code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultError {
    /// The vault is locked: the person unlocks it in the OS's sheet, then the app tries again.
    Locked,
    /// No vault yet: the person creates one in the OS's sheet.
    NoVault,
    /// A vault exists already; it is never overwritten.
    AlreadyExists,
    WrongPassphrase,
    WeakPassphrase,
    /// The app has nothing under that name.
    NotFound(String),
    /// That name holds a key of another use, or a value where a key was asked for (or the other way round).
    WrongKind,
    /// Not a name an app may use.
    BadName,
    /// Over `keystore.maxValueBytes` or `keystore.maxRecords`.
    TooLarge,
    /// The vault files are damaged, or an I/O error.
    Failed(String),
}

impl VaultError {
    pub fn code(&self) -> &'static str {
        match self {
            VaultError::Locked => "locked",
            VaultError::NoVault => "no-vault",
            VaultError::AlreadyExists => "already-exists",
            VaultError::WrongPassphrase => "wrong-passphrase",
            VaultError::WeakPassphrase => "weak-passphrase",
            VaultError::NotFound(_) => "not-found",
            VaultError::WrongKind => "wrong-kind",
            VaultError::BadName => "bad-name",
            VaultError::TooLarge => "too-large",
            VaultError::Failed(_) => "failed",
        }
    }
}

impl std::fmt::Display for VaultError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let code = self.code();
        match self {
            VaultError::Locked => write!(f, "{code}: the keystore is locked; unlock it in BattalionOS and try again"),
            VaultError::NoVault => write!(f, "{code}: there is no keystore yet; create one in BattalionOS with a passphrase"),
            VaultError::AlreadyExists => write!(f, "{code}: a keystore exists already"),
            VaultError::WrongPassphrase => write!(f, "{code}: wrong passphrase"),
            VaultError::WeakPassphrase => write!(f, "{code}: the passphrase is too short"),
            VaultError::NotFound(n) => write!(f, "{code}: nothing named '{n}'"),
            VaultError::WrongKind => write!(f, "{code}: that name holds something else"),
            VaultError::BadName => write!(f, "{code}: names are 1 to 128 of A-Z a-z 0-9 . _ - / (no empty, '.' or '..' part)"),
            VaultError::TooLarge => write!(f, "{code}: too large for the keystore"),
            VaultError::Failed(m) => write!(f, "{code}: {m}"),
        }
    }
}

impl std::error::Error for VaultError {}

impl VaultError {
    /// An error of the keystore crate, for an app call (`NotFound` names the app's own name, never the scoped one).
    fn from_ks(e: KsError, name: &str) -> VaultError {
        match e {
            KsError::Locked => VaultError::Locked,
            KsError::NoVault => VaultError::NoVault,
            KsError::AlreadyExists => VaultError::AlreadyExists,
            KsError::WrongPassphrase => VaultError::WrongPassphrase,
            KsError::WeakPassphrase => VaultError::WeakPassphrase,
            KsError::NotFound(_) => VaultError::NotFound(name.to_string()),
            KsError::WrongKeyType => VaultError::WrongKind,
            KsError::BadName => VaultError::BadName,
            KsError::TooLarge => VaultError::TooLarge,
            e => VaultError::Failed(e.to_string()),
        }
    }
}

impl From<KsError> for VaultError {
    fn from(e: KsError) -> Self {
        VaultError::from_ks(e, "")
    }
}

/// What `os_keystore_status` and `keystore.status` answer. Never a secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultStatus {
    /// Whether a vault has been created.
    pub exists: bool,
    pub unlocked: bool,
    pub lock_after_ms: u64,
    /// The shortest new passphrase `create` accepts (`keystore.minPassphraseChars`), for the create sheet's rule.
    pub min_passphrase_chars: usize,
    /// Whether the vault locks when the OS session locks (`keystore.lockOnOsLock`).
    pub lock_on_os_lock: bool,
    /// KEEP-OPEN-1: this unlocked session stays open (no idle lock) until Lock or close.
    pub stay_open: bool,
    /// KEEP-OPEN-1: the box as the person last left it, for the next unlock sheet.
    pub stay_open_choice: bool,
}

/// The longest name an app may use (the scoped name `app/<id>/<name>` must fit the keystore's limit).
pub const MAX_APP_NAME_LEN: usize = 128;

const COPY_NAME: &str = "copy";
const COPY_B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

/// The short-lived folder of [`KeyVault::seal_copy`] / [`KeyVault::open_copy`]; removed on drop.
struct CopyDir(std::path::PathBuf);

impl CopyDir {
    fn new(home: &Paths) -> Result<CopyDir, VaultError> {
        let mut r = [0u8; 8];
        getrandom::getrandom(&mut r).map_err(|e| VaultError::Failed(e.to_string()))?;
        let d = home.vault_dir().join(format!("copy-{}", r.iter().map(|b| format!("{b:02x}")).collect::<String>()));
        std::fs::create_dir_all(&d).map_err(|e| VaultError::Failed(e.to_string()))?;
        Ok(CopyDir(d))
    }
}

impl Drop for CopyDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The vault of one BattalionOS folder. Cheap to clone; every clone is the same vault.
#[derive(Clone, Debug)]
pub struct KeyVault {
    ks: Arc<Keystore>,
    /// Shared by every clone, so `status` reports what the vault uses.
    lock_after_ms: Arc<AtomicU64>,
    lock_on_os_lock: Arc<AtomicBool>,
    stay_open_choice: Arc<AtomicBool>,
    min_passphrase_chars: usize,
    /// UR-4: the home this vault was opened for (its user scope) and the settings, to open the other users' vaults.
    home: Paths,
    settings: VaultSettings,
    /// UR-4: the other users' vaults, opened on first use and kept (so an unlock lasts), shared by every clone.
    others: Arc<Mutex<HashMap<crate::paths::UserId, KeyVault>>>,
}

impl KeyVault {
    /// The vault at `<root>/vault/`, locked, with the settings of `os.json`.
    pub fn open(paths: &Paths) -> KeyVault {
        Self::open_with(paths, &VaultSettings::load(paths))
    }

    /// [`Self::open`] with the given settings.
    pub fn open_with(paths: &Paths, settings: &VaultSettings) -> KeyVault {
        KeyVault {
            ks: Arc::new(Keystore::open_dir(paths.vault_dir(), settings.options())),
            lock_after_ms: Arc::new(AtomicU64::new(settings.lock_after_ms)),
            lock_on_os_lock: Arc::new(AtomicBool::new(settings.lock_on_os_lock)),
            stay_open_choice: Arc::new(AtomicBool::new(settings.stay_open_choice)),
            min_passphrase_chars: settings.min_passphrase_chars,
            home: paths.clone(),
            settings: settings.clone(),
            others: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// UR-4: the vault of `uid`: this one when it is theirs, else theirs at `users/<uid>/vault/` (opened once, locked, with
    /// the same settings). Two users never share a vault, a passphrase or an unlock.
    pub fn for_user(&self, uid: &crate::paths::UserId) -> KeyVault {
        if self.home.user() == *uid {
            return self.clone();
        }
        let mut m = self.others.lock().unwrap_or_else(|p| p.into_inner());
        // UR-FIX-2: opened with the lock settings in force now (a Settings change since start included), not those of the start.
        let settings = VaultSettings { lock_after_ms: self.lock_after_ms.load(Ordering::Relaxed), lock_on_os_lock: self.locks_on_os_lock(), ..self.settings.clone() };
        m.entry(uid.clone()).or_insert_with(|| KeyVault::open_with(&self.home.system().as_user(uid), &settings)).clone()
    }

    /// UR-4: whose vault this is.
    pub fn user(&self) -> crate::paths::UserId {
        self.home.user()
    }

    /// UR-4: lock this vault and every other user's opened through it (shutdown, the OS session locking).
    pub fn lock_all(&self) {
        self.lock();
        for v in self.others.lock().unwrap_or_else(|p| p.into_inner()).values() {
            v.lock();
        }
    }

    /// UR-FIX-4: lock the vault of `uid` only (a user switch or sign-out drops the previous user's secrets). A vault never
    /// opened in this run is not opened just to lock it; other users' vaults are untouched.
    pub fn lock_user(&self, uid: &crate::paths::UserId) {
        if self.home.user() == *uid {
            self.lock();
        } else if let Some(v) = self.others.lock().unwrap_or_else(|p| p.into_inner()).get(uid) {
            v.lock();
        }
    }

    /// The vault itself (the OS's own signers; never handed to an app).
    pub fn keystore(&self) -> Arc<Keystore> {
        self.ks.clone()
    }

    pub fn status(&self) -> VaultStatus {
        let exists = self.ks.exists();
        VaultStatus {
            exists,
            unlocked: exists && self.ks.is_unlocked(),
            lock_after_ms: self.lock_after_ms.load(Ordering::Relaxed),
            min_passphrase_chars: self.min_passphrase_chars,
            lock_on_os_lock: self.lock_on_os_lock.load(Ordering::Relaxed),
            stay_open: exists && self.ks.is_stay_open(),
            stay_open_choice: self.stay_open_choice.load(Ordering::Relaxed),
        }
    }

    /// First use: a new, empty vault sealed by `passphrase`, left unlocked. Refused if one exists. The OS's sheet only.
    pub fn create(&self, passphrase: &str) -> Result<VaultStatus, VaultError> {
        self.ks.create(passphrase)?;
        Ok(self.status())
    }

    /// The OS's sheet only.
    pub fn unlock(&self, passphrase: &str) -> Result<VaultStatus, VaultError> {
        self.ks.unlock(passphrase)?;
        Ok(self.status())
    }

    /// KEEP-OPEN-1: unlock with the sheet's box: `stay_open` = no idle lock for this unlocked session (Lock, the OS session
    /// locking if that setting is on, and quitting still lock). The OS's sheet only.
    pub fn unlock_stay(&self, passphrase: &str, stay_open: bool) -> Result<VaultStatus, VaultError> {
        self.ks.unlock_stay(passphrase, stay_open)?;
        Ok(self.status())
    }

    /// KEEP-OPEN-1: remember the box (os.json `keystore.stayOpenChoice`; the other keys stay). Best effort: a file that cannot
    /// be written only means the box is not remembered. Never touches a passphrase.
    pub fn remember_stay_open(&self, paths: &Paths, on: bool) {
        self.stay_open_choice.store(on, Ordering::Relaxed);
        let mut os: serde_json::Value = match crate::store::read_json(&paths.os_json()) {
            Ok(v) => v.unwrap_or_else(|| serde_json::json!({})),
            Err(_) => return,
        };
        let Some(obj) = os.as_object_mut() else { return };
        let Some(section) = obj.entry("keystore").or_insert_with(|| serde_json::json!({})).as_object_mut() else { return };
        if section.get("stayOpenChoice").and_then(|v| v.as_bool()) == Some(on) {
            return;
        }
        section.insert("stayOpenChoice".into(), serde_json::json!(on));
        if paths.ensure().is_ok() {
            let _ = crate::store::write_json(&paths.os_json(), &os);
        }
    }

    /// Lock now ("Lock now", the OS session locking, shutdown): the keys are wiped from memory.
    pub fn lock(&self) {
        self.ks.lock();
    }

    /// KEYS-UI-1: check the passphrase without changing the lock state, for an action that always asks for it.
    pub fn verify_passphrase(&self, passphrase: &str) -> Result<(), VaultError> {
        Ok(self.ks.verify_passphrase(passphrase)?)
    }

    /// KEYS-UI-1: `value` sealed by another passphrase, as text that can be kept in a file: a small keystore of its own, made in a
    /// folder beside the vault's files that goes away again (it only ever holds sealed files).
    pub fn seal_copy(&self, passphrase: &str, value: &[u8]) -> Result<String, VaultError> {
        let dir = CopyDir::new(&self.home)?;
        let ks = Keystore::open_dir(&dir.0, Options { reap_every: None, ..self.settings.options() });
        ks.create(passphrase)?;
        ks.value_put(COPY_NAME, value)?;
        let read = |f: &str| std::fs::read(dir.0.join(f)).map(|b| COPY_B64.encode(b)).map_err(|e| VaultError::Failed(e.to_string()));
        Ok(format!("{}.{}", read("vault.json")?, read("vault.bin")?))
    }

    /// KEYS-UI-1: what [`Self::seal_copy`] sealed.
    pub fn open_copy(&self, passphrase: &str, sealed: &str) -> Result<Zeroizing<Vec<u8>>, VaultError> {
        let bad = || VaultError::Failed("not a sealed copy".into());
        let (json, bin) = sealed.split_once('.').ok_or_else(bad)?;
        let dir = CopyDir::new(&self.home)?;
        for (f, text) in [("vault.json", json), ("vault.bin", bin)] {
            std::fs::write(dir.0.join(f), COPY_B64.decode(text).map_err(|_| bad())?).map_err(|e| VaultError::Failed(e.to_string()))?;
        }
        let ks = Keystore::open_dir(&dir.0, Options { reap_every: None, ..self.settings.options() });
        ks.unlock(passphrase)?;
        Ok(ks.value_get(COPY_NAME)?)
    }

    /// Change the idle lock.
    pub fn set_lock_after_ms(&self, ms: u64) {
        self.ks.set_lock_after(Duration::from_millis(ms));
        self.lock_after_ms.store(ms, Ordering::Relaxed);
    }

    /// Whether the OS session locking should lock the vault (`keystore.lockOnOsLock`).
    pub fn locks_on_os_lock(&self) -> bool {
        self.lock_on_os_lock.load(Ordering::Relaxed)
    }

    /// The Settings control: the idle lock (`lock_after_ms`, from [`MIN_LOCK_AFTER_MS`] to [`MAX_LOCK_AFTER_MS`]) and the lock on
    /// the OS session locking. Written to os.json `keystore` (the other keys of the file stay), then applied. A field left out is
    /// unchanged. Nothing is written when a value is refused or os.json cannot be read.
    pub fn save_settings(&self, paths: &Paths, lock_after_ms: Option<u64>, lock_on_os_lock: Option<bool>) -> Result<VaultStatus, VaultError> {
        if let Some(ms) = lock_after_ms {
            if !(MIN_LOCK_AFTER_MS..=MAX_LOCK_AFTER_MS).contains(&ms) {
                return Err(VaultError::Failed(format!("lockAfterMs must be from {MIN_LOCK_AFTER_MS} to {MAX_LOCK_AFTER_MS}")));
            }
        }
        let fail = VaultError::Failed;
        let mut os: serde_json::Value = match crate::store::read_json(&paths.os_json()) {
            Ok(v) => v.unwrap_or_else(|| serde_json::json!({})),
            Err(e) => return Err(fail(format!("os.json is unreadable, left as it was: {e}"))),
        };
        let obj = os.as_object_mut().ok_or_else(|| fail("os.json is not an object".into()))?;
        let section = obj.entry("keystore").or_insert_with(|| serde_json::json!({}));
        let section = section.as_object_mut().ok_or_else(|| fail("os.json keystore is not an object".into()))?;
        if let Some(ms) = lock_after_ms {
            section.insert("lockAfterMs".into(), serde_json::json!(ms));
        }
        if let Some(on) = lock_on_os_lock {
            section.insert("lockOnOsLock".into(), serde_json::json!(on));
        }
        paths.ensure().map_err(|e| fail(e.to_string()))?;
        crate::store::write_json(&paths.os_json(), &os).map_err(|e| fail(e.to_string()))?;
        // UR-FIX-2: the lock settings are the machine's: every user's vault opened through this one follows them too.
        let others: Vec<KeyVault> = self.others.lock().unwrap_or_else(|p| p.into_inner()).values().cloned().collect();
        for v in std::iter::once(self).chain(others.iter()) {
            if let Some(ms) = lock_after_ms {
                v.set_lock_after_ms(ms);
            }
            if let Some(on) = lock_on_os_lock {
                v.lock_on_os_lock.store(on, Ordering::Relaxed);
            }
        }
        Ok(self.status())
    }

    /// The keystore as app `id` sees it: only names under `app/<id>/`.
    pub fn app(&self, id: &str) -> Result<AppVault, VaultError> {
        if !battalion_app_api::manifest::valid_id(id) {
            return Err(VaultError::Failed(format!("'{id}' is not an app id")));
        }
        Ok(AppVault { ks: self.ks.clone(), prefix: format!("app/{id}/") })
    }

    /// PAIR-1: the vault as the OS itself keeps one family of records (`os/<scope>/`), apart from every app's names
    /// (`app/<id>/`). `scope` is lower-case letters only; no app reaches it.
    pub fn os_scope(&self, scope: &str) -> Result<AppVault, VaultError> {
        if scope.is_empty() || !scope.bytes().all(|c| c.is_ascii_lowercase()) {
            return Err(VaultError::BadName);
        }
        Ok(AppVault { ks: self.ks.clone(), prefix: format!("os/{scope}/") })
    }

    /// Forget everything app `id` kept (its removal with "delete its data"). Needs the vault unlocked; `0` when it kept nothing.
    pub fn forget_app(&self, id: &str) -> Result<usize, VaultError> {
        let a = self.app(id)?;
        if !self.ks.exists() {
            return Ok(0);
        }
        Ok(self.ks.remove_prefix(&a.prefix)?)
    }
}

/// One app's view of the vault. Every name is the app's own; the scope is added here and never shown back.
#[derive(Clone, Debug)]
pub struct AppVault {
    ks: Arc<Keystore>,
    prefix: String,
}

impl AppVault {
    fn scoped(&self, name: &str) -> Result<String, VaultError> {
        if name.len() > MAX_APP_NAME_LEN || !battalion_keystore::valid_name(name) {
            return Err(VaultError::BadName);
        }
        Ok(format!("{}{name}", self.prefix))
    }

    /// The key `name` for `usage` (made now when there is none, which needs the vault unlocked): its public half.
    pub fn ensure_key(&self, name: &str, usage: KeyUse) -> Result<String, VaultError> {
        self.ks.ensure_key(&self.scoped(name)?, usage).map_err(|e| VaultError::from_ks(e, name))
    }

    /// A key's public half (also while locked).
    pub fn public(&self, name: &str) -> Result<String, VaultError> {
        self.ks.public(&self.scoped(name)?).map_err(|e| VaultError::from_ks(e, name))
    }

    /// A minisign signature (prehashed `ED`) of `bytes` by the `sign` key `name`, with `trusted_comment`.
    pub fn sign(&self, name: &str, bytes: &[u8], trusted_comment: &str) -> Result<String, VaultError> {
        self.ks.sign(&self.scoped(name)?, bytes, trusted_comment).map_err(|e| VaultError::from_ks(e, name))
    }

    /// An SSH signature blob of `data` by the `ssh` key `name`.
    pub fn ssh_sign(&self, name: &str, data: &[u8]) -> Result<Vec<u8>, VaultError> {
        self.ks.ssh_sign(&self.scoped(name)?, data).map_err(|e| VaultError::from_ks(e, name))
    }

    pub fn value_put(&self, name: &str, value: &[u8]) -> Result<(), VaultError> {
        self.ks.value_put(&self.scoped(name)?, value).map_err(|e| VaultError::from_ks(e, name))
    }

    pub fn value_get(&self, name: &str) -> Result<Zeroizing<Vec<u8>>, VaultError> {
        self.ks.value_get(&self.scoped(name)?).map_err(|e| VaultError::from_ks(e, name))
    }

    pub fn remove(&self, name: &str) -> Result<bool, VaultError> {
        self.ks.remove(&self.scoped(name)?).map_err(|e| VaultError::from_ks(e, name))
    }

    /// The app's own names and what each holds (`sign`, `ssh` or `value`). Needs the vault unlocked.
    pub fn list(&self) -> Result<Vec<(String, &'static str)>, VaultError> {
        Ok(self
            .ks
            .list(&self.prefix)?
            .into_iter()
            .map(|(n, k)| {
                (n[self.prefix.len()..].to_string(), match k {
                    RecordKind::Key(u) => u.name(),
                    RecordKind::Value => "value",
                })
            })
            .collect())
    }

    /// The vault's own name of the app's key `name`: the OS's `ssh.*` calls sign with it on the app's behalf (it is never shown
    /// to the app).
    pub fn vault_name(&self, name: &str) -> Result<String, VaultError> {
        self.scoped(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASS: &str = "correct horse battery";

    fn cheap() -> VaultSettings {
        VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..VaultSettings::default() }
    }

    #[test]
    fn opens_under_root_vault_and_is_created_by_the_os() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        let v = KeyVault::open_with(&paths, &cheap());
        let s = v.status();
        assert!(!s.exists && !s.unlocked);
        assert_eq!(v.unlock("whatever-pass"), Err(VaultError::NoVault));
        assert_eq!(v.app("example-a").unwrap().ensure_key("device", KeyUse::Sign), Err(VaultError::NoVault));
        assert_eq!(v.create("short"), Err(VaultError::WeakPassphrase));
        let s = v.create(PASS).unwrap();
        assert!(s.exists && s.unlocked);
        assert!(dir.path().join("vault/vault.json").is_file());
        assert!(!dir.path().join("keystore").exists(), "the CM-A6 folder of an older OS is left alone");
    }

    #[test]
    fn each_app_reaches_only_its_own_names() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        let v = KeyVault::open_with(&paths, &cheap());
        v.create(PASS).unwrap();
        let a = v.app("example-a").unwrap();
        let b = v.app("example-b").unwrap();
        let pa = a.ensure_key("device", KeyUse::Sign).unwrap();
        let pb = b.ensure_key("device", KeyUse::Sign).unwrap();
        assert_ne!(pa, pb, "the same name is two keys in two apps");
        a.value_put("token", b"A").unwrap();
        assert_eq!(b.value_get("token"), Err(VaultError::NotFound("token".into())));
        for escape in ["../example-a/token", "/token", "a//b", ""] {
            assert_eq!(b.value_get(escape), Err(VaultError::BadName), "{escape:?}");
        }
        assert_eq!(a.list().unwrap(), vec![("device".to_string(), "sign"), ("token".to_string(), "value")]);
        assert!(v.app("Bad Id").is_err());
        // Removing app a's data leaves b's.
        assert_eq!(v.forget_app("example-a").unwrap(), 2);
        assert_eq!(a.public("device"), Err(VaultError::NotFound("device".into())));
        assert_eq!(b.public("device").unwrap(), pb);
    }

    #[test]
    fn locked_means_no_signature_and_errors_carry_codes() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        let v = KeyVault::open_with(&paths, &cheap());
        v.create(PASS).unwrap();
        let a = v.app("example-a").unwrap();
        let ssh = a.ensure_key("ssh", KeyUse::Ssh).unwrap();
        v.lock();
        let e = a.ssh_sign("ssh", b"x").unwrap_err();
        assert_eq!(e, VaultError::Locked);
        assert!(e.to_string().starts_with("locked"));
        assert_eq!(a.public("ssh").unwrap(), ssh, "public halves read while locked");
        assert_eq!(a.ensure_key("ssh", KeyUse::Ssh).unwrap(), ssh);
        assert_eq!(a.ensure_key("ssh", KeyUse::Sign), Err(VaultError::WrongKind));
        v.unlock(PASS).unwrap();
        assert!(a.ssh_sign("ssh", b"x").is_ok());
    }

    #[test]
    fn stay_open_is_per_unlock_lock_still_locks_and_only_the_choice_is_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        std::fs::write(paths.os_json(), r#"{"other": 1, "keystore": {"lockOnOsLock": false}}"#).unwrap();
        let v = KeyVault::open_with(&paths, &cheap());
        v.create(PASS).unwrap();
        v.lock();
        let s = v.unlock_stay(PASS, true).unwrap();
        assert!(s.unlocked && s.stay_open);
        v.remember_stay_open(&paths, true);
        assert!(v.status().stay_open_choice);
        v.lock();
        assert!(!v.status().unlocked && !v.status().stay_open, "Lock still locks");
        assert!(!v.unlock(PASS).unwrap().stay_open, "a plain unlock is today's behaviour");
        let os_text = std::fs::read_to_string(paths.os_json()).unwrap();
        let os: serde_json::Value = serde_json::from_str(&os_text).unwrap();
        assert_eq!((os["other"].clone(), os["keystore"]["stayOpenChoice"].clone(), os["keystore"]["lockOnOsLock"].clone()), (1.into(), true.into(), false.into()));
        assert!(!os_text.contains(PASS), "never the passphrase");
        assert!(VaultSettings::load(&paths).stay_open_choice);
    }

    #[test]
    fn settings_live_in_os_json_keystore() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        std::fs::write(paths.os_json(), r#"{"other": 1, "keystore": {"lockAfterMs": 120000}}"#).unwrap();
        assert_eq!(VaultSettings::load(&paths).lock_after_ms, 120_000);
        let v = KeyVault::open_with(&paths, &cheap());
        assert!(v.save_settings(&paths, Some(5), None).is_err());
        let s = v.save_settings(&paths, Some(MIN_LOCK_AFTER_MS), Some(false)).unwrap();
        assert_eq!((s.lock_after_ms, s.lock_on_os_lock), (MIN_LOCK_AFTER_MS, false));
        let os: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(paths.os_json()).unwrap()).unwrap();
        assert_eq!(os["other"], 1);
        assert_eq!(os["keystore"]["lockOnOsLock"], false);
    }
}
