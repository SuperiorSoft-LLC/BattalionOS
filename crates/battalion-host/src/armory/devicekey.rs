// SPDX-License-Identifier: MPL-2.0
//! PERSONAL-APPS-1: this device's local key, held and used by the OS only.
//!
//! ```text
//! <home>/keys/local-repo.key   minisign secret key box, unencrypted (the format LOCAL-REPO-1 publishers write)
//! <home>/keys/local-repo.pub   its public key line (base64): what local repo entries pin
//! ```
//!
//! The OS makes the key on first use and signs personal apps with it ([`sign`]). No command, event or result hands the
//! secret out: only the public line leaves this module. Signatures are minisign prehashed (`ED`): ed25519 over the
//! BLAKE2b-512 of the bytes, plus the global signature over the signature and its trusted comment, which is what
//! [`super::package`] verifies.

use super::*;
use base64::Engine;
use blake2::digest::consts::U32;
use blake2::{Blake2b, Blake2b512, Digest as _};
use ed25519_dalek::{Signer, SigningKey};

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

pub struct DeviceKey {
    sk: SigningKey,
    key_id: [u8; 8],
}

fn key_path(paths: &Paths) -> PathBuf {
    paths.root().join("keys").join("local-repo.key")
}
fn pub_path(paths: &Paths) -> PathBuf {
    paths.root().join("keys").join("local-repo.pub")
}

fn checksum(key_id: &[u8; 8], sk64: &[u8]) -> [u8; 32] {
    let mut h = Blake2b::<U32>::new();
    h.update(b"Ed");
    h.update(key_id);
    h.update(sk64);
    h.finalize().into()
}

