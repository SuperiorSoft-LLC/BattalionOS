// SPDX-License-Identifier: MPL-2.0
//! The device set `/state/devices.json` (design sections 3.2 and 4.4).
//!
//! `{schema, version, devices, prevSetHash, setHash}`. Each change bumps `version` and sets
//! `setHash = sha256(prevSetHash || canonical({version, devices}))`. Storing `prevSetHash` lets the manager check at
//! start that nobody edited the file by hand ([`DeviceSet::load`] refuses a file whose hash does not hold); root can
//! still rewrite both, which the design accepts (section 4.10).

use battalion_host::store;
use battalion_services_api::canonical::{chain_hash, sha256_hex};
use battalion_services_api::command::{Device, Role};
use battalion_services_api::ids::valid_token;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::io;
use std::path::Path;

pub const DEVICES_FILE: &str = "devices.json";
pub const DEVICES_SCHEMA: u32 = 1;
/// A device name: 1 to 64 characters, no control characters.
pub const MAX_NAME: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSet {
    pub schema: u32,
    pub version: u64,
    pub devices: Vec<Device>,
    #[serde(default)]
    pub prev_set_hash: String,
    #[serde(default)]
    pub set_hash: String,
}

impl Default for DeviceSet {
    fn default() -> Self {
        DeviceSet { schema: DEVICES_SCHEMA, version: 0, devices: Vec::new(), prev_set_hash: String::new(), set_hash: String::new() }
    }
}

impl DeviceSet {
    /// Reads `<dir>/devices.json`. Absent: the empty, unpaired set. A file whose `setHash` does not hold is refused
    /// (`InvalidData`): the manager does not start on a hand-edited set; `recover` is the way out.
    pub fn load(dir: &Path) -> io::Result<DeviceSet> {
        let Some(set) = store::read_json::<DeviceSet>(&dir.join(DEVICES_FILE))? else {
            return Ok(DeviceSet::default());
        };
        if set.version > 0 && set.set_hash != set.compute_hash(&set.prev_set_hash) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "devices.json: setHash does not hold"));
        }
        Ok(set)
    }

    /// Reads the set without the hash check (`recover` only).
    pub fn load_unchecked(dir: &Path) -> io::Result<DeviceSet> {
        Ok(store::read_json::<DeviceSet>(&dir.join(DEVICES_FILE))?.unwrap_or_default())
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        store::write_json(&dir.join(DEVICES_FILE), self)
    }

    fn compute_hash(&self, prev: &str) -> String {
        chain_hash(prev, &json!({"version": self.version, "devices": self.devices}))
    }

    /// The next version of the set with `devices`: version + 1, hash chained onto the current `setHash`.
    pub fn next(&self, devices: Vec<Device>) -> DeviceSet {
        let mut n = DeviceSet { schema: DEVICES_SCHEMA, version: self.version + 1, devices, prev_set_hash: self.set_hash.clone(), set_hash: String::new() };
        n.set_hash = n.compute_hash(&n.prev_set_hash);
        n
    }

    pub fn paired(&self) -> bool {
        !self.devices.is_empty()
    }

    pub fn get(&self, id: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.id == id)
    }

    pub fn admins(&self) -> usize {
        self.devices.iter().filter(|d| d.role == Role::Admin).count()
    }
}

/// A key line a manager accepts: a minisign ed25519 public key (the REMOTE-APPROVE-1 `valid_key` rule).
pub fn valid_key(key: &str) -> bool {
    key.len() <= 128 && minisign_verify::PublicKey::from_base64(key.trim()).is_ok()
}

/// A device name: 1 to [`MAX_NAME`] characters, no control characters.
pub fn valid_name(name: &str) -> bool {
    let n = name.chars().count();
    (1..=MAX_NAME).contains(&n) && !name.chars().any(char::is_control)
}

/// A device id: the token rule (1 to 64 of `[A-Za-z0-9_.:-]`).
pub fn valid_device_id(id: &str) -> bool {
    valid_token(id)
}

/// The fingerprint of a public key line, as `devices.list` shows it and `devices.rotate` signs it:
/// lower-case hex sha256 of the trimmed key line.
pub fn key_fingerprint(key: &str) -> String {
    sha256_hex(key.trim().as_bytes())
}

/// Checks a minisign signature (the `.minisig` text) of `message` by `key`. Prehashed (`ED`) only, as `DeviceKey::sign`
/// makes them.
pub fn signature_holds(key: &str, message: &str, signature: &str) -> bool {
    let Ok(pk) = minisign_verify::PublicKey::from_base64(key.trim()) else {
        return false;
    };
    let Ok(sig) = minisign_verify::Signature::decode(signature) else {
        return false;
    };
    pk.verify(message.as_bytes(), &sig, false).is_ok()
}
