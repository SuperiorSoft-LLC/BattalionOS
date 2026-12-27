// SPDX-License-Identifier: MPL-2.0
//! KEYS-UI-1: the person's signing keys (docs/signing-keys.md). Each key is ONE sealed record in their keystore, `os/signing/<id>`:
//! the key file as it was given, its password, and the facts the Settings page shows. No app can name that scope.
//!
//! - What leaves this module: facts ([`KeyView`]) and signatures. Never a key, never a password; errors carry neither.
//! - [`SigningKeys::backup`], [`SigningKeys::remove`] and [`SigningKeys::sign`] check the keystore passphrase on every call, also
//!   while the keystore is unlocked: a click alone (an agent's, a script's) is never enough.
//! - A backup is a second, small keystore sealed by a passphrase the person chose ([`KeyVault::seal_copy`]). It is opened again and
//!   compared before the page says there is one.
//! - Key files and signatures are the `minisign` crate's (the library of the Tauri signer). No cryptography of our own.
//!
//! Errors are `code: words` like the keystore's, so the page's "unlock, then go on" works for them too.

use crate::keyvault::{AppVault, KeyVault, VaultError, Zeroizing};
use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use zeroize::Zeroize;

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;
const SCOPE: &str = "signing";
/// The extension of a backup file.
pub const BACKUP_EXT: &str = "boskey";
/// The largest key file taken: its record (base64) must fit one keystore value.
pub const MAX_KEY_FILE_BYTES: u64 = 32 * 1024;
/// The largest backup file read.
const MAX_BACKUP_BYTES: u64 = 512 * 1024;
/// The longest name of a key.
pub const MAX_NAME_CHARS: usize = 60;

/// What a key is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Updates of BattalionOS itself.
    Os,
    /// Packages of apps.
    Apps,
    /// Android packages (a Java or PKCS12 key file; kept here, not used to sign here).
    Android,
    /// Updates of another program of the person, named by them.
    Program,
}

