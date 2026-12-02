// SPDX-License-Identifier: MPL-2.0
//! CM-K1: the OS's key vault, wired in (CLOUD-MANAGER 4.1, 4.6). The vault itself is `battalion-keystore` (CM-A6); this
//! module opens it at `<home>/keystore/`, applies the settings, and hands out signers that sign inside it.
//!
//! - [`KeyVault::open`]: the vault of a BattalionOS folder, locked. Nothing is read until it is used.
//! - [`KeyVault::create`] (first use, with a new passphrase), [`KeyVault::unlock`], [`KeyVault::lock`]; the idle lock is
//!   the `services.lockAfterMs` setting (default 30 minutes).
//! - [`KeyVault::services_signer`]: signs Cloud Manager messages (commands, sessions, pairing, rotation) with
//!   `KeyRef::ServicesDevice`. The SSH identity (`KeyRef::SshDevice`) signs through `battalion-ssh`'s `VaultSshSigner`.
//! - **Locked**: every signature asked for while the vault is locked fails with [`VaultError::Locked`], whose text starts
//!   with `locked` so a UI can turn it into an unlock prompt.
//!
//! Hard rule: nothing goes to Windows Credential Manager or DPAPI; the keys live only in the vault files.

use crate::Paths;
use battalion_keystore::{Error as KsError, KdfParams, KeyRef, Keystore, Options};
use battalion_services_api::message::{self, MessageError, SignedFields};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub use zeroize::Zeroizing;

/// The vault settings (os.json `services` section).
///
/// The KDF defaults were tuned on the reference PC (CM-K1, 2026-12-02: `kdf_tune` example, release build) to about
/// 0.5 s per unlock: Argon2id m = 256 MiB, t = 3, p = 1 measured 0.524 s (t = 2: 0.391 s; m = 384 MiB, t = 2: 0.577 s). A new passphrase uses the current values; an existing vault
/// keeps the values written in its `vault.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct VaultSettings {
    /// `services.lockAfterMs`: lock after this long with no signature (default 30 minutes).
    pub lock_after_ms: u64,
    /// `services.kdfMemoryKib`: Argon2id memory for a new vault or passphrase.
    pub kdf_memory_kib: u32,
    /// `services.kdfIterations`: Argon2id passes.
    pub kdf_iterations: u32,
    /// `services.kdfParallelism`: Argon2id lanes.
    pub kdf_parallelism: u32,
    /// `services.kdfMaxMemoryKib`: the most memory an existing `vault.json` may ask for (a planted file cannot exhaust
    /// memory).
    pub kdf_max_memory_kib: u32,
    /// `services.minPassphraseChars`: the shortest new passphrase accepted.
    pub min_passphrase_chars: usize,
}

impl Default for VaultSettings {
    fn default() -> Self {
        VaultSettings {
            lock_after_ms: 30 * 60 * 1000,
            kdf_memory_kib: 256 * 1024,
            kdf_iterations: 3,
            kdf_parallelism: 1,
            kdf_max_memory_kib: 1024 * 1024,
            min_passphrase_chars: 8,
        }
    }
}

impl VaultSettings {
    pub fn load(paths: &Paths) -> VaultSettings {
        battalion_app_api::settings::section(&paths.os_json(), "services")
    }

    fn options(&self) -> Options {
        Options {
            lock_after: Duration::from_millis(self.lock_after_ms),
            kdf: KdfParams { memory_kib: self.kdf_memory_kib, iterations: self.kdf_iterations, parallelism: self.kdf_parallelism },
            max_kdf_memory_kib: self.kdf_max_memory_kib,
            min_passphrase_chars: self.min_passphrase_chars,
            ..Options::default()
        }
    }
}

/// Why a vault call failed. [`VaultError::code`] is stable for UIs; the `Display` text starts with the code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultError {
    /// The vault is locked: ask the person to unlock it (`os_keystore_unlock`), then try again.
    Locked,
    /// No vault yet: create one (`os_keystore_create`).
    NoVault,
    /// A vault exists already; it is never overwritten.
    AlreadyExists,
    WrongPassphrase,
    WeakPassphrase,
    /// A message field breaks the signed-message rules (nothing was signed).
    BadMessage(String),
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
            VaultError::BadMessage(_) => "bad-message",
            VaultError::Failed(_) => "failed",
        }
    }
}

impl std::fmt::Display for VaultError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let code = self.code();
        match self {
            VaultError::Locked => write!(f, "{code}: the keystore is locked; unlock it and try again"),
            VaultError::NoVault => write!(f, "{code}: there is no keystore yet; create one with a passphrase"),
            VaultError::AlreadyExists => write!(f, "{code}: a keystore exists already"),
            VaultError::WrongPassphrase => write!(f, "{code}: wrong passphrase"),
            VaultError::WeakPassphrase => write!(f, "{code}: the passphrase is too short"),
            VaultError::BadMessage(m) => write!(f, "{code}: {m}"),
            VaultError::Failed(m) => write!(f, "{code}: {m}"),
        }
    }
}

