// SPDX-License-Identifier: MPL-2.0
//! The signing seam. The vault (`battalion-keystore`, CM-A6) hands out signing operations, never key bytes; this trait
//! is the shape it implements. Its types are plain strings and bytes so the keystore does not depend on russh.

use russh::keys::ssh_encoding::Encode;
use std::fmt;

/// Why a signer refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignError {
    /// The vault is locked (CM-K1). The caller turns this into an unlock prompt; it is never retried.
    Locked,
    /// Any other refusal (unsupported key, damaged vault).
    Failed(String),
}

impl fmt::Display for SignError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SignError::Locked => f.write_str("locked"),
            SignError::Failed(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for SignError {}

/// The device's SSH identity, as the vault exposes it.
///
/// Keys are ed25519 (one per device, CLOUD-MANAGER.md 4.1). RSA would need a hash choice and is not supported.
pub trait SshSigner: Send + Sync {
    /// The public key as an OpenSSH line (`ssh-ed25519 AAAA... comment`).
    fn public_key_openssh(&self) -> String;

    /// Sign `data` (the SSH userauth blob). Returns the SSH signature blob as on the wire: `string algorithm` followed
    /// by `string signature` (RFC 4253 section 6.6), without an outer length.
    fn ssh_sign(&self, data: &[u8]) -> Result<Vec<u8>, SignError>;
}

/// russh's signer interface over an [`SshSigner`]. russh hands over the data and expects it back with the signature
/// appended as a length-prefixed blob.
pub(crate) struct RusshSigner<'a>(pub &'a dyn SshSigner);

impl russh::Signer for RusshSigner<'_> {
    type Error = crate::SshError;

    fn auth_sign(
        &mut self,
        _key: &russh::keys::agent::AgentIdentity,
        _hash_alg: Option<russh::keys::HashAlg>,
        mut to_sign: Vec<u8>,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, Self::Error>> + Send {
        let signed = self.0.ssh_sign(&to_sign);
        async move {
            let blob = signed.map_err(|e| match e {
                SignError::Locked => crate::SshError::Locked,
                SignError::Failed(m) => crate::SshError::Sign(m),
            })?;
            blob.as_slice().encode(&mut to_sign).map_err(|e| crate::SshError::Sign(e.to_string()))?;
            Ok(to_sign)
        }
    }
}

/// A signer holding an ed25519 private key in memory. Test-only (feature `test-signer`): production signs in the vault.
#[cfg(feature = "test-signer")]
pub struct MemorySigner {
    key: russh::keys::PrivateKey,
}

#[cfg(feature = "test-signer")]
impl MemorySigner {
    /// A fresh random ed25519 key.
    pub fn generate(comment: &str) -> Self {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).expect("os randomness");
        Self::from_seed(seed, comment)
    }

    /// A deterministic key from a 32-byte seed.
    pub fn from_seed(seed: [u8; 32], comment: &str) -> Self {
        let pair = russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&seed);
        let mut key = russh::keys::PrivateKey::from(pair);
        key.set_comment(comment);
        MemorySigner { key }
    }
}

#[cfg(feature = "test-signer")]
impl SshSigner for MemorySigner {
    fn public_key_openssh(&self) -> String {
        self.key.public_key().to_openssh().expect("encode public key")
    }

    fn ssh_sign(&self, data: &[u8]) -> Result<Vec<u8>, SignError> {
        use russh::keys::signature::Signer;
        let sig: russh::keys::ssh_key::Signature = self.key.try_sign(data).map_err(|e| SignError::Failed(e.to_string()))?;
        sig.encode_vec().map_err(|e| SignError::Failed(e.to_string()))
    }
}

/// An SSH identity kept in a BattalionOS keystore (`battalion-keystore`): the `ssh` key `key` of `vault`. It signs inside the
/// vault; this type never sees key bytes. While the vault is locked a login fails with [`crate::SshError::Locked`].
#[cfg(feature = "keystore")]
pub struct VaultSshSigner {
    vault: std::sync::Arc<battalion_keystore::Keystore>,
    key: String,
    public: String,
}

#[cfg(feature = "keystore")]
impl VaultSshSigner {
    /// The signer of the `ssh` key `key` in `vault`, made there if there is none (which needs the vault unlocked). An
    /// existing key works while the vault is locked (the public key is not secret).
    pub fn new(vault: std::sync::Arc<battalion_keystore::Keystore>, key: &str) -> Result<Self, SignError> {
        let public = vault.ensure_key(key, battalion_keystore::KeyUse::Ssh).map_err(|e| match e {
            battalion_keystore::Error::Locked => SignError::Locked,
            e => SignError::Failed(e.to_string()),
        })?;
        Ok(VaultSshSigner { vault, key: key.to_string(), public })
    }
}

#[cfg(feature = "keystore")]
impl SshSigner for VaultSshSigner {
    fn public_key_openssh(&self) -> String {
        self.public.clone()
    }

    fn ssh_sign(&self, data: &[u8]) -> Result<Vec<u8>, SignError> {
        self.vault.ssh_sign(&self.key, data).map_err(|e| match e {
            battalion_keystore::Error::Locked => SignError::Locked,
            e => SignError::Failed(e.to_string()),
        })
    }
}