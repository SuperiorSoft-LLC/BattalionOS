// SPDX-License-Identifier: MPL-2.0
//! PCREPO-2: the one-time pair code and the paired devices. Formats copy the first app's runner link: the code is 16 symbols
//! of Crockford-style base32 (80 bits, shown `XXXX-XXXX-XXXX-XXXX`), a device secret is 32 lower-case symbols (160 bits),
//! and only `sha256(secret)` is stored, so a copy of `devices.json` is not a credential. CRYPTO-TAG-1: each device names
//! the hash of its `hash` in `alg` (`sha256`); a device with no `alg` (every file before the tag) is SHA-256, and an
//! unknown `alg` never authenticates.
//!
//! The code lives `pcRepo.pairCodeTtlMs` and is spent by the first attempt, right or wrong. Attempts are also limited per
//! minute for all devices together (`pcRepo.pairAttemptsPerMinute`).
//!
//! PAIR-1: the code and the secret rules moved to [`crate::pairing`], shared with pairing two computers; the devices stay here.

use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};

// PAIR-1: the code, the secret format and the hashing are shared with OS-to-OS pairing (`crate::pairing`); re-exported here so
// every phone call site is unchanged.
pub use crate::pairing::{PairCodes, PairError, HASH_ALG_SHA256};
pub(crate) use crate::pairing::same;
#[cfg(test)]
use crate::pairing::{hex, sha256};
use crate::pairing::{new_id, new_secret, secret_matches, secret_shaped};

pub const DEVICES_FILE: &str = "devices.json";
/// SYNC-LIVE-1: the longest client string kept per device.
pub const CLIENT_MAX: usize = 160;
/// How stale `lastSeen` on disk may get before a request writes it again.
const LAST_SEEN_WRITE_MS: u64 = 60_000;

/// One paired device as stored (the hash only).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: String,
    pub name: String,
    pub hash: String,
    /// CRYPTO-TAG-1: the hash `hash` was made with; absent = `sha256` (files written before the tag).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alg: Option<String>,
    pub paired_at: u64,
    #[serde(default)]
    pub last_seen: Option<u64>,
    /// REMOTE-APPROVE-1: "Approve installs from this phone". OS-APPROVE-REMOTE-1 (PM decision 12-08): on by default, also for
    /// a phone paired before, unless the owner set it ([`Device::approve_installs_set`]); read it through [`Device::gate`].
    #[serde(default)]
    pub approve_installs: bool,
    /// OS-APPROVE-REMOTE-1: the owner set the install switch (on or off) in Settings > Your phone; until then it is on. A file
    /// written before this has no such field, so an already-paired phone gets install approvals with no re-pairing.
    #[serde(default)]
    pub approve_installs_set: bool,
    /// REMOTE-APPROVE-1: the phone's own OS device key (minisign public line), registered once per pairing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approve_key: Option<String>,
    /// SYNC-LIVE-1: what the phone last called itself (its `User-Agent`, or `X-Battalion-Client`), so a PC can tell an old
    /// phone build from a new one. Cut to [`CLIENT_MAX`] characters; absent until the phone's first request after this build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    /// OS-APPROVE-REMOTE-1: "Approve app requests from this phone" (an agent's app actions, Services plans, capability grants).
    /// On by default, also for a phone paired before this existed (no re-pairing): it is the owner's own paired phone, and
    /// every answer is still signed by the phone's key. Settings > Your phone turns it off.
    #[serde(default = "default_true")]
    pub approve_requests: bool,
}

fn default_true() -> bool {
    true
}

impl Device {
    /// OS-APPROVE-REMOTE-1: the device's switch for `gate`.
    /// PM decision, owner intent 12-08 (AUDIT-FIX-1, CODE-AUDIT-1 finding 2): kept on purpose: a phone paired before the switch existed (no
    /// `approve_installs_set`) approves installs too; this is the intended default, not a missed opt-in.
    pub fn gate(&self, gate: super::approvals::Gate) -> bool {
        match gate {
            super::approvals::Gate::Installs => self.approve_installs || !self.approve_installs_set,
            super::approvals::Gate::Requests => self.approve_requests,
        }
    }
}

