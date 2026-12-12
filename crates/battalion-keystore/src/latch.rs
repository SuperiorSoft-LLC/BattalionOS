// SPDX-License-Identifier: MPL-2.0
//! The latch: "remember on this device" (CLOUD-MANAGER 4.6, Q1).
//!
//! A latch wraps a copy of the vault master key with a key that never leaves the device (a TPM or the Android Keystore).
//! Only the latch key lives there; it never holds our keys. The blob it returns is stored in `vault.json` and is useless
//! without that device. The owner has not picked a latch yet (Q1), so the only implementation is [`NoLatch`].
//!
//! A latch is supplied by the OS host when it opens the keystore; it is trusted code, like the keystore itself. It sees
//! the vault master key only to wrap or unwrap it and must not keep or log it.

use crate::Error;
use zeroize::Zeroizing;

/// The vault master key length (bytes).
pub const VMK_LEN: usize = 32;

/// What a latch stores in `vault.json` (`wraps.latch`).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LatchBlob {
    /// The latch kind that made it (`tpm`, `android-keystore`).
    pub kind: String,
    /// The latch key's name in the TPM or Keystore.
    #[serde(rename = "keyName")]
    pub key_name: String,
    /// The vault master key wrapped by the latch key (base64).
    pub blob: String,
}

/// "Remember on this device". `aad` binds the blob to this vault; a latch must refuse to unwrap with another `aad`.
pub trait Latch: Send + Sync {
    /// The kind written into [`LatchBlob::kind`].
    fn kind(&self) -> &str;
    /// Whether this device can latch at all.
    fn available(&self) -> bool;
    /// Wrap the vault master key.
    fn wrap(&self, vmk: &[u8; VMK_LEN], aad: &[u8]) -> Result<LatchBlob, Error>;
    /// Unwrap it again (only on the device that wrapped it).
    fn unwrap(&self, blob: &LatchBlob, aad: &[u8]) -> Result<Zeroizing<[u8; VMK_LEN]>, Error>;
}

/// No latch: the passphrase is the only way in.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoLatch;

impl Latch for NoLatch {
    fn kind(&self) -> &str {
        "none"
    }
    fn available(&self) -> bool {
        false
    }
    fn wrap(&self, _vmk: &[u8; VMK_LEN], _aad: &[u8]) -> Result<LatchBlob, Error> {
        Err(Error::LatchUnavailable)
    }
    fn unwrap(&self, _blob: &LatchBlob, _aad: &[u8]) -> Result<Zeroizing<[u8; VMK_LEN]>, Error> {
        Err(Error::LatchUnavailable)
    }
}