impl Kind {
    /// Whether keys of this kind are minisign keys: made here, checked here, and able to sign here.
    pub fn signs_here(self) -> bool {
        self != Kind::Android
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupNote {
    pub at: u64,
    pub path: String,
}

/// The sealed record. Only this module reads one; the secret parts are wiped when it is dropped.
#[derive(Serialize, Deserialize)]
struct Record {
    kind: Kind,
    name: String,
    /// When the key was made; unknown for a key added from a file (key files carry no date).
    made: Option<u64>,
    added: u64,
    last_used: Option<u64>,
    backup: Option<BackupNote>,
    public: Option<String>,
    /// The key file's bytes, base64.
    file: String,
    password: String,
}

impl Drop for Record {
    fn drop(&mut self) {
        self.file.zeroize();
        self.password.zeroize();
    }
}

/// What the page shows of one key. Facts only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyView {
    pub id: String,
    pub kind: Kind,
    pub name: String,
    pub made: Option<u64>,
    pub added: u64,
    pub last_used: Option<u64>,
    pub backup: Option<BackupNote>,
    /// Whether the backup file is where it was written (a stick that is not plugged in answers false).
    pub backup_there: bool,
    /// The public half (not secret): what an update is checked with.
    pub public: Option<String>,
    pub can_sign: bool,
}

/// A backup file: a small keystore ([`KeyVault::seal_copy`]) whose passphrase the person chose.
#[derive(Serialize, Deserialize)]
struct BackupFile {
    #[serde(rename = "battalionosKeyBackup")]
    version: u32,
    at: u64,
    sealed: String,
}

pub struct Signed {
    pub signature: String,
    pub public: String,
}

type R<T> = Result<T, String>;

/// The file is not the one the person was shown.
pub const CHANGED: &str = "changed: the file changed after it was shown, so it was not signed";
const NOT_A_KEY: &str = "not-a-key: that file is not a signing key of this kind";
const WRONG_PASSWORD: &str = "wrong-key-password: that password does not open this key file";
const DAMAGED: &str = "failed: that key's record is damaged";

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn said(e: VaultError) -> String {
    e.to_string()
}

fn clean_name(name: &str) -> R<String> {
    let n = name.trim();
    if n.is_empty() || n.chars().count() > MAX_NAME_CHARS || n.chars().any(char::is_control) {
        return Err(format!("bad-name: give the key a name of 1 to {MAX_NAME_CHARS} characters"));
    }
    Ok(n.to_string())
}

/// The minisign secret key of a key file: the minisign text, or that text in base64 (the Tauri signer's form).
fn secret_key(file: &[u8], password: &str) -> R<minisign::SecretKey> {
    let text = std::str::from_utf8(file).map_err(|_| NOT_A_KEY.to_string())?.trim();
    let text = if text.starts_with("untrusted comment") {
        Zeroizing::new(text.to_string())
    } else {
        let raw = Zeroizing::new(B64.decode(text).map_err(|_| NOT_A_KEY.to_string())?);
        Zeroizing::new(std::str::from_utf8(&raw).map_err(|_| NOT_A_KEY.to_string())?.to_string())
    };
    let key_box = || minisign::SecretKeyBox::from_string(&text).map_err(|_| NOT_A_KEY.to_string());
    if let Ok(k) = key_box()?.into_unencrypted_secret_key() {
        return Ok(k);
    }
    key_box()?.into_secret_key(Some(password.to_string())).map_err(|e| match e.kind() {
        minisign::ErrorKind::Verify => WRONG_PASSWORD.to_string(),
        _ => NOT_A_KEY.to_string(),
    })
}

fn public_of(k: &minisign::SecretKey) -> R<String> {
    minisign::PublicKey::from_secret_key(k).map(|p| p.to_base64()).map_err(|_| NOT_A_KEY.to_string())
}

/// A Java key store (JKS, JCEKS) or a PKCS12 file, by its first bytes. Its password cannot be checked here.
fn looks_like_android(file: &[u8]) -> bool {
    file.starts_with(&[0xFE, 0xED, 0xFE, 0xED]) || file.starts_with(&[0xCE, 0xCE, 0xCE, 0xCE]) || file.starts_with(&[0x30, 0x82])
}

fn read_capped(path: &Path, max: u64) -> R<Zeroizing<Vec<u8>>> {
    let f = std::fs::File::open(path).map_err(|e| format!("cannot-read: that file cannot be read ({e})"))?;
    let mut b = Zeroizing::new(Vec::new());
    f.take(max + 1).read_to_end(&mut b).map_err(|e| format!("cannot-read: that file cannot be read ({e})"))?;
    if b.len() as u64 > max {
        return Err(NOT_A_KEY.into());
    }
    Ok(b)
}

/// Reads for the signer and hashes the very same bytes for the checksum the person saw.
struct Hashing<T> {
    from: T,
    sha: sha2::Sha256,
}

impl<T: Read> Hashing<T> {
    fn new(from: T) -> Self {
        Hashing { from, sha: sha2::Sha256::new() }
    }
    fn hex(self) -> String {
        self.sha.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }
}

impl<T: Read> Read for Hashing<T> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.from.read(buf)?;
        self.sha.update(&buf[..n]);
        Ok(n)
    }
}

/// The SHA-256 and size of a file, read in pieces.
pub fn checksum(path: &Path) -> std::io::Result<(String, u64)> {
    let mut h = Hashing::new(std::fs::File::open(path)?);
    let size = std::io::copy(&mut h, &mut std::io::sink())?;
    Ok((h.hex(), size))
}

/// One change at a time: every change reads a record, then writes it.
static CHANGE: Mutex<()> = Mutex::new(());

/// The signing keys of one person (the vault given is theirs).
pub struct SigningKeys {
    vault: KeyVault,
    keys: AppVault,
}

impl SigningKeys {
    pub fn of(vault: KeyVault) -> R<SigningKeys> {
        let keys = vault.os_scope(SCOPE).map_err(said)?;
        Ok(SigningKeys { vault, keys })
    }

    fn read(&self, id: &str) -> R<Record> {
        let b = self.keys.value_get(id).map_err(|e| match e {
            VaultError::NotFound(_) | VaultError::BadName => "no-key: that key is not here any more".to_string(),
            e => said(e),
        })?;
        serde_json::from_slice(&b).map_err(|_| DAMAGED.to_string())
    }

    fn write(&self, id: &str, r: &Record) -> R<()> {
        let b = Zeroizing::new(serde_json::to_vec(r).map_err(|_| "failed: the key could not be written".to_string())?);
        self.keys.value_put(id, &b).map_err(said)
    }

    fn view(id: &str, r: &Record) -> KeyView {
        KeyView {
            id: id.to_string(),
            kind: r.kind,
            name: r.name.clone(),
            made: r.made,
            added: r.added,
            last_used: r.last_used,
            backup: r.backup.clone(),
            backup_there: r.backup.as_ref().is_some_and(|b| Path::new(&b.path).is_file()),
            public: r.public.clone(),
            can_sign: r.kind.signs_here(),
        }
    }