/// What the device list shows (no hash).
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    pub paired_at: u64,
    pub last_seen: Option<u64>,
    /// REMOTE-APPROVE-1: "Approve installs from this phone" (the effective value: on unless the owner turned it off).
    pub approve_installs: bool,
    /// REMOTE-APPROVE-1: the phone registered its key (it can sign answers).
    pub has_key: bool,
    /// OS-APPROVE-REMOTE-1: "Approve app requests from this phone".
    pub approve_requests: bool,
    /// SYNC-LIVE-1: the client string the phone last sent (its OS version).
    pub client: Option<String>,
}

/// REMOTE-APPROVE-1: a key registration the PC refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyError {
    NoDevice,
    Invalid,
    /// Another key is registered for this pairing (pair again to change it).
    Different,
}

#[derive(Serialize, Deserialize, Default)]
struct DevicesFile {
    schema: u32,
    devices: Vec<Device>,
}

/// `<dir>/devices.json`, kept in memory and written on every change.
pub struct Devices {
    path: PathBuf,
    list: Vec<Device>,
    /// `lastSeen` as last written, per device id.
    written: std::collections::HashMap<String, u64>,
}

/// A device name: 1 to 64 characters, no control characters.
pub fn clean_name(name: &str) -> String {
    crate::pairing::clean_name_or(name, "Phone")
}

