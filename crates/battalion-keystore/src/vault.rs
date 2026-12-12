// SPDX-License-Identifier: MPL-2.0
//! The two vault files and their crypto (CLOUD-MANAGER 4.6; SVC-APP-2 schema 2).
//!
//! ```text
//! vault.json  {schema, kdf: {alg: "argon2id", m, t, p, salt}, created, id?, publics: {<name>: <public line>},
//!              wraps: {passphrase: {alg?, nonce, ct}, latch?: {kind, keyName, blob}}}
//! vault.bin   nonce(24) || XChaCha20-Poly1305 under the VMK of the records
//! ```
//!
//! Schema 2 (SVC-APP-2): any number of named records, each an ed25519 key with ONE use (minisign signing or SSH) or an opaque
//! value. `vault.bin` is the truth; `publics` in `vault.json` is a copy for reading while locked, checked against the keys at
//! every unlock (a changed public is refused as damage, a missing or stale one is rewritten). Every ciphertext is bound
//! (AEAD associated data) to its vault (`id`, `created`), and the passphrase wrap also to the KDF parameters, so a lowered
//! cost or a `vault.bin` from another vault fails to open rather than misleads.
//!
//! CRYPTO-TAG-1: the passphrase wrap names its AEAD in `alg` (`xchacha20poly1305`, written on every new wrap); a wrap
//! with no `alg` (every vault before the tag) is XChaCha20-Poly1305, and an unknown `alg` is refused as damage.
//!
//! Schema 1 (CM-A6) is read: its two fixed keys (a signing key, and `ssh-device` for SSH) become two records, and the
//! first unlock with the passphrase rewrites the vault as schema 2 (`vault.bin` first; a crash between the two writes is
//! resumed at the next unlock: a schema 1 `vault.json` also opens a schema 2 `vault.bin` of the same vault).

use crate::latch::{LatchBlob, VMK_LEN};
use crate::{Error, KdfParams, KeyUse};
use base64::Engine;
use blake2::digest::consts::U32;
use blake2::{Blake2b, Digest as _};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use zeroize::Zeroizing;

