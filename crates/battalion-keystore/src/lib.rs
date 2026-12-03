// SPDX-License-Identifier: MPL-2.0
//! CM-A6: the BattalionOS keystore. The OS owns its keys; they live only under `<home>/keystore/` (CLOUD-MANAGER 4.1, 4.6).
//! Nothing goes to Windows Credential Manager, DPAPI, `~/.ssh` or an ssh-agent.
//!
//! ```text
//! <home>/keystore/vault.json   KDF parameters, public keys, the VMK wrapped by the passphrase (and by a latch, later)
//! <home>/keystore/vault.bin    the private keys, XChaCha20-Poly1305 under the vault master key (VMK)
//! ```
//!
//! - **Unlock** with the passphrase (Argon2id). The keys exist in memory only while unlocked; the VMK only during unlock.
//! - **Auto-lock** after [`Options::lock_after`] of no use (the `services.lockAfterMs` setting, default 30 minutes),
//!   and on [`Keystore::lock`] (the host calls it when the OS locks and on "Lock now").
//! - **Operations only:** [`Keystore::sign`] (minisign), [`Keystore::ssh_sign`] (SSH) and [`Keystore::public`].
//!   No function, result, error or `Debug` output hands out key bytes (the `devicekey.rs` rule).
//! - **The latch** ("remember on this device") is the [`Latch`] trait; the only implementation is [`NoLatch`] until the
//!   owner picks one (Q1).

mod latch;
mod vault;

pub use latch::{Latch, LatchBlob, NoLatch, VMK_LEN};

use blake2::{Blake2b512, Digest as _};
use ed25519_dalek::Signer;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};
use vault::{KeyEntry, VaultJson, B64};
use zeroize::Zeroizing;

use base64::Engine;

/// The keys in the vault. All are ed25519.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum KeyRef {
    /// The services device key: signs commands (minisign format, as `devicekey.rs`).
    ServicesDevice,
    /// The device's SSH identity: opens SSH tunnels.
    SshDevice,
}

impl KeyRef {
    pub const ALL: [KeyRef; 2] = [KeyRef::ServicesDevice, KeyRef::SshDevice];

    /// The name used in `vault.json` and by callers (`services-device`, `ssh-device`).
    pub fn name(self) -> &'static str {
        match self {
            KeyRef::ServicesDevice => "services-device",
            KeyRef::SshDevice => "ssh-device",
        }
    }

    pub fn from_name(name: &str) -> Option<KeyRef> {
        KeyRef::ALL.into_iter().find(|k| k.name() == name)
    }

    fn is_ssh(self) -> bool {
        matches!(self, KeyRef::SshDevice)
    }
}

/// Argon2id cost. The design tunes it to about 0.5 s on the device; the values used are stored in `vault.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KdfParams {
    pub memory_kib: u32,
    pub iterations: u32,
    pub parallelism: u32,
}

impl Default for KdfParams {
    fn default() -> Self {
        KdfParams { memory_kib: 64 * 1024, iterations: 3, parallelism: 1 }
    }
}

/// How the keystore behaves. Every number is a setting the host passes in.
#[derive(Clone, Debug)]
pub struct Options {
    /// Lock after this long with no use (`services.lockAfterMs`).
    pub lock_after: Duration,
    /// The KDF cost for a new vault or a new passphrase.
    pub kdf: KdfParams,
    /// The most KDF memory an existing `vault.json` may ask for (a planted file cannot exhaust memory).
    pub max_kdf_memory_kib: u32,
    /// The most KDF passes (`t`) an existing `vault.json` may ask for (a planted file cannot make unlock spin for days).
    pub max_kdf_iterations: u32,
    /// The most KDF lanes (`p`) an existing `vault.json` may ask for.
    pub max_kdf_parallelism: u32,
    /// The shortest passphrase accepted (in characters).
    pub min_passphrase_chars: usize,
    /// How often a background thread checks for the idle lock. `None`: only on use and on [`Keystore::tick`].
    pub reap_every: Option<Duration>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            lock_after: Duration::from_millis(30 * 60 * 1000),
            kdf: KdfParams::default(),
            max_kdf_memory_kib: 1024 * 1024,
            max_kdf_iterations: 64,
            max_kdf_parallelism: 16,
            min_passphrase_chars: 8,
            reap_every: Some(Duration::from_secs(1)),
        }
    }
}