impl Devices {
    pub fn load(dir: &Path) -> Devices {
        let path = dir.join(DEVICES_FILE);
        let list = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<DevicesFile>(&b).ok()).map(|f| f.devices).unwrap_or_default();
        let written = list.iter().map(|d| (d.id.clone(), d.last_seen.unwrap_or(0))).collect();
        Devices { path, list, written }
    }

    fn save(&mut self) -> io::Result<()> {
        let f = DevicesFile { schema: 1, devices: self.list.clone() };
        crate::store::write_atomic(&self.path, (serde_json::to_string_pretty(&f).unwrap() + "\n").as_bytes())?;
        self.written = self.list.iter().map(|d| (d.id.clone(), d.last_seen.unwrap_or(0))).collect();
        Ok(())
    }

    /// A new device; returns `(deviceId, secret)`. The secret is not kept.
    pub fn add(&mut self, name: &str, now: u64) -> io::Result<(String, String)> {
        let mut id = new_id('d');
        while self.list.iter().any(|d| d.id == id) {
            id = new_id('d');
        }
        let (secret, hash) = new_secret();
        // PM decision, owner intent 12-08 (AUDIT-FIX-1, CODE-AUDIT-1 finding 2): kept on purpose: a newly paired phone approves installs and
        // app requests by default (the person turns either off per phone in Settings).
        self.list.push(Device { id: id.clone(), name: clean_name(name), hash, alg: Some(HASH_ALG_SHA256.into()), paired_at: now, last_seen: None, approve_installs: true, approve_installs_set: false, approve_key: None, client: None, approve_requests: true });
        self.save()?;
        Ok((id, secret))
    }

    /// The device a bearer (`<deviceId>.<secret>`) names, when the secret is right. Marks it seen.
    pub fn authenticate(&mut self, bearer: &str, now: u64) -> Option<String> {
        let (id, secret) = bearer.trim().split_once('.')?;
        if !secret_shaped(secret) {
            return None;
        }
        let d = self.list.iter_mut().find(|d| d.id == id)?;
        if !secret_matches(secret, &d.hash, d.alg.as_deref()) {
            return None;
        }
        d.last_seen = Some(now);
        let id = d.id.clone();
        if now >= self.written.get(&id).copied().unwrap_or(0) + LAST_SEEN_WRITE_MS {
            let _ = self.save();
        }
        Some(id)
    }

    /// SYNC-LIVE-1: remember the client string a device sent; writes only when it changed.
    pub fn note_client(&mut self, id: &str, client: &str) {
        let c: String = client.chars().filter(|c| !c.is_control()).take(CLIENT_MAX).collect();
        if c.is_empty() {
            return;
        }
        if let Some(d) = self.list.iter_mut().find(|d| d.id == id) {
            if d.client.as_deref() != Some(c.as_str()) {
                d.client = Some(c);
                let _ = self.save();
            }
        }
    }

    pub fn contains(&self, id: &str) -> bool {
        self.list.iter().any(|d| d.id == id)
    }

    pub fn views(&self) -> Vec<DeviceView> {
        self.list.iter().map(|d| DeviceView { id: d.id.clone(), name: d.name.clone(), paired_at: d.paired_at, last_seen: d.last_seen, approve_installs: d.gate(super::approvals::Gate::Installs), has_key: d.approve_key.is_some(), approve_requests: d.approve_requests, client: d.client.clone() }).collect()
    }

    pub fn get(&self, id: &str) -> Option<&Device> {
        self.list.iter().find(|d| d.id == id)
    }

    /// REMOTE-APPROVE-1: the switch of one device; `false` = no such device.
    pub fn set_approve(&mut self, id: &str, on: bool) -> io::Result<bool> {
        self.set_gate(id, super::approvals::Gate::Installs, on)
    }

    /// OS-APPROVE-REMOTE-1: one of the device's approval switches; `false` = no such device.
    pub fn set_gate(&mut self, id: &str, gate: super::approvals::Gate, on: bool) -> io::Result<bool> {
        let Some(d) = self.list.iter_mut().find(|d| d.id == id) else { return Ok(false) };
        match gate {
            super::approvals::Gate::Installs => {
                d.approve_installs = on;
                d.approve_installs_set = true;
            }
            super::approvals::Gate::Requests => d.approve_requests = on,
        }
        self.save()?;
        Ok(true)
    }

    /// REMOTE-APPROVE-1: registers the phone's key. The same key again is fine; another key is refused (pair again).
    pub fn set_key(&mut self, id: &str, key: &str) -> Result<(), KeyError> {
        let key = key.trim();
        if !super::approvals::valid_key(key) {
            return Err(KeyError::Invalid);
        }
        let d = self.list.iter_mut().find(|d| d.id == id).ok_or(KeyError::NoDevice)?;
        match &d.approve_key {
            Some(k) if k == key => return Ok(()),
            Some(_) => return Err(KeyError::Different),
            None => d.approve_key = Some(key.to_string()),
        }
        self.save().map_err(|_| KeyError::NoDevice)
    }

    /// REMOTE-APPROVE-1: the devices whose install switch is on.
    pub fn approvers(&self) -> Vec<String> {
        self.approvers_of(super::approvals::Gate::Installs)
    }

    /// OS-APPROVE-REMOTE-1: the devices whose switch for `gate` is on.
    pub fn approvers_of(&self, gate: super::approvals::Gate) -> Vec<String> {
        self.list.iter().filter(|d| d.gate(gate)).map(|d| d.id.clone()).collect()
    }

    /// `true` when the device was there.
    pub fn remove(&mut self, id: &str) -> io::Result<bool> {
        let before = self.list.len();
        self.list.retain(|d| d.id != id);
        if self.list.len() == before {
            return Ok(false);
        }
        self.save()?;
        Ok(true)
    }

    pub fn clear(&mut self) -> io::Result<()> {
        self.list.clear();
        self.save()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_single_use_even_when_the_attempt_is_wrong() {
        let mut c = PairCodes::new(60_000, 10);
        let (code, exp) = c.issue(0);
        assert_eq!((code.len(), exp), (19, 60_000));
        assert_eq!(c.redeem(&code.to_lowercase().replace('-', " "), 1), Ok(()));
        assert_eq!(c.redeem(&code, 2), Err(PairError::NoLiveCode));
        let (code, _) = c.issue(3);
        assert_eq!(c.redeem("WRONG-CODE", 4), Err(PairError::Wrong));
        assert_eq!(c.redeem(&code, 5), Err(PairError::NoLiveCode));
    }

    #[test]
    fn a_code_expires_and_attempts_are_limited_per_minute() {
        let mut c = PairCodes::new(10, 2);
        let (code, _) = c.issue(0);
        assert_eq!(c.live_until(5), Some(10));
        assert_eq!(c.redeem(&code, 10), Err(PairError::Expired));
        let (code, _) = c.issue(20);
        let _ = c.redeem("x", 21);
        assert_eq!(c.redeem(&code, 22), Err(PairError::TooMany));
        // A minute later the window has room again.
        let (code, _) = c.issue(60_995);
        assert_eq!(c.redeem(&code, 61_000), Ok(()));
    }

    #[test]
    fn devices_keep_only_the_hash_and_revoke_refuses_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = Devices::load(dir.path());
        let (id, secret) = d.add("Pixel\n8", 1).unwrap();
        let text = std::fs::read_to_string(dir.path().join(DEVICES_FILE)).unwrap();
        assert!(!text.contains(&secret) && text.contains(&hex(&sha256(&secret))));
        assert_eq!(d.views()[0].name, "Pixel8");
        assert_eq!(d.authenticate(&format!("{id}.{secret}"), 2).as_deref(), Some(id.as_str()));
        assert!(d.authenticate(&format!("{id}.{}", "0".repeat(32)), 2).is_none());
        assert!(d.authenticate(&secret, 2).is_none());
        assert!(d.authenticate("", 2).is_none());
        let mut again = Devices::load(dir.path());
        assert!(again.authenticate(&format!("{id}.{secret}"), 3).is_some());
        assert!(again.remove(&id).unwrap());
        assert!(again.authenticate(&format!("{id}.{secret}"), 4).is_none());
        assert!(!again.remove(&id).unwrap());
    }

    /// CRYPTO-TAG-1: a new device is written with `alg`; a file from before the tag (no `alg`) still authenticates as
    /// SHA-256; an unknown `alg` never does.
    /// OS-APPROVE-REMOTE-1: a phone paired before (a devices.json with `approveInstalls: false` and no newer fields) gets every
    /// approval kind with no re-pairing; the owner's own off is kept.
    #[test]
    fn an_already_paired_phone_gets_every_approval_kind_and_the_owners_off_is_kept() {
        use super::super::approvals::Gate;
        let dir = tempfile::tempdir().unwrap();
        let old = serde_json::json!({"schema":1,"devices":[{"id":"d1","name":"Pixel","hash":"00","pairedAt":1,"approveInstalls":false}]});
        std::fs::write(dir.path().join("devices.json"), old.to_string()).unwrap();
        let mut d = Devices::load(dir.path());
        assert_eq!(d.list.len(), 1, "the old file loads");
        assert!(d.get("d1").unwrap().gate(Gate::Installs) && d.get("d1").unwrap().gate(Gate::Requests));
        assert_eq!(d.approvers_of(Gate::Installs), vec!["d1".to_string()]);
        assert!(d.views()[0].approve_installs && d.views()[0].approve_requests);
        assert!(d.set_gate("d1", Gate::Installs, false).unwrap());
        assert!(d.set_gate("d1", Gate::Requests, false).unwrap());
        let d = Devices::load(dir.path());
        assert!(!d.get("d1").unwrap().gate(Gate::Installs) && !d.get("d1").unwrap().gate(Gate::Requests), "the owner's off survives a restart");
        assert!(d.approvers_of(Gate::Installs).is_empty());
        let dir2 = tempfile::tempdir().unwrap();
        let mut fresh = Devices::load(dir2.path());
        let (id, _) = fresh.add("Tablet", 1).unwrap();
        assert!(fresh.get(&id).unwrap().gate(Gate::Installs) && fresh.get(&id).unwrap().gate(Gate::Requests), "a new pairing gets every kind");
    }

    #[test]
    fn device_hash_alg_is_written_and_absent_means_sha256() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = Devices::load(dir.path());
        let (id, secret) = d.add("Pixel", 1).unwrap();
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.path().join(DEVICES_FILE)).unwrap()).unwrap();
        assert_eq!(v["devices"][0]["alg"], "sha256");
        let hash = hex(&sha256(&secret));
        let old = serde_json::json!({"schema": 1, "devices": [{"id": id, "name": "Pixel", "hash": hash, "pairedAt": 1}]});
        std::fs::write(dir.path().join(DEVICES_FILE), old.to_string()).unwrap();
        let mut d = Devices::load(dir.path());
        assert_eq!(d.get(&id).unwrap().alg, None);
        assert_eq!(d.authenticate(&format!("{id}.{secret}"), 2).as_deref(), Some(id.as_str()));
        let future = serde_json::json!({"schema": 1, "devices": [{"id": id, "name": "Pixel", "hash": hash, "alg": "sha3-512", "pairedAt": 1}]});
        std::fs::write(dir.path().join(DEVICES_FILE), future.to_string()).unwrap();
        assert!(Devices::load(dir.path()).authenticate(&format!("{id}.{secret}"), 3).is_none());
    }
}