    /// Every key, oldest first. Needs the keystore unlocked.
    pub fn list(&self) -> R<Vec<KeyView>> {
        let mut out = Vec::new();
        for (id, _) in self.keys.list().map_err(said)? {
            out.push(Self::view(&id, &self.read(&id)?));
        }
        out.sort_by(|a, b| (a.added, &a.id).cmp(&(b.added, &b.id)));
        Ok(out)
    }

    /// Keep a new record, unless the same key is here already.
    fn keep(&self, r: Record) -> R<KeyView> {
        for (id, _) in self.keys.list().map_err(said)? {
            let have = self.read(&id)?;
            if have.file == r.file || (have.public.is_some() && have.public == r.public) {
                return Err(format!("already-here: this key is here already, as \"{}\"", have.name));
            }
        }
        let mut b = [0u8; 8];
        getrandom::getrandom(&mut b).map_err(|_| "failed: no random source".to_string())?;
        let id: String = b.iter().map(|x| format!("{x:02x}")).collect();
        self.write(&id, &r)?;
        Ok(Self::view(&id, &r))
    }

    /// A new key, made in the keystore. It has no password of its own: the keystore is its lock.
    pub fn make(&self, kind: Kind, name: &str) -> R<KeyView> {
        if !kind.signs_here() {
            return Err("cannot-make: Android keys are made by Android's own tools; add the file here".into());
        }
        let _one = CHANGE.lock().unwrap_or_else(|p| p.into_inner());
        let name = clean_name(name)?;
        let failed = |_: minisign::PError| "failed: the key could not be made".to_string();
        let k = minisign::KeyPair::generate_unencrypted_keypair().map_err(failed)?.sk;
        let text = Zeroizing::new(k.to_box(Some("BattalionOS signing key")).map_err(failed)?.into_string());
        let now = now_ms();
        self.keep(Record { kind, name, made: Some(now), added: now, last_used: None, backup: None, public: Some(public_of(&k)?), file: B64.encode(text.as_bytes()), password: String::new() })
    }

    /// A key from a file: a key file with its password, or a backup with its passphrase (its kind and name are in it, so `kind`
    /// and `name` are not read then). The file itself stays where it is.
    pub fn add(&self, kind: Kind, name: &str, path: &Path, password: &str) -> R<KeyView> {
        let _one = CHANGE.lock().unwrap_or_else(|p| p.into_inner());
        // Asked first, so a locked keystore says so before anything is read.
        self.keys.list().map_err(said)?;
        if path.extension().is_some_and(|x| x.eq_ignore_ascii_case(BACKUP_EXT)) {
            let (at, mut r) = self.open_backup(path, password)?;
            r.added = now_ms();
            r.backup = Some(BackupNote { at, path: path.to_string_lossy().into_owned() });
            return self.keep(r);
        }
        let name = clean_name(name)?;
        let file = read_capped(path, MAX_KEY_FILE_BYTES)?;
        let public = if kind.signs_here() {
            Some(public_of(&secret_key(&file, password)?)?)
        } else if looks_like_android(&file) {
            None
        } else {
            return Err(NOT_A_KEY.into());
        };
        self.keep(Record { kind, name, made: None, added: now_ms(), last_used: None, backup: None, public, file: B64.encode(file.as_slice()), password: password.to_string() })
    }

    fn open_backup(&self, path: &Path, passphrase: &str) -> R<(u64, Record)> {
        let bad = || "bad-backup: that file is not a key backup, or it is damaged".to_string();
        let bytes = read_capped(path, MAX_BACKUP_BYTES).map_err(|e| if e == NOT_A_KEY { bad() } else { e })?;
        let f: BackupFile = serde_json::from_slice(&bytes).map_err(|_| bad())?;
        if f.version != 1 {
            return Err("bad-backup: that backup was made by a newer BattalionOS".into());
        }
        let b = self.vault.open_copy(passphrase, &f.sealed).map_err(|e| match e {
            VaultError::WrongPassphrase => "wrong-backup-passphrase: that passphrase does not open this backup".to_string(),
            _ => bad(),
        })?;
        Ok((f.at, serde_json::from_slice(&b).map_err(|_| bad())?))
    }

    /// Check the keystore passphrase, whatever the lock state: the person is here.
    fn person(&self, passphrase: &str) -> R<()> {
        self.vault.verify_passphrase(passphrase).map_err(said)
    }

