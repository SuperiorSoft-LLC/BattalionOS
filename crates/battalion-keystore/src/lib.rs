// SPDX-License-Identifier: MPL-2.0
//! The BattalionOS keystore (CM-A6; generic since SVC-APP-2). A passphrase-sealed vault of named records in one folder.
//! Nothing goes to Windows Credential Manager, DPAPI, `~/.ssh` or an ssh-agent.
//!
//! ```text
//! <dir>/vault.json   KDF parameters, public keys, the VMK wrapped by the passphrase (and by a latch, later)
//! <dir>/vault.bin    the records, XChaCha20-Poly1305 under the vault master key (VMK)
//! ```
//!
//! It knows no app and no protocol of an app: a caller names its records (`app/<id>/device`; [`valid_name`]) and the OS
//! host decides who may reach which names (the `keystore` capability namespaces each app).
//!
//! - **Unlock** with the passphrase (Argon2id). The records and the VMK are in memory only while unlocked (the VMK so a
//!   new record can be sealed without asking for the passphrase again).
//! - **Auto-lock** after [`Options::lock_after`] of no use, and on [`Keystore::lock`] (the host calls it when the OS
//!   session locks and on "Lock now").
//! - **Keys: operations only.** [`Keystore::ensure_key`] makes an ed25519 key with ONE use ([`KeyUse`]): minisign
//!   signatures ([`Keystore::sign`]) or SSH ([`Keystore::ssh_sign`]); a key never signs for the other use. [`Keystore::public`]
//!   reads its public half (also while locked). No function, result, error or `Debug` output hands out key bytes.
//! - **Values:** [`Keystore::value_put`] / [`Keystore::value_get`] keep a caller's own small secret (a token, a password)
//!   sealed in the vault; the caller gets back exactly what it put.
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
use vault::{Item, KeyEntry, VaultJson, B64};
use zeroize::Zeroizing;

use base64::Engine;

/// What a key does. A key has one use, so a signature made for one protocol is never valid in the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyUse {
    /// Minisign signatures (prehashed `ED`; the public half is a minisign public key line).
    Sign,
    /// SSH user authentication (the public half is an OpenSSH `ssh-ed25519 ...` line).
    Ssh,
}

impl KeyUse {
    pub fn name(self) -> &'static str {
        match self {
            KeyUse::Sign => "sign",
            KeyUse::Ssh => "ssh",
        }
    }
    pub fn from_name(n: &str) -> Option<KeyUse> {
        match n {
            "sign" => Some(KeyUse::Sign),
            "ssh" => Some(KeyUse::Ssh),
            _ => None,
        }
    }
}

/// What a record is (for [`Keystore::list`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordKind {
    Key(KeyUse),
    Value,
}

/// The longest record name (bytes).
pub const MAX_NAME_LEN: usize = 200;