impl std::error::Error for VaultError {}

impl From<KsError> for VaultError {
    fn from(e: KsError) -> Self {
        match e {
            KsError::Locked => VaultError::Locked,
            KsError::NoVault => VaultError::NoVault,
            KsError::AlreadyExists => VaultError::AlreadyExists,
            KsError::WrongPassphrase => VaultError::WrongPassphrase,
            KsError::WeakPassphrase => VaultError::WeakPassphrase,
            e => VaultError::Failed(e.to_string()),
        }
    }
}

impl From<MessageError> for VaultError {
    fn from(e: MessageError) -> Self {
        VaultError::BadMessage(e.to_string())
    }
}

/// What `os_keystore_status` answers. Public keys only; never a secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultStatus {
    /// Whether a vault has been created.
    pub exists: bool,
    pub unlocked: bool,
    pub lock_after_ms: u64,
    /// The services device key (minisign public key line), once a vault exists.
    pub services_public: Option<String>,
    /// The SSH identity (`ssh-ed25519 ...`), once a vault exists.
    pub ssh_public: Option<String>,
}

/// The vault of one BattalionOS folder. Cheap to clone; every clone is the same vault.
#[derive(Clone, Debug)]
pub struct KeyVault {
    ks: Arc<Keystore>,
    /// Shared by every clone, so `status` reports what the vault uses.
    lock_after_ms: Arc<AtomicU64>,
}

impl KeyVault {
    /// The vault at `<root>/keystore/`, locked, with the settings of `os.json`.
    pub fn open(paths: &Paths) -> KeyVault {
        Self::open_with(paths, &VaultSettings::load(paths))
    }

    /// [`Self::open`] with the given settings.
    pub fn open_with(paths: &Paths, settings: &VaultSettings) -> KeyVault {
        KeyVault { ks: Arc::new(Keystore::open(paths.root(), settings.options())), lock_after_ms: Arc::new(AtomicU64::new(settings.lock_after_ms)) }
    }

    /// The vault itself, for signers in other crates (`battalion_ssh::VaultSshSigner`).
    pub fn keystore(&self) -> Arc<Keystore> {
        self.ks.clone()
    }

    pub fn status(&self) -> VaultStatus {
        let exists = self.ks.exists();
        VaultStatus {
            exists,
            unlocked: exists && self.ks.is_unlocked(),
            lock_after_ms: self.lock_after_ms.load(Ordering::Relaxed),
            services_public: exists.then(|| self.ks.public(KeyRef::ServicesDevice).ok()).flatten(),
            ssh_public: exists.then(|| self.ks.public(KeyRef::SshDevice).ok()).flatten(),
        }
    }

    /// First use: a new vault with fresh keys, sealed by `passphrase`, left unlocked. Refused if one exists.
    pub fn create(&self, passphrase: &str) -> Result<VaultStatus, VaultError> {
        self.ks.create(passphrase)?;
        Ok(self.status())
    }

    pub fn unlock(&self, passphrase: &str) -> Result<VaultStatus, VaultError> {
        self.ks.unlock(passphrase)?;
        Ok(self.status())
    }

    /// Lock now ("Lock now", the OS locking, shutdown): the keys are wiped from memory.
    pub fn lock(&self) {
        self.ks.lock();
    }

    /// Change the idle lock (`services.lockAfterMs` changed).
    pub fn set_lock_after_ms(&self, ms: u64) {
        self.ks.set_lock_after(Duration::from_millis(ms));
        self.lock_after_ms.store(ms, Ordering::Relaxed);
    }

    pub fn services_signer(&self) -> ServicesSigner {
        ServicesSigner { ks: self.ks.clone() }
    }
}

/// Signs Cloud Manager messages with the services device key (`KeyRef::ServicesDevice`, minisign prehashed `ED`, the
/// `devicekey.rs` format), inside the vault. The trusted comment is the message's domain, as `DeviceSigned` expects.
#[derive(Clone, Debug)]
pub struct ServicesSigner {
    ks: Arc<Keystore>,
}

impl ServicesSigner {
    /// The device key's public line (the `key` a manager pins). Works while locked.
    pub fn public_line(&self) -> Result<String, VaultError> {
        Ok(self.ks.public(KeyRef::ServicesDevice)?)
    }

    fn sign(&self, text: &str, domain: &str) -> Result<String, VaultError> {
        Ok(self.ks.sign(KeyRef::ServicesDevice, text.as_bytes(), domain)?)
    }