    /// Write a backup of key `id` into `folder`, sealed by `backup_passphrase`. Never over another file.
    pub fn backup(&self, id: &str, passphrase: &str, backup_passphrase: &str, folder: &Path) -> R<KeyView> {
        self.person(passphrase)?;
        let _one = CHANGE.lock().unwrap_or_else(|p| p.into_inner());
        let mut r = self.read(id)?;
        let at = now_ms();
        let failed = || "failed: the backup could not be made".to_string();
        let plain = Zeroizing::new(serde_json::to_vec(&r).map_err(|_| failed())?);
        let sealed = self.vault.seal_copy(backup_passphrase, &plain).map_err(|e| match e {
            VaultError::WeakPassphrase => "weak-backup-passphrase: the backup passphrase is too short".to_string(),
            e => said(e),
        })?;
        let text = serde_json::to_vec_pretty(&BackupFile { version: 1, at, sealed }).map_err(|_| failed())?;
        let path = write_new(folder, &r.name, &text)?;
        // Only a backup that opens counts as one.
        if !self.open_backup(&path, backup_passphrase).is_ok_and(|(_, b)| b.file == r.file && b.password == r.password) {
            let _ = std::fs::remove_file(&path);
            return Err("failed: the backup could not be read back, so it was not kept. Try another folder".into());
        }
        r.backup = Some(BackupNote { at, path: path.to_string_lossy().into_owned() });
        self.write(id, &r)?;
        Ok(Self::view(id, &r))
    }

    /// Forget key `id`. Backup files stay where they are.
    pub fn remove(&self, id: &str, passphrase: &str) -> R<()> {
        self.person(passphrase)?;
        let _one = CHANGE.lock().unwrap_or_else(|p| p.into_inner());
        self.read(id)?;
        self.keys.remove(id).map(drop).map_err(said)
    }

    /// Sign the file at `path` with key `id`, only when its bytes have the checksum the person was shown: they are hashed as the
    /// signer reads them, so a file changed at any moment gives no signature.
    pub fn sign(&self, id: &str, passphrase: &str, path: &Path, shown_sha256: &str) -> R<Signed> {
        // KEYS-UI-2: an unlocked keystore is the person's yes already, so Allow needs no passphrase then; locked, it is still checked.
        // Who may call is unchanged: only the shell window's own click reaches here (`authorize_shell`), never an agent or an app.
        if passphrase.is_empty() && self.vault.status().unlocked {
        } else {
            self.person(passphrase)?;
        }
        let _one = CHANGE.lock().unwrap_or_else(|p| p.into_inner());
        let mut r = self.read(id)?;
        if !r.kind.signs_here() {
            return Err("cannot-sign: an Android key is kept here but does not sign here".into());
        }
        let file = Zeroizing::new(B64.decode(&r.file).map_err(|_| DAMAGED.to_string())?);
        let k = secret_key(&file, &r.password)?;
        let mut h = Hashing::new(std::fs::File::open(path).map_err(|e| format!("cannot-read: the file to sign cannot be read ({e})"))?);
        let at = now_ms();
        let name: String = path.file_name().map(|n| n.to_string_lossy().chars().filter(|c| !c.is_control()).collect()).unwrap_or_default();
        let comment = format!("timestamp:{}\tfile:{name}", at / 1000);
        let s = minisign::sign(None, &k, &mut h, Some(&comment), Some("signature from a BattalionOS signing key")).map_err(|_| "failed: the file could not be signed".to_string())?;
        if !h.hex().eq_ignore_ascii_case(shown_sha256) {
            return Err(CHANGED.into());
        }
        r.last_used = Some(at);
        self.write(id, &r)?;
        Ok(Signed { signature: s.into_string(), public: public_of(&k)? })
    }
}

/// `<name>-key-backup.boskey` in `folder`, with -2, -3, ... when that name is taken.
fn write_new(folder: &Path, name: &str, text: &[u8]) -> R<PathBuf> {
    let slug: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    let slug = slug.split('-').filter(|s| !s.is_empty()).collect::<Vec<_>>().join("-");
    let slug = if slug.is_empty() { "signing".to_string() } else { slug };
    let failed = |e: std::io::Error| format!("cannot-write: the backup could not be written there ({e})");
    let mut n = 1u32;
    loop {
        let tail = if n == 1 { String::new() } else { format!("-{n}") };
        let path = folder.join(format!("{slug}-key-backup{tail}.{BACKUP_EXT}"));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                if let Err(e) = f.write_all(text).and_then(|()| f.sync_all()) {
                    drop(f);
                    let _ = std::fs::remove_file(&path);
                    return Err(failed(e));
                }
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(failed(e)),
        }
    }
}