pub(crate) const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;
pub(crate) const SCHEMA: u32 = 2;
pub(crate) const SCHEMA_V1: u32 = 1;
const NONCE_LEN: usize = 24;
const SALT_LEN: usize = 16;
const ID_LEN: usize = 16;
const BIN_MAGIC_V1: &[u8; 4] = b"BKV1";
const BIN_MAGIC: &[u8; 4] = b"BKV2";
const ALG_ED25519: u8 = 1; // schema 1's only record type
const KIND_SIGN: u8 = 1;
const KIND_SSH: u8 = 2;
const KIND_VALUE: u8 = 3;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct VaultJson {
    pub schema: u32,
    pub kdf: KdfJson,
    pub created: u64,
    /// Schema 2: a random id binding every ciphertext to this vault. Empty for a vault upgraded from schema 1 (its binding
    /// is then `created` alone, so an interrupted upgrade can be resumed from the old `vault.json`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub publics: BTreeMap<String, String>,
    pub wraps: Wraps,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct KdfJson {
    pub alg: String,
    pub m: u32,
    pub t: u32,
    pub p: u32,
    pub salt: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Wraps {
    pub passphrase: Sealed,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latch: Option<LatchBlob>,
}

/// CRYPTO-TAG-1: the AEAD of a [`Sealed`] wrap, and what an absent `alg` means.
pub(crate) const AEAD_XCHACHA20POLY1305: &str = "xchacha20poly1305";

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Sealed {
    /// CRYPTO-TAG-1: the AEAD; absent = [`AEAD_XCHACHA20POLY1305`] (wraps written before the tag).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alg: Option<String>,
    pub nonce: String,
    pub ct: String,
}

impl Sealed {
    /// A wrap made by [`seal`].
    pub fn new(nonce: &[u8], ct: &[u8]) -> Sealed {
        Sealed { alg: Some(AEAD_XCHACHA20POLY1305.into()), nonce: B64.encode(nonce), ct: B64.encode(ct) }
    }

    /// The AEAD this wrap uses, checked: only XChaCha20-Poly1305 is known.
    pub fn check_alg(&self) -> Result<(), Error> {
        match self.alg.as_deref().unwrap_or(AEAD_XCHACHA20POLY1305) {
            AEAD_XCHACHA20POLY1305 => Ok(()),
            other => Err(Error::Corrupt(format!("unknown wrap cipher {other}"))),
        }
    }
}

/// One key held in the vault. Never leaves the crate.
pub(crate) struct KeyEntry {
    pub sk: SigningKey,
    pub key_id: [u8; 8],
}

/// One record of `vault.bin`.
pub(crate) enum Item {
    Key { usage: KeyUse, entry: KeyEntry },
    Value(Zeroizing<Vec<u8>>),
}

pub(crate) fn random<const N: usize>() -> Result<[u8; N], Error> {
    let mut b = [0u8; N];
    getrandom::getrandom(&mut b).map_err(|e| Error::Io(format!("no random source: {e}")))?;
    Ok(b)
}

pub(crate) fn new_key() -> Result<KeyEntry, Error> {
    let seed = Zeroizing::new(random::<32>()?);
    Ok(KeyEntry { sk: SigningKey::from_bytes(&seed), key_id: random::<8>()? })
}

pub(crate) fn new_salt() -> Result<String, Error> {
    Ok(B64.encode(random::<SALT_LEN>()?))
}

pub(crate) fn new_id() -> Result<String, Error> {
    Ok(B64.encode(random::<ID_LEN>()?))
}

impl KdfJson {
    pub fn new(p: &KdfParams) -> Result<KdfJson, Error> {
        Ok(KdfJson { alg: "argon2id".into(), m: p.memory_kib, t: p.iterations, p: p.parallelism, salt: new_salt()? })
    }
}

/// The most an existing `vault.json` may ask of the KDF (the `max_kdf_*` options).
#[derive(Debug, Clone, Copy)]
pub(crate) struct KdfBounds {
    pub memory_kib: u32,
    pub iterations: u32,
    pub parallelism: u32,
}

/// Argon2id of the passphrase into a 32-byte wrapping key. The bounds stop a planted vault.json from asking for any amount
/// of memory or time.
pub(crate) fn derive(pass: &str, kdf: &KdfJson, max: KdfBounds) -> Result<Zeroizing<[u8; 32]>, Error> {
    if kdf.alg != "argon2id" {
        return Err(Error::Corrupt(format!("unknown KDF {}", kdf.alg)));
    }
    if kdf.m > max.memory_kib {
        return Err(Error::Corrupt(format!("KDF memory {} KiB is over the limit of {} KiB", kdf.m, max.memory_kib)));
    }
    // CM-SEC2: the passes and lanes too, so a planted vault.json cannot make every unlock spin.
    if kdf.t > max.iterations {
        return Err(Error::Corrupt(format!("KDF passes {} are over the limit of {}", kdf.t, max.iterations)));
    }
    if kdf.p > max.parallelism {
        return Err(Error::Corrupt(format!("KDF lanes {} are over the limit of {}", kdf.p, max.parallelism)));
    }
    let salt = B64.decode(&kdf.salt).map_err(|_| Error::Corrupt("bad KDF salt".into()))?;
    let params = argon2::Params::new(kdf.m, kdf.t, kdf.p, Some(32)).map_err(|e| Error::Corrupt(format!("bad KDF parameters: {e}")))?;
    let a = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut out = Zeroizing::new([0u8; 32]);
    a.hash_password_into(pass.as_bytes(), &salt, out.as_mut()).map_err(|e| Error::Corrupt(format!("KDF failed: {e}")))?;
    Ok(out)
}

pub(crate) fn seal(key: &[u8; 32], aad: &[u8], msg: &[u8]) -> Result<(Vec<u8>, Vec<u8>), Error> {
    let nonce = random::<NONCE_LEN>()?;
    let ct = XChaCha20Poly1305::new(key.into())
        .encrypt(XNonce::from_slice(&nonce), Payload { msg, aad })
        .map_err(|_| Error::Io("encryption failed".into()))?;
    Ok((nonce.to_vec(), ct))
}

/// `None` when the key or the AAD is wrong, or the ciphertext was changed.
pub(crate) fn open(key: &[u8; 32], aad: &[u8], nonce: &[u8], ct: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    if nonce.len() != NONCE_LEN {
        return None;
    }
    XChaCha20Poly1305::new(key.into()).decrypt(XNonce::from_slice(nonce), Payload { msg: ct, aad }).ok().map(Zeroizing::new)
}

impl VaultJson {
    /// Schema 1: what `vault.bin` and the wraps were bound to (schema, created, publics).
    fn header_hash_v1(&self) -> [u8; 32] {
        let mut h = Blake2b::<U32>::new();
        h.update(b"battalion-keystore/v1/header\0");
        h.update(SCHEMA_V1.to_le_bytes());
        h.update(self.created.to_le_bytes());
        for (k, v) in &self.publics {
            h.update((k.len() as u64).to_le_bytes());
            h.update(k.as_bytes());
            h.update((v.len() as u64).to_le_bytes());
            h.update(v.as_bytes());
        }
        h.finalize().into()
    }

    /// Schema 2: what `vault.bin` and the wraps are bound to (the vault's id and creation time).
    pub fn binding(&self) -> [u8; 32] {
        let mut h = Blake2b::<U32>::new();
        h.update(b"battalion-keystore/v2/vault\0");
        h.update((self.id.len() as u64).to_le_bytes());
        h.update(self.id.as_bytes());
        h.update(self.created.to_le_bytes());
        h.finalize().into()
    }

    /// The associated data of `vault.bin` for this `vault.json`'s schema.
    pub fn bin_aad(&self) -> Vec<u8> {
        if self.schema == SCHEMA_V1 {
            self.header_hash_v1().to_vec()
        } else {
            self.binding().to_vec()
        }
    }

    pub fn passphrase_aad(&self) -> Vec<u8> {
        let k = &self.kdf;
        let (tag, bind) = if self.schema == SCHEMA_V1 { ("v1", self.header_hash_v1()) } else { ("v2", self.binding()) };
        let mut a = format!("battalion-keystore/{tag}/passphrase\0{}\0{}\0{}\0{}\0{}\0", k.alg, k.m, k.t, k.p, k.salt).into_bytes();
        a.extend_from_slice(&bind);
        a
    }

    pub fn latch_aad(&self) -> Vec<u8> {
        let (tag, bind) = if self.schema == SCHEMA_V1 { ("v1", self.header_hash_v1()) } else { ("v2", self.binding()) };
        let mut a = format!("battalion-keystore/{tag}/latch\0").into_bytes();
        a.extend_from_slice(&bind);
        a
    }

    pub fn wrap_passphrase(&mut self, pass: &str, vmk: &[u8; VMK_LEN], max: KdfBounds) -> Result<(), Error> {
        let kek = derive(pass, &self.kdf, max)?;
        let (nonce, ct) = seal(&kek, &self.passphrase_aad(), vmk)?;
        self.wraps.passphrase = Sealed::new(&nonce, &ct);
        Ok(())
    }

    pub fn unwrap_passphrase(&self, pass: &str, max: KdfBounds) -> Result<Zeroizing<[u8; VMK_LEN]>, Error> {
        let kek = derive(pass, &self.kdf, max)?;
        let s = &self.wraps.passphrase;
        s.check_alg()?;
        let nonce = B64.decode(&s.nonce).map_err(|_| Error::Corrupt("bad passphrase wrap".into()))?;
        let ct = B64.decode(&s.ct).map_err(|_| Error::Corrupt("bad passphrase wrap".into()))?;
        let vmk = open(&kek, &self.passphrase_aad(), &nonce, &ct).ok_or(Error::WrongPassphrase)?;
        to_vmk(&vmk)
    }

    pub fn read(path: &Path) -> Result<VaultJson, Error> {
        let text = std::fs::read_to_string(path).map_err(|e| Error::Io(format!("{}: {e}", path.display())))?;
        let v: VaultJson = serde_json::from_str(&text).map_err(|e| Error::Corrupt(format!("vault.json: {e}")))?;
        if v.schema != SCHEMA && v.schema != SCHEMA_V1 {
            return Err(Error::Corrupt(format!("vault.json schema {} is not {SCHEMA}", v.schema)));
        }
        Ok(v)
    }
}

pub(crate) fn to_vmk(b: &[u8]) -> Result<Zeroizing<[u8; VMK_LEN]>, Error> {
    let mut out = Zeroizing::new([0u8; VMK_LEN]);
    if b.len() != VMK_LEN {
        return Err(Error::Corrupt("the vault master key has the wrong length".into()));
    }
    out.copy_from_slice(b);
    Ok(out)
}

/// `vault.bin` (schema 2): the records sealed under the VMK, bound to `aad`.
pub(crate) fn seal_items(vmk: &[u8; VMK_LEN], aad: &[u8], items: &BTreeMap<String, Item>) -> Result<Vec<u8>, Error> {
    let mut plain = Zeroizing::new(Vec::with_capacity(8 + items.len() * 64));
    plain.extend_from_slice(BIN_MAGIC);
    plain.extend_from_slice(&(items.len() as u32).to_le_bytes());
    for (name, item) in items {
        let n = name.as_bytes();
        plain.push(n.len() as u8);
        plain.extend_from_slice(n);
        match item {
            Item::Key { usage, entry } => {
                plain.push(if *usage == KeyUse::Ssh { KIND_SSH } else { KIND_SIGN });
                plain.extend_from_slice(&entry.key_id);
                plain.extend_from_slice(entry.sk.as_bytes());
            }
            Item::Value(v) => {
                plain.push(KIND_VALUE);
                plain.extend_from_slice(&(v.len() as u32).to_le_bytes());
                plain.extend_from_slice(v);
            }
        }
    }
    let (nonce, ct) = seal(vmk, aad, &plain)?;
    let mut out = nonce;
    out.extend_from_slice(&ct);
    Ok(out)
}

/// The use of a schema 1 key, by its fixed name.
fn v1_usage(name: &str) -> KeyUse {
    if name == "ssh-device" {
        KeyUse::Ssh
    } else {
        KeyUse::Sign
    }
}

/// `None` when the VMK or the AAD does not match; an error when it opens but is malformed. Reads either format.
pub(crate) fn open_items(vmk: &[u8; VMK_LEN], aad: &[u8], bin: &[u8]) -> Result<Option<BTreeMap<String, Item>>, Error> {
    if bin.len() < NONCE_LEN {
        return Err(Error::Corrupt("vault.bin is truncated".into()));
    }
    let Some(plain) = open(vmk, aad, &bin[..NONCE_LEN], &bin[NONCE_LEN..]) else { return Ok(None) };
    let bad = || Error::Corrupt("vault.bin is malformed".into());
    let p: &[u8] = &plain;
    let mut out = BTreeMap::new();
    if p.len() >= 5 && &p[..4] == BIN_MAGIC_V1 {
        let count = p[4] as usize;
        let mut at = 5;
        for _ in 0..count {
            let n = *p.get(at).ok_or_else(bad)? as usize;
            let name = p.get(at + 1..at + 1 + n).ok_or_else(bad)?;
            at += 1 + n;
            let rec = p.get(at..at + 1 + 8 + 32).ok_or_else(bad)?;
            at += 1 + 8 + 32;
            if rec[0] != ALG_ED25519 {
                continue; // a later key type this build does not know
            }
            let Ok(name) = std::str::from_utf8(name) else { continue };
            let key_id: [u8; 8] = rec[1..9].try_into().unwrap();
            let seed: Zeroizing<[u8; 32]> = Zeroizing::new(rec[9..41].try_into().unwrap());
            out.insert(name.to_string(), Item::Key { usage: v1_usage(name), entry: KeyEntry { sk: SigningKey::from_bytes(&seed), key_id } });
        }
        return if at == p.len() { Ok(Some(out)) } else { Err(bad()) };
    }
    if p.len() < 8 || &p[..4] != BIN_MAGIC {
        return Err(bad());
    }
    let count = u32::from_le_bytes(p[4..8].try_into().unwrap()) as usize;
    let mut at = 8;
    for _ in 0..count {
        let n = *p.get(at).ok_or_else(bad)? as usize;
        let name = std::str::from_utf8(p.get(at + 1..at + 1 + n).ok_or_else(bad)?).map_err(|_| bad())?.to_string();
        at += 1 + n;
        let kind = *p.get(at).ok_or_else(bad)?;
        at += 1;
        match kind {
            KIND_SIGN | KIND_SSH => {
                let rec = p.get(at..at + 8 + 32).ok_or_else(bad)?;
                at += 8 + 32;
                let key_id: [u8; 8] = rec[..8].try_into().unwrap();
                let seed: Zeroizing<[u8; 32]> = Zeroizing::new(rec[8..40].try_into().unwrap());
                let usage = if kind == KIND_SSH { KeyUse::Ssh } else { KeyUse::Sign };
                out.insert(name, Item::Key { usage, entry: KeyEntry { sk: SigningKey::from_bytes(&seed), key_id } });
            }
            KIND_VALUE => {
                let len = u32::from_le_bytes(p.get(at..at + 4).ok_or_else(bad)?.try_into().unwrap()) as usize;
                at += 4;
                let v = p.get(at..at + len).ok_or_else(bad)?;
                at += len;
                out.insert(name, Item::Value(Zeroizing::new(v.to_vec())));
            }
            _ => return Err(bad()),
        }
    }
    if at != p.len() {
        return Err(bad());
    }
    Ok(Some(out))
}

/// Write via a temporary file and a rename, so a crash leaves the old file or the new one, never half of either.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    use std::io::Write;
    let io = |e: std::io::Error| Error::Io(format!("{}: {e}", path.display()));
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    {
        let mut f = std::fs::File::create(&tmp).map_err(io)?;
        f.write_all(bytes).map_err(io)?;
        f.sync_all().map_err(io)?;
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        io(e)
    })
}