/// A record name: 1 to [`MAX_NAME_LEN`] of `A-Z a-z 0-9 . _ - /`, segments split by `/`, none empty, `.` or `..`.
pub fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= MAX_NAME_LEN
        && n.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-' | b'/'))
        && n.split('/').all(|s| !s.is_empty() && s != "." && s != "..")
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
    /// Lock after this long with no use (the host's `keystore.lockAfterMs`).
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
    /// The largest value [`Keystore::value_put`] keeps (bytes).
    pub max_value_bytes: usize,
    /// The most records one vault holds.
    pub max_records: usize,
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
            max_value_bytes: 64 * 1024,
            max_records: 4096,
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
    /// There is no vault in the folder yet.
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
    /// That record is not a key of that use (or not a key at all).
    WrongKeyType,
    /// No record of that name.
    NotFound(String),
    /// Not a record name ([`valid_name`]).
    BadName,
    /// The value is larger than [`Options::max_value_bytes`], or the vault holds [`Options::max_records`] already.
    TooLarge,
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
            Error::NotFound(n) => write!(f, "nothing named '{n}' in the keystore"),
            Error::BadName => write!(f, "not a keystore name"),
            Error::TooLarge => write!(f, "too large for the keystore"),
            Error::Corrupt(m) => write!(f, "keystore damaged: {m}"),
            Error::Io(m) => write!(f, "keystore I/O: {m}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Held only while unlocked; wiped (zeroized) on lock.
struct Unlocked {
    vmk: Zeroizing<[u8; VMK_LEN]>,
    items: BTreeMap<String, Item>,
    last_used: Duration,
    /// KEEP-OPEN-1: the person ticked "stay open until I lock it or close" at this unlock: no idle lock for this session.
    stay_open: bool,
}

impl Unlocked {
    fn key(&self, name: &str, usage: KeyUse) -> Result<&KeyEntry> {
        match self.items.get(name) {
            Some(Item::Key { usage: u, entry }) if *u == usage => Ok(entry),
            Some(_) => Err(Error::WrongKeyType),
            None => Err(Error::NotFound(name.to_string())),
        }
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
    /// Drop the VMK and records if idle too long. Returns the guard for the caller to use.
    fn state_now(&self) -> MutexGuard<'_, Option<Unlocked>> {
        let lock_after = lock(&self.opts).lock_after;
        let now = self.clock.now();
        let mut s = lock(&self.state);
        if s.as_ref().is_some_and(|u| !u.stay_open && now.saturating_sub(u.last_used) >= lock_after) {
            *s = None;
        }
        s
    }
}

fn check_name(name: &str) -> Result<()> {
    if valid_name(name) {
        Ok(())
    } else {
        Err(Error::BadName)
    }
}

fn publics_of(items: &BTreeMap<String, Item>) -> BTreeMap<String, String> {
    items
        .iter()
        .filter_map(|(n, i)| match i {
            Item::Key { usage, entry } => Some((n.clone(), public_line(*usage, entry))),
            Item::Value(_) => None,
        })
        .collect()
}

impl Keystore {
    /// The keystore of the folder `home` at `<home>/keystore/` (the CM-A6 layout), locked, with no latch.
    pub fn open(home: impl AsRef<Path>, opts: Options) -> Keystore {
        Self::open_dir(home.as_ref().join("keystore"), opts)
    }

    /// The keystore whose files are directly in `dir`, locked, with no latch.
    pub fn open_dir(dir: impl Into<PathBuf>, opts: Options) -> Keystore {
        Self::open_dir_with(dir, opts, Box::new(NoLatch), Arc::new(SystemClock::default()))
    }

    /// [`Self::open`] with a latch and a clock.
    pub fn open_with(home: impl AsRef<Path>, opts: Options, latch: Box<dyn Latch>, clock: Arc<dyn Clock>) -> Keystore {
        Self::open_dir_with(home.as_ref().join("keystore"), opts, latch, clock)
    }

    /// [`Self::open_dir`] with a latch and a clock.
    pub fn open_dir_with(dir: impl Into<PathBuf>, opts: Options, latch: Box<dyn Latch>, clock: Arc<dyn Clock>) -> Keystore {
        let reap = opts.reap_every;
        let inner = Arc::new(Inner { dir: dir.into(), opts: Mutex::new(opts), latch, clock, state: Mutex::new(None) });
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

    /// The vault's folder.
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

    /// Change the idle lock.
    pub fn set_lock_after(&self, d: Duration) {
        lock(&self.inner.opts).lock_after = d;
    }

    /// Lock now: the VMK and the records are wiped from memory.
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

    fn json_bytes(&self, json: &VaultJson) -> Result<Vec<u8>> {
        serde_json::to_vec_pretty(json).map_err(|e| Error::Io(format!("vault.json: {e}")))
    }

    /// Make a new, empty vault sealed by `passphrase` and leave it unlocked. Refused if one exists.
    pub fn create(&self, passphrase: &str) -> Result<()> {
        self.check_new_passphrase(passphrase)?;
        if self.exists() || self.inner.bin_path().exists() {
            return Err(Error::AlreadyExists);
        }
        std::fs::create_dir_all(&self.inner.dir).map_err(|e| Error::Io(format!("{}: {e}", self.inner.dir.display())))?;
        let vmk = Zeroizing::new(vault::random::<VMK_LEN>()?);
        let created = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let kdf = vault::KdfJson::new(&lock(&self.inner.opts).kdf)?;
        let empty = vault::Sealed { alg: None, nonce: String::new(), ct: String::new() };
        let mut json = VaultJson { schema: vault::SCHEMA, kdf, created, id: vault::new_id()?, publics: BTreeMap::new(), wraps: vault::Wraps { passphrase: empty, latch: None } };
        json.wrap_passphrase(passphrase, &vmk, self.kdf_bounds())?;
        let items = BTreeMap::new();
        let bin = vault::seal_items(&vmk, &json.bin_aad(), &items)?;
        // vault.bin first: a crash before vault.json leaves no vault (create refuses the stray bin; delete it by hand).
        vault::write_atomic(&self.inner.bin_path(), &bin)?;
        vault::write_atomic(&self.inner.json_path(), &self.json_bytes(&json)?)?;
        *lock(&self.inner.state) = Some(Unlocked { vmk, items, last_used: self.inner.clock.now(), stay_open: false });
        Ok(())
    }

    /// Open `vault.bin` for `json` with `vmk`, checking the public copies. Also opens a schema 2 bin under a schema 1 json
    /// (an upgrade that stopped between its two writes). Returns the records and whether `vault.json` needs rewriting.
    fn open_items(&self, json: &VaultJson, vmk: &[u8; VMK_LEN]) -> Result<(BTreeMap<String, Item>, bool)> {
        let bin = std::fs::read(self.inner.bin_path()).map_err(|e| Error::Io(format!("vault.bin: {e}")))?;
        let mut stale = json.schema != vault::SCHEMA;
        let items = match vault::open_items(vmk, &json.bin_aad(), &bin)? {
            Some(i) => i,
            None if json.schema == vault::SCHEMA_V1 => {
                let mut resumed = json.clone();
                resumed.schema = vault::SCHEMA;
                resumed.id.clear();
                vault::open_items(vmk, &resumed.bin_aad(), &bin)?.ok_or_else(|| Error::Corrupt("vault.bin does not belong to vault.json".into()))?
            }
            None => return Err(Error::Corrupt("vault.bin does not belong to vault.json".into())),
        };
        let publics = publics_of(&items);
        for (name, line) in &json.publics {
            match publics.get(name) {
                Some(real) if real != line => return Err(Error::Corrupt(format!("the public {name} does not match its key"))),
                Some(_) => {}
                None => stale = true, // a record removed after the copy was written
            }
        }
        if publics.keys().any(|n| !json.publics.contains_key(n)) {
            stale = true; // a record added; the copy was not written yet
        }
        Ok((items, stale))
    }

    /// Unwrap with the passphrase and open the records. A schema 1 vault, or a stale public copy, is rewritten here.
    fn load(&self, passphrase: &str) -> Result<(VaultJson, Zeroizing<[u8; VMK_LEN]>, BTreeMap<String, Item>)> {
        let mut json = self.read_json()?;
        let vmk = json.unwrap_passphrase(passphrase, self.kdf_bounds())?;
        let (items, stale) = self.open_items(&json, &vmk)?;
        if json.schema == vault::SCHEMA_V1 {
            // The upgrade: bin first (bound to the schema 2 binding with no id), then the json with a schema 2 wrap.
            json.schema = vault::SCHEMA;
            json.id.clear();
            json.wraps.latch = None;
            json.publics = publics_of(&items);
            vault::write_atomic(&self.inner.bin_path(), &vault::seal_items(&vmk, &json.bin_aad(), &items)?)?;
            json.wrap_passphrase(passphrase, &vmk, self.kdf_bounds())?;
            vault::write_atomic(&self.inner.json_path(), &self.json_bytes(&json)?)?;
        } else if stale {
            json.publics = publics_of(&items);
            vault::write_atomic(&self.inner.json_path(), &self.json_bytes(&json)?)?;
        }
        Ok((json, vmk, items))
    }

    /// Unlock with the passphrase.
    pub fn unlock(&self, passphrase: &str) -> Result<()> {
        self.unlock_stay(passphrase, false)
    }

    /// KEEP-OPEN-1: [`Self::unlock`], and with `stay_open` the idle lock does not apply to this unlocked session: it ends on
    /// [`Self::lock`] or when the process ends. The next unlock starts from its own choice.
    pub fn unlock_stay(&self, passphrase: &str, stay_open: bool) -> Result<()> {
        let (_, vmk, items) = self.load(passphrase)?;
        *lock(&self.inner.state) = Some(Unlocked { vmk, items, last_used: self.inner.clock.now(), stay_open });
        Ok(())
    }

    /// Whether the vault is unlocked and was opened to stay open (no idle lock).
    pub fn is_stay_open(&self) -> bool {
        self.inner.state_now().as_ref().is_some_and(|u| u.stay_open)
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
        let (items, _) = self.open_items(&json, &vmk)?;
        *lock(&self.inner.state) = Some(Unlocked { vmk, items, last_used: self.inner.clock.now(), stay_open: false });
        Ok(())
    }

    /// Check the passphrase without changing the lock state (for actions that always ask for it).
    pub fn verify_passphrase(&self, passphrase: &str) -> Result<()> {
        self.read_json()?.unwrap_passphrase(passphrase, self.kdf_bounds()).map(drop)
    }

    /// Set a new passphrase (new salt, current KDF cost). The records do not change.
    pub fn change_passphrase(&self, old: &str, new: &str) -> Result<()> {
        self.check_new_passphrase(new)?;
        let (mut json, vmk, _) = self.load(old)?;
        json.kdf = vault::KdfJson::new(&lock(&self.inner.opts).kdf)?;
        json.wrap_passphrase(new, &vmk, self.kdf_bounds())?;
        vault::write_atomic(&self.inner.json_path(), &self.json_bytes(&json)?)
    }

    /// "Remember on this device": the latch wraps a copy of the VMK. Asks for the passphrase.
    pub fn remember_on_device(&self, passphrase: &str) -> Result<()> {
        let (mut json, vmk, _) = self.load(passphrase)?;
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

    /// Run `f` on the unlocked records (touching the idle timer); `Locked` while locked.
    fn with_unlocked<T>(&self, f: impl FnOnce(&mut Unlocked) -> Result<T>) -> Result<T> {
        let now = self.inner.clock.now();
        let mut s = self.inner.state_now();
        let u = s.as_mut().ok_or(Error::Locked)?;
        u.last_used = now;
        f(u)
    }

    /// Write the records (`vault.bin`, the truth) and then the public copy (`vault.json`).
    fn persist(&self, u: &Unlocked) -> Result<()> {
        let mut json = self.read_json()?;
        if json.schema != vault::SCHEMA {
            return Err(Error::Corrupt("unlock with the passphrase once to upgrade this vault".into()));
        }
        vault::write_atomic(&self.inner.bin_path(), &vault::seal_items(&u.vmk, &json.bin_aad(), &u.items)?)?;
        json.publics = publics_of(&u.items);
        vault::write_atomic(&self.inner.json_path(), &self.json_bytes(&json)?)
    }

    /// The key `name` for `usage`, made now if there is none: its public half. A key that exists already answers while
    /// locked; making one needs the vault unlocked. A record of that name with another use is [`Error::WrongKeyType`].
    pub fn ensure_key(&self, name: &str, usage: KeyUse) -> Result<String> {
        check_name(name)?;
        if let Some(u) = self.inner.state_now().as_ref() {
            if let Some(item) = u.items.get(name) {
                return match item {
                    Item::Key { usage: have, entry } if *have == usage => Ok(public_line(usage, entry)),
                    _ => Err(Error::WrongKeyType),
                };
            }
        } else if let Some(line) = self.read_json()?.publics.get(name) {
            return if line_usage(line) == usage { Ok(line.clone()) } else { Err(Error::WrongKeyType) };
        }
        let max = lock(&self.inner.opts).max_records;
        self.with_unlocked(|u| {
            if let Some(Item::Key { usage: have, entry }) = u.items.get(name) {
                return if *have == usage { Ok(public_line(usage, entry)) } else { Err(Error::WrongKeyType) };
            }
            if u.items.contains_key(name) {
                return Err(Error::WrongKeyType);
            }
            if u.items.len() >= max {
                return Err(Error::TooLarge);
            }
            let entry = vault::new_key()?;
            let line = public_line(usage, &entry);
            u.items.insert(name.to_string(), Item::Key { usage, entry });
            if let Err(e) = self.persist(u) {
                u.items.remove(name);
                return Err(e);
            }
            Ok(line)
        })
    }

    /// Sign `bytes` with the `sign` key `name`: the text of a `.minisig` (prehashed `ED`) with `trusted_comment`.
    /// `Locked` while locked.
    pub fn sign(&self, name: &str, bytes: &[u8], trusted_comment: &str) -> Result<String> {
        check_name(name)?;
        self.with_unlocked(|u| Ok(minisign(u.key(name, KeyUse::Sign)?, bytes, trusted_comment)))
    }

    /// Sign SSH data (the user-auth session data) with the `ssh` key `name`: the SSH signature blob
    /// (`string "ssh-ed25519" || string sig`). `Locked` while locked.
    pub fn ssh_sign(&self, name: &str, data: &[u8]) -> Result<Vec<u8>> {
        check_name(name)?;
        self.with_unlocked(|u| {
            let e = u.key(name, KeyUse::Ssh)?;
            let mut b = Vec::with_capacity(4 + 11 + 4 + 64);
            ssh_string(&mut b, b"ssh-ed25519");
            ssh_string(&mut b, &e.sk.sign(data).to_bytes());
            Ok(b)
        })
    }

    /// A key's public half: a minisign public key line (`sign`) or an OpenSSH `ssh-ed25519 ...` line (`ssh`). Works while
    /// locked (public keys are not secret; unlock checks them against the keys).
    pub fn public(&self, name: &str) -> Result<String> {
        check_name(name)?;
        if let Some(u) = self.inner.state_now().as_ref() {
            return match u.items.get(name) {
                Some(Item::Key { usage, entry }) => Ok(public_line(*usage, entry)),
                Some(Item::Value(_)) => Err(Error::WrongKeyType),
                None => Err(Error::NotFound(name.to_string())),
            };
        }
        self.read_json()?.publics.get(name).cloned().ok_or_else(|| Error::NotFound(name.to_string()))
    }

    /// Keep `value` under `name` (replacing what was there). Needs the vault unlocked.
    pub fn value_put(&self, name: &str, value: &[u8]) -> Result<()> {
        check_name(name)?;
        let (max_bytes, max) = {
            let o = lock(&self.inner.opts);
            (o.max_value_bytes, o.max_records)
        };
        if value.len() > max_bytes {
            return Err(Error::TooLarge);
        }
        self.with_unlocked(|u| {
            match u.items.get(name) {
                Some(Item::Key { .. }) => return Err(Error::WrongKeyType),
                None if u.items.len() >= max => return Err(Error::TooLarge),
                _ => {}
            }
            let old = u.items.insert(name.to_string(), Item::Value(Zeroizing::new(value.to_vec())));
            if let Err(e) = self.persist(u) {
                match old {
                    Some(o) => u.items.insert(name.to_string(), o),
                    None => u.items.remove(name),
                };
                return Err(e);
            }
            Ok(())
        })
    }

    /// The value kept under `name`. Needs the vault unlocked.
    pub fn value_get(&self, name: &str) -> Result<Zeroizing<Vec<u8>>> {
        check_name(name)?;
        self.with_unlocked(|u| match u.items.get(name) {
            Some(Item::Value(v)) => Ok(Zeroizing::new(v.to_vec())),
            Some(Item::Key { .. }) => Err(Error::WrongKeyType),
            None => Err(Error::NotFound(name.to_string())),
        })
    }

    /// Remove the record `name` (a key or a value). `false` when there was none. Needs the vault unlocked.
    pub fn remove(&self, name: &str) -> Result<bool> {
        check_name(name)?;
        self.with_unlocked(|u| {
            let Some(old) = u.items.remove(name) else { return Ok(false) };
            if let Err(e) = self.persist(u) {
                u.items.insert(name.to_string(), old);
                return Err(e);
            }
            Ok(true)
        })
    }

    /// Remove every record whose name starts with `prefix` (`app/<id>/`, when an app is removed). Needs the vault unlocked.
    pub fn remove_prefix(&self, prefix: &str) -> Result<usize> {
        if prefix.is_empty() {
            return Err(Error::BadName);
        }
        self.with_unlocked(|u| {
            let names: Vec<String> = u.items.keys().filter(|n| n.starts_with(prefix)).cloned().collect();
            if names.is_empty() {
                return Ok(0);
            }
            let removed: Vec<(String, Item)> = names.iter().filter_map(|n| u.items.remove(n).map(|i| (n.clone(), i))).collect();
            if let Err(e) = self.persist(u) {
                u.items.extend(removed);
                return Err(e);
            }
            Ok(names.len())
        })
    }

    /// The records whose name starts with `prefix`, with their kind. Needs the vault unlocked (value names are sealed).
    pub fn list(&self, prefix: &str) -> Result<Vec<(String, RecordKind)>> {
        self.with_unlocked(|u| {
            Ok(u.items
                .iter()
                .filter(|(n, _)| n.starts_with(prefix))
                .map(|(n, i)| {
                    (n.clone(), match i {
                        Item::Key { usage, .. } => RecordKind::Key(*usage),
                        Item::Value(_) => RecordKind::Value,
                    })
                })
                .collect())
        })
    }

    #[cfg(test)]
    fn secret_seeds(&self) -> Vec<[u8; 32]> {
        lock(&self.inner.state)
            .as_ref()
            .map(|u| u.items.values().filter_map(|i| if let Item::Key { entry, .. } = i { Some(entry.sk.to_bytes()) } else { None }).collect())
            .unwrap_or_default()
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

/// The use a public line was written for.
fn line_usage(line: &str) -> KeyUse {
    if line.starts_with("ssh-ed25519 ") {
        KeyUse::Ssh
    } else {
        KeyUse::Sign
    }
}

fn public_line(usage: KeyUse, e: &KeyEntry) -> String {
    let pk = e.sk.verifying_key();
    if usage == KeyUse::Ssh {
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
        "untrusted comment: signature from a BattalionOS keystore key\n{}\ntrusted comment: {tc}\n{}\n",
        B64.encode(bin),
        B64.encode(e.sk.sign(&g).to_bytes())
    )
}

#[cfg(test)]
mod tests;