    /// A signed command (`battalionos-services-v1`): the `.minisig` text for `Proof::Signed.signature`.
    pub fn sign_command(&self, fields: &SignedFields) -> Result<String, VaultError> {
        self.sign(&fields.message()?, message::DOMAIN)
    }

    /// A session challenge (`battalionos-services-session-v1`).
    pub fn sign_session(&self, instance_id: &str, device_id: &str, at: u64, nonce: &str) -> Result<String, VaultError> {
        self.sign(&message::session_message(instance_id, device_id, at, nonce)?, message::SESSION_DOMAIN)
    }

    /// The first pairing (`battalionos-services-pair-v1`).
    pub fn sign_pair(&self, instance_id: &str, code: &str, device_id: &str, at: u64, nonce: &str) -> Result<String, VaultError> {
        self.sign(&message::pair_message(instance_id, code, device_id, at, nonce)?, message::PAIR_DOMAIN)
    }

    /// The new key's agreement in `devices.rotate` (`battalionos-services-rotate-v1`), when this vault holds the new key.
    pub fn sign_rotate(&self, instance_id: &str, device_id: &str, old_key_fingerprint: &str, at: u64) -> Result<String, VaultError> {
        self.sign(&message::rotate_message(instance_id, device_id, old_key_fingerprint, at)?, message::ROTATE_DOMAIN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cheap() -> VaultSettings {
        VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..VaultSettings::default() }
    }

    #[test]
    fn opens_under_home_keystore_and_creates_on_first_use() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        let v = KeyVault::open_with(&paths, &cheap());
        let s = v.status();
        assert!(!s.exists && !s.unlocked && s.services_public.is_none());
        assert_eq!(v.unlock("whatever-pass"), Err(VaultError::NoVault));
        assert_eq!(v.create("short"), Err(VaultError::WeakPassphrase));
        let s = v.create("correct horse battery").unwrap();
        assert!(s.exists && s.unlocked);
        assert!(s.ssh_public.as_deref().unwrap().starts_with("ssh-ed25519 "));
        assert!(dir.path().join("keystore").join("vault.json").is_file());
        assert!(dir.path().join("keystore").join("vault.bin").is_file());
        assert_eq!(v.create("correct horse battery"), Err(VaultError::AlreadyExists));
    }

    #[test]
    fn a_locked_vault_says_locked_and_unlock_brings_it_back() {
        let dir = tempfile::tempdir().unwrap();
        let v = KeyVault::open_with(&Paths::new(dir.path()), &cheap());
        v.create("correct horse battery").unwrap();
        let signer = v.services_signer();
        let public = signer.public_line().unwrap();
        v.lock();
        assert!(!v.status().unlocked);
        // The public key still reads while locked; a signature does not.
        assert_eq!(signer.public_line().unwrap(), public);
        let e = signer.sign_session("mgr-1", "pc", 1, "nonce-0000000000000000").unwrap_err();
        assert_eq!(e, VaultError::Locked);
        assert!(e.to_string().starts_with("locked"));
        assert_eq!(v.unlock("not the passphrase"), Err(VaultError::WrongPassphrase));
        v.unlock("correct horse battery").unwrap();
        assert!(signer.sign_session("mgr-1", "pc", 1, "nonce-0000000000000000").is_ok());
    }

    #[test]
    fn the_idle_lock_follows_the_setting() {
        let dir = tempfile::tempdir().unwrap();
        let v = KeyVault::open_with(&Paths::new(dir.path()), &cheap());
        v.create("correct horse battery").unwrap();
        v.set_lock_after_ms(0);
        assert_eq!(v.services_signer().sign_session("mgr-1", "pc", 1, "nonce-0000000000000000"), Err(VaultError::Locked));
        assert_eq!(v.status().lock_after_ms, 0);
    }

    #[test]
    fn a_bad_field_is_refused_before_anything_is_signed() {
        let dir = tempfile::tempdir().unwrap();
        let v = KeyVault::open_with(&Paths::new(dir.path()), &cheap());
        v.create("correct horse battery").unwrap();
        let e = v.services_signer().sign_session("mgr\n1", "pc", 1, "nonce-0000000000000000").unwrap_err();
        assert_eq!(e.code(), "bad-message");
    }

    #[test]
    fn settings_read_from_os_json_services() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        std::fs::write(paths.os_json(), r#"{"services": {"lockAfterMs": 60000, "kdfIterations": 4}}"#).unwrap();
        let s = VaultSettings::load(&paths);
        assert_eq!(s.lock_after_ms, 60000);
        assert_eq!(s.kdf_iterations, 4);
        assert_eq!(s.kdf_memory_kib, VaultSettings::default().kdf_memory_kib);
    }
}