impl DeviceKey {
    /// The device key, made the first time (two OS threads racing never overwrite each other's key).
    pub fn load_or_create(paths: &Paths) -> Result<DeviceKey> {
        let kp = key_path(paths);
        if !kp.is_file() {
            let k = DeviceKey::generate()?;
            std::fs::create_dir_all(kp.parent().unwrap())?;
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&kp) {
                Ok(mut f) => {
                    use std::io::Write;
                    f.write_all(k.to_box().as_bytes())?;
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        let k = DeviceKey::parse(&std::fs::read_to_string(&kp)?)?;
        let line = k.public_line();
        if std::fs::read_to_string(pub_path(paths)).map(|p| localrepo::device_key_line(&p) != Some(line.clone())).unwrap_or(true) {
            store::write_atomic(&pub_path(paths), format!("untrusted comment: BattalionOS local repo key (this device only)\n{line}\n").as_bytes())?;
        }
        Ok(k)
    }

    /// BOS-SDK-LIGHT-1: a new random key (in memory until [`Self::secret_box`] is written somewhere).
    pub fn generate() -> Result<DeviceKey> {
        let mut seed = [0u8; 32];
        let mut key_id = [0u8; 8];
        getrandom::getrandom(&mut seed).and_then(|_| getrandom::getrandom(&mut key_id)).map_err(|e| ArmoryError::Io(format!("no random source for a signing key: {e}")))?;
        Ok(DeviceKey { sk: SigningKey::from_bytes(&seed), key_id })
    }

    /// BOS-SDK-LIGHT-1: any unencrypted minisign secret key's text (`minisign -G -W`, or `bos-pack --new-key`), read with
    /// the same checks as the device key. An author key signs a package exactly as the device key signs a personal app.
    pub fn parse_secret(text: &str, what: &str) -> Result<DeviceKey> {
        Self::parse_as(text, what)
    }

    /// Read an unencrypted minisign secret key box.
    fn parse(text: &str) -> Result<DeviceKey> {
        Self::parse_as(text, "the device key (keys/local-repo.key)")
    }

    fn parse_as(text: &str, what: &str) -> Result<DeviceKey> {
        let bad = |m: &str| ArmoryError::Io(format!("{what} {m}"));
        let line = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("untrusted comment")).ok_or_else(|| bad("is empty"))?;
        let b = B64.decode(line).map_err(|_| bad("is not a minisign key"))?;
        // sig_alg 2, kdf_alg 2, cksum_alg 2, salt 32, opslimit 8, memlimit 8, key_id 8, sk 64, checksum 32
        if b.len() != 158 || &b[0..2] != b"Ed" {
            return Err(bad("is not a minisign ed25519 key"));
        }
        if b[2..4] != [0, 0] {
            return Err(bad("is password protected; only an unprotected key is read here (minisign -G -W, or bos-pack --new-key)"));
        }
        let key_id: [u8; 8] = b[54..62].try_into().unwrap();
        let sk64 = &b[62..126];
        if checksum(&key_id, sk64)[..] != b[126..158] {
            return Err(bad("fails its checksum"));
        }
        let sk = SigningKey::from_bytes(&sk64[..32].try_into().unwrap());
        if sk.verifying_key().as_bytes()[..] != sk64[32..] {
            return Err(bad("does not match its public half"));
        }
        Ok(DeviceKey { sk, key_id })
    }

    fn to_box(&self) -> String {
        self.secret_box("BattalionOS local repo key (this device only)")
    }

    /// The text of the secret key file (unencrypted minisign box) with this untrusted comment.
    pub fn secret_box(&self, comment: &str) -> String {
        let mut sk64 = self.sk.to_bytes().to_vec();
        sk64.extend_from_slice(self.sk.verifying_key().as_bytes());
        let mut b = Vec::with_capacity(158);
        b.extend_from_slice(b"Ed");
        b.extend_from_slice(&[0, 0]);
        b.extend_from_slice(b"B2");
        b.extend_from_slice(&[0u8; 48]);
        b.extend_from_slice(&self.key_id);
        b.extend_from_slice(&sk64);
        b.extend_from_slice(&checksum(&self.key_id, &sk64));
        format!("untrusted comment: {}\n{}\n", comment.replace(['\r', '\n'], " "), B64.encode(b))
    }

    /// The public key line (`publicKey` of a catalog entry).
    pub fn public_line(&self) -> String {
        let mut b = b"Ed".to_vec();
        b.extend_from_slice(&self.key_id);
        b.extend_from_slice(self.sk.verifying_key().as_bytes());
        B64.encode(b)
    }

    /// The text of a `.minisig` file for `data`.
    pub fn sign(&self, data: &[u8], trusted_comment: &str) -> String {
        self.sign_with(data, trusted_comment, "signature from this device's local repo key")
    }

    /// [`Self::sign`] with another untrusted comment (an author key: `signature from minisign secret key`).
    pub fn sign_with(&self, data: &[u8], trusted_comment: &str, untrusted: &str) -> String {
        let sig = self.sk.sign(&Blake2b512::digest(data)).to_bytes();
        let mut bin = b"ED".to_vec();
        bin.extend_from_slice(&self.key_id);
        bin.extend_from_slice(&sig);
        let tc = trusted_comment.replace(['\r', '\n'], " ");
        let mut g = sig.to_vec();
        g.extend_from_slice(tc.as_bytes());
        format!("untrusted comment: {untrusted}\n{}\ntrusted comment: {tc}\n{}\n", B64.encode(bin), B64.encode(self.sk.sign(&g).to_bytes()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_is_made_once_reloads_the_same_and_its_signatures_verify() {
        let root = std::env::temp_dir().join(format!("bos-devicekey-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::new(&root);
        let k = DeviceKey::load_or_create(&paths).unwrap();
        let again = DeviceKey::load_or_create(&paths).unwrap();
        assert_eq!(k.public_line(), again.public_line());
        assert_eq!(localrepo::device_key(&paths).as_deref(), Some(k.public_line().as_str()));
        let sig = k.sign(b"package bytes", "file:x.bosapp");
        let pk = minisign_verify::PublicKey::from_base64(&k.public_line()).unwrap();
        pk.verify(b"package bytes", &minisign_verify::Signature::decode(&sig).unwrap(), false).unwrap();
        assert!(pk.verify(b"other bytes", &minisign_verify::Signature::decode(&sig).unwrap(), false).is_err());
        // A damaged key file is refused, never replaced.
        std::fs::write(key_path(&paths), "untrusted comment: x\nAAAA\n").unwrap();
        assert!(DeviceKey::load_or_create(&paths).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}