/// The time source for the idle lock (a fake one in tests). Monotonic.
pub trait Clock: Send + Sync {
    fn now(&self) -> Duration;
}

/// The real monotonic clock.
pub struct SystemClock(Instant);

impl Default for SystemClock {
    fn default() -> Self {
        SystemClock(Instant::now())
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// There is no vault in `<home>/keystore/` yet.
    NoVault,
    /// A vault exists already; it is never overwritten.
    AlreadyExists,
    /// The passphrase does not open the vault.
    WrongPassphrase,
    /// The passphrase is shorter than [`Options::min_passphrase_chars`].
    WeakPassphrase,
    /// The vault is locked: unlock first.
    Locked,
    /// This device has no latch, or the latch cannot open this vault.
    LatchUnavailable,
    /// "Remember on this device" is not set for this vault.
    LatchNotSet,
    /// That operation does not use that key (commands use `services-device`, SSH uses `ssh-device`).
    WrongKeyType,
    /// The vault files are damaged or do not belong together.
    Corrupt(String),
    Io(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NoVault => write!(f, "no keystore vault yet"),
            Error::AlreadyExists => write!(f, "a keystore vault exists already"),
            Error::WrongPassphrase => write!(f, "wrong passphrase"),
            Error::WeakPassphrase => write!(f, "the passphrase is too short"),
            Error::Locked => write!(f, "locked"),
            Error::LatchUnavailable => write!(f, "no device latch is available"),
            Error::LatchNotSet => write!(f, "this vault is not remembered on this device"),
            Error::WrongKeyType => write!(f, "that key is not used for that operation"),
            Error::Corrupt(m) => write!(f, "keystore damaged: {m}"),
            Error::Io(m) => write!(f, "keystore I/O: {m}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Only the keys are held while unlocked; the VMK is wiped as soon as vault.bin is open.
struct Unlocked {
    keys: Vec<(KeyRef, KeyEntry)>,
    last_used: Duration,
}

impl Unlocked {
    fn key(&self, r: KeyRef) -> Result<&KeyEntry> {
        self.keys.iter().find(|(k, _)| *k == r).map(|(_, e)| e).ok_or_else(|| Error::Corrupt(format!("{} is missing", r.name())))
    }
}

struct Inner {
    dir: PathBuf,
    opts: Mutex<Options>,
    latch: Box<dyn Latch>,
    clock: Arc<dyn Clock>,
    state: Mutex<Option<Unlocked>>,
}

/// The vault. Cheap to share by reference; all methods take `&self`.
pub struct Keystore {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Keystore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Keystore").field("dir", &self.inner.dir).field("unlocked", &self.inner.holds_secrets()).finish()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Inner {
    fn json_path(&self) -> PathBuf {
        self.dir.join("vault.json")
    }
    fn bin_path(&self) -> PathBuf {
        self.dir.join("vault.bin")
    }
    fn holds_secrets(&self) -> bool {
        lock(&self.state).is_some()
    }
    /// Drop the VMK and keys if idle too long. Returns the guard for the caller to use.
    fn state_now(&self) -> MutexGuard<'_, Option<Unlocked>> {
        let lock_after = lock(&self.opts).lock_after;
        let now = self.clock.now();
        let mut s = lock(&self.state);
        if s.as_ref().is_some_and(|u| now.saturating_sub(u.last_used) >= lock_after) {
            *s = None;
        }
        s
    }
}

impl Keystore {
    /// The keystore of the BattalionOS folder `home` (`<home>/keystore/`), locked, with no latch.
    pub fn open(home: impl AsRef<Path>, opts: Options) -> Keystore {
        Self::open_with(home, opts, Box::new(NoLatch), Arc::new(SystemClock::default()))
    }

    /// [`Self::open`] with a latch and a clock.
    pub fn open_with(home: impl AsRef<Path>, opts: Options, latch: Box<dyn Latch>, clock: Arc<dyn Clock>) -> Keystore {
        let reap = opts.reap_every;
        let inner = Arc::new(Inner { dir: home.as_ref().join("keystore"), opts: Mutex::new(opts), latch, clock, state: Mutex::new(None) });
        if let Some(every) = reap {
            let weak: Weak<Inner> = Arc::downgrade(&inner);
            let _ = std::thread::Builder::new().name("keystore-autolock".into()).spawn(move || loop {
                std::thread::sleep(every);
                match weak.upgrade() {
                    Some(i) => drop(i.state_now()),
                    None => break,
                }
            });
        }
        Keystore { inner }
    }

    /// The `<home>/keystore/` folder.
    pub fn dir(&self) -> &Path {
        &self.inner.dir
    }

    /// Whether a vault has been created.
    pub fn exists(&self) -> bool {
        self.inner.json_path().is_file()
    }

    /// Whether the vault is unlocked now (an idle vault locks here).
    pub fn is_unlocked(&self) -> bool {
        self.inner.state_now().is_some()
    }

    /// Apply the idle lock now.
    pub fn tick(&self) {
        drop(self.inner.state_now());
    }

    /// Change the idle lock (`services.lockAfterMs`).
    pub fn set_lock_after(&self, d: Duration) {
        lock(&self.inner.opts).lock_after = d;
    }

    /// Lock now: the VMK and the keys are wiped from memory.
    pub fn lock(&self) {
        *lock(&self.inner.state) = None;
    }

    fn check_new_passphrase(&self, pass: &str) -> Result<()> {
        if pass.chars().count() < lock(&self.inner.opts).min_passphrase_chars {
            return Err(Error::WeakPassphrase);
        }
        Ok(())
    }

    fn kdf_bounds(&self) -> vault::KdfBounds {
        let o = lock(&self.inner.opts);
        vault::KdfBounds { memory_kib: o.max_kdf_memory_kib, iterations: o.max_kdf_iterations, parallelism: o.max_kdf_parallelism }
    }

    fn read_json(&self) -> Result<VaultJson> {
        if !self.exists() {
            return Err(Error::NoVault);
        }
        VaultJson::read(&self.inner.json_path())
    }

    /// Make a new vault with fresh keys, sealed by `passphrase`, and leave it unlocked. Refused if one exists.
    pub fn create(&self, passphrase: &str) -> Result<()> {
        self.check_new_passphrase(passphrase)?;
        if self.exists() || self.inner.bin_path().exists() {
            return Err(Error::AlreadyExists);
        }
        std::fs::create_dir_all(&self.inner.dir).map_err(|e| Error::Io(format!("{}: {e}", self.inner.dir.display())))?;
        let vmk = Zeroizing::new(vault::random::<VMK_LEN>()?);
        let mut keys = Vec::new();
        for r in KeyRef::ALL {
            keys.push((r, vault::new_key()?));
        }
        let publics: BTreeMap<String, String> = keys.iter().map(|(r, e)| (r.name().to_string(), public_line(*r, e))).collect();
        let created = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let kdf = vault::KdfJson::new(&lock(&self.inner.opts).kdf)?;
        let empty = vault::Sealed { nonce: String::new(), ct: String::new() };
        let mut json = VaultJson { schema: vault::SCHEMA, kdf, created, publics, wraps: vault::Wraps { passphrase: empty, latch: None } };
        json.wrap_passphrase(passphrase, &vmk, self.kdf_bounds())?;
        let bin = vault::seal_keys(&vmk, &json.header_hash(), &keys)?;
        // vault.bin first: a crash before vault.json leaves no vault (create refuses the stray bin; delete it by hand).
        vault::write_atomic(&self.inner.bin_path(), &bin)?;
        vault::write_atomic(&self.inner.json_path(), &self.json_bytes(&json)?)?;
        drop(vmk);
        *lock(&self.inner.state) = Some(Unlocked { keys, last_used: self.inner.clock.now() });
        Ok(())
    }

    fn json_bytes(&self, json: &VaultJson) -> Result<Vec<u8>> {
        serde_json::to_vec_pretty(json).map_err(|e| Error::Io(format!("vault.json: {e}")))
    }

    fn open_vault(&self, json: &VaultJson, vmk: Zeroizing<[u8; VMK_LEN]>) -> Result<()> {
        let bin = std::fs::read(self.inner.bin_path()).map_err(|e| Error::Io(format!("vault.bin: {e}")))?;
        let keys = vault::open_keys(&vmk, &json.header_hash(), &bin)?.ok_or_else(|| Error::Corrupt("vault.bin does not belong to vault.json".into()))?;
        for r in KeyRef::ALL {
            let (_, e) = keys.iter().find(|(k, _)| *k == r).ok_or_else(|| Error::Corrupt(format!("{} is missing", r.name())))?;
            if json.publics.get(r.name()) != Some(&public_line(r, e)) {
                return Err(Error::Corrupt(format!("the public {} does not match its key", r.name())));
            }
        }
        drop(vmk);
        *lock(&self.inner.state) = Some(Unlocked { keys, last_used: self.inner.clock.now() });
        Ok(())
    }

    /// Unlock with the passphrase.
    pub fn unlock(&self, passphrase: &str) -> Result<()> {
        let json = self.read_json()?;
        let vmk = json.unwrap_passphrase(passphrase, self.kdf_bounds())?;
        self.open_vault(&json, vmk)
    }

    /// Unlock with this device's latch ("remember on this device").
    pub fn unlock_with_latch(&self) -> Result<()> {
        let json = self.read_json()?;
        if !self.inner.latch.available() {
            return Err(Error::LatchUnavailable);
        }
        let blob = json.wraps.latch.as_ref().ok_or(Error::LatchNotSet)?;
        if blob.kind != self.inner.latch.kind() {
            return Err(Error::LatchUnavailable);
        }
        let vmk = self.inner.latch.unwrap(blob, &json.latch_aad())?;
        self.open_vault(&json, vmk)
    }

    /// Check the passphrase without changing the lock state (for actions that always ask for it, such as `devices.*`).
    pub fn verify_passphrase(&self, passphrase: &str) -> Result<()> {
        self.read_json()?.unwrap_passphrase(passphrase, self.kdf_bounds()).map(drop)
    }

    /// Set a new passphrase (new salt, current KDF cost). The keys do not change.
    pub fn change_passphrase(&self, old: &str, new: &str) -> Result<()> {
        self.check_new_passphrase(new)?;
        let mut json = self.read_json()?;
        let vmk = json.unwrap_passphrase(old, self.kdf_bounds())?;
        json.kdf = vault::KdfJson::new(&lock(&self.inner.opts).kdf)?;
        json.wrap_passphrase(new, &vmk, self.kdf_bounds())?;
        vault::write_atomic(&self.inner.json_path(), &self.json_bytes(&json)?)
    }

    /// "Remember on this device": the latch wraps a copy of the VMK. Asks for the passphrase.
    pub fn remember_on_device(&self, passphrase: &str) -> Result<()> {
        let mut json = self.read_json()?;
        let vmk = json.unwrap_passphrase(passphrase, self.kdf_bounds())?;
        if !self.inner.latch.available() {
            return Err(Error::LatchUnavailable);
        }
        json.wraps.latch = Some(self.inner.latch.wrap(&vmk, &json.latch_aad())?);
        vault::write_atomic(&self.inner.json_path(), &self.json_bytes(&json)?)
    }

    /// Forget the latch wrap; the passphrase is again the only way in.
    pub fn forget_on_device(&self) -> Result<()> {
        let mut json = self.read_json()?;
        if json.wraps.latch.take().is_some() {
            vault::write_atomic(&self.inner.json_path(), &self.json_bytes(&json)?)?;
        }
        Ok(())
    }

    /// Whether this vault carries a latch wrap.
    pub fn remembered_on_device(&self) -> Result<bool> {
        Ok(self.read_json()?.wraps.latch.is_some())
    }

    fn with_key<T>(&self, r: KeyRef, f: impl FnOnce(&KeyEntry) -> T) -> Result<T> {
        let now = self.inner.clock.now();
        let mut s = self.inner.state_now();
        let u = s.as_mut().ok_or(Error::Locked)?;
        u.last_used = now;
        Ok(f(u.key(r)?))
    }

    /// Sign `bytes` with a command key: the text of a `.minisig` (prehashed `ED`, the `devicekey.rs` format) with
    /// `trusted_comment`. `Locked` while locked.
    pub fn sign(&self, key: KeyRef, bytes: &[u8], trusted_comment: &str) -> Result<String> {
        if key.is_ssh() {
            return Err(Error::WrongKeyType);
        }
        self.with_key(key, |e| minisign(e, bytes, trusted_comment))
    }

    /// Sign SSH data (the user-auth session data) with an SSH key: the SSH signature blob
    /// (`string "ssh-ed25519" || string sig`). `Locked` while locked.
    pub fn ssh_sign(&self, key: KeyRef, data: &[u8]) -> Result<Vec<u8>> {
        if !key.is_ssh() {
            return Err(Error::WrongKeyType);
        }
        self.with_key(key, |e| {
            let mut b = Vec::with_capacity(4 + 11 + 4 + 64);
            ssh_string(&mut b, b"ssh-ed25519");
            ssh_string(&mut b, &e.sk.sign(data).to_bytes());
            b
        })
    }

    /// A key's public half: a minisign public key line for `services-device`, an OpenSSH `ssh-ed25519 ...` line for
    /// `ssh-device`. Works while locked (public keys are not secret; unlock checks them against the keys).
    pub fn public(&self, key: KeyRef) -> Result<String> {
        if let Some(u) = self.inner.state_now().as_ref() {
            return Ok(public_line(key, u.key(key)?));
        }
        self.read_json()?.publics.get(key.name()).cloned().ok_or_else(|| Error::Corrupt(format!("no public {}", key.name())))
    }

    #[cfg(test)]
    fn secret_seeds(&self) -> Vec<[u8; 32]> {
        lock(&self.inner.state).as_ref().map(|u| u.keys.iter().map(|(_, e)| e.sk.to_bytes()).collect()).unwrap_or_default()
    }

    #[cfg(test)]
    fn unlock_vmk_for_test(&self, passphrase: &str) -> Zeroizing<[u8; VMK_LEN]> {
        self.read_json().unwrap().unwrap_passphrase(passphrase, self.kdf_bounds()).unwrap()
    }

    #[cfg(test)]
    fn holds_secrets(&self) -> bool {
        self.inner.holds_secrets()
    }
}

fn ssh_string(out: &mut Vec<u8>, s: &[u8]) {
    out.extend_from_slice(&(s.len() as u32).to_be_bytes());
    out.extend_from_slice(s);
}

fn public_line(r: KeyRef, e: &KeyEntry) -> String {
    let pk = e.sk.verifying_key();
    if r.is_ssh() {
        let mut b = Vec::new();
        ssh_string(&mut b, b"ssh-ed25519");
        ssh_string(&mut b, pk.as_bytes());
        format!("ssh-ed25519 {} battalionos-device", B64.encode(b))
    } else {
        let mut b = b"Ed".to_vec();
        b.extend_from_slice(&e.key_id);
        b.extend_from_slice(pk.as_bytes());
        B64.encode(b)
    }
}

fn minisign(e: &KeyEntry, data: &[u8], trusted_comment: &str) -> String {
    let sig = e.sk.sign(&Blake2b512::digest(data)).to_bytes();
    let mut bin = b"ED".to_vec();
    bin.extend_from_slice(&e.key_id);
    bin.extend_from_slice(&sig);
    let tc = trusted_comment.replace(['\r', '\n'], " ");
    let mut g = sig.to_vec();
    g.extend_from_slice(tc.as_bytes());
    format!(
        "untrusted comment: signature from this device's BattalionOS services key\n{}\ntrusted comment: {tc}\n{}\n",
        B64.encode(bin),
        B64.encode(e.sk.sign(&g).to_bytes())
    )
}

#[cfg(test)]
mod tests;
