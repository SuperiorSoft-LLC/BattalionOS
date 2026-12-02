// SPDX-License-Identifier: MPL-2.0
//! The `/state` volume (design section 3.2), as far as the headless binary itself needs it: `manager.json` (made once,
//! with a fresh `instanceId`), the serving lock, and a lenient read of `devices.json` for `hello`.
//!
//! `manager.json` has the exact shape of the engine's `battalion_services::state::ManagerFile` (CM-A2): `{schema,
//! instanceId, settings}`, unknown settings kept. When the engine crate lands, [`StateDir::open`] hands the same root to
//! its `StateStore` and this module keeps only the serving lock and the settings read.
//!
//! `devices.json` and `pairing.json` belong to `DeviceSigned` (CM-B3). This module only reads `devices.json` for the
//! `hello` answer, leniently: absent or without devices means `unpaired`.

use battalion_host::{lock::LockError, store, Lock};
use battalion_services_api::command::{Hello, PairingState};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

pub const MANAGER_SCHEMA: u32 = 1;
/// One serving manager per state volume. Not `lock`: that file is the engine's one-writer lock, taken per change, and
/// a lock held for the process lifetime would make every change answer `busy`.
pub const SERVE_LOCK: &str = "serve.lock";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagerFile {
    pub schema: u32,
    pub instance_id: String,
    #[serde(default)]
    pub settings: serde_json::Map<String, Value>,
}

/// The manager's own settings (`manager.json` `settings`). A missing or wrongly typed key takes its default, which is
/// the cheapest choice that works.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// The loopback port (`port`, default `services.managerPort` 18995).
    pub port: u16,
    /// The largest `POST /v1/cmd` body accepted (`limits.maxBodyBytes`).
    pub max_body_bytes: usize,
    /// How long `serve --takeover` waits for the serving lock (`limits.takeoverWaitMs`).
    pub takeover_wait_ms: u64,
    /// How often the accept loop checks for a stop signal (`limits.pollMs`).
    pub poll_ms: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { port: battalion_services_api::names::DEFAULT_MANAGER_PORT, max_body_bytes: 1024 * 1024, takeover_wait_ms: 60_000, poll_ms: 250 }
    }
}

impl Settings {
    pub fn from_map(m: &serde_json::Map<String, Value>) -> Settings {
        let d = Settings::default();
        let limits = m.get("limits").and_then(Value::as_object);
        let lim = |k: &str| limits.and_then(|l| l.get(k)).and_then(Value::as_u64);
        Settings {
            port: m.get("port").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok()).filter(|p| *p != 0).unwrap_or(d.port),
            max_body_bytes: lim("maxBodyBytes").map(|v| v as usize).filter(|v| *v > 0).unwrap_or(d.max_body_bytes),
            takeover_wait_ms: lim("takeoverWaitMs").unwrap_or(d.takeover_wait_ms),
            poll_ms: lim("pollMs").filter(|v| *v > 0).unwrap_or(d.poll_ms),
        }
    }
}

pub struct StateDir {
    root: PathBuf,
    serve_lock: Option<Lock>,
}

/// A random v4 uuid (`instanceId`). Same construction as the engine's `state::new_uuid`.
pub fn new_uuid() -> io::Result<String> {
    let mut b = [0u8; 16];
    getrandom::getrandom(&mut b).map_err(|e| io::Error::other(e.to_string()))?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32]))
}

impl StateDir {
    /// Open (and create) the state root. Sweeps temp files a crashed writer left; makes `manager.json` with a fresh
    /// `instanceId` the first time and never changes it after.
    pub fn open(root: impl Into<PathBuf>) -> io::Result<StateDir> {
        let root = root.into();
        std::fs::create_dir_all(&root)?;
        store::sweep_temp(&root)?;
        let s = StateDir { root, serve_lock: None };
        if s.read_manager()?.is_none() {
            store::write_json(&s.path("manager.json"), &ManagerFile { schema: MANAGER_SCHEMA, instance_id: new_uuid()?, settings: Default::default() })?;
        }
        Ok(s)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn read_manager(&self) -> io::Result<Option<ManagerFile>> {
        store::read_json(&self.path("manager.json"))
    }

    pub fn manager(&self) -> io::Result<ManagerFile> {
        self.read_manager()?.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "manager.json is missing"))
    }

    pub fn settings(&self) -> io::Result<Settings> {
        Ok(Settings::from_map(&self.manager()?.settings))
    }

    /// Take the serving lock: `wait` zero fails at once when another manager serves this volume.
    pub fn hold_serve_lock(&mut self, wait: Duration) -> Result<(), LockError> {
        let lock = if wait.is_zero() { Lock::try_acquire(&self.path(SERVE_LOCK))? } else { Lock::acquire_within(&self.path(SERVE_LOCK), wait)? };
        self.serve_lock = Some(lock);
        Ok(())
    }

    /// The `hello` answer. Nothing secret: the version, the instance id, whether any device is paired, the device-set
    /// version.
    pub fn hello(&self, version: &str) -> io::Result<Hello> {
        let m = self.manager()?;
        // Lenient: CM-B3 owns the file. Unreadable JSON is an error (never "absent"), an unknown shape is unpaired.
        let devices: Option<Value> = store::read_json(&self.path("devices.json"))?;
        let count = devices.as_ref().and_then(|d| d.get("devices")).and_then(Value::as_array).map(Vec::len).unwrap_or(0);
        let set_version = devices.as_ref().and_then(|d| d.get("version")).and_then(Value::as_u64).unwrap_or(0);
        Ok(Hello {
            version: version.to_string(),
            instance_id: m.instance_id,
            pairing: if count > 0 { PairingState::Paired } else { PairingState::Unpaired },
            device_set_version: set_version,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_id_is_made_once() {
        let dir = tempfile::tempdir().unwrap();
        let a = StateDir::open(dir.path()).unwrap().manager().unwrap().instance_id;
        let b = StateDir::open(dir.path()).unwrap().manager().unwrap().instance_id;
        assert_eq!(a, b);
        assert_eq!(a.len(), 36);
        assert_eq!(&a[14..15], "4");
    }

    #[test]
    fn hello_is_unpaired_without_devices_and_paired_with_one() {
        let dir = tempfile::tempdir().unwrap();
        let s = StateDir::open(dir.path()).unwrap();
        let h = s.hello("0.1.0").unwrap();
        assert_eq!(h.pairing, PairingState::Unpaired);
        assert_eq!(h.device_set_version, 0);
        std::fs::write(dir.path().join("devices.json"), r#"{"schema":1,"version":3,"devices":[{"id":"d1"}]}"#).unwrap();
        let h = s.hello("0.1.0").unwrap();
        assert_eq!(h.pairing, PairingState::Paired);
        assert_eq!(h.device_set_version, 3);
    }

    #[test]
    fn unreadable_devices_file_is_an_error_not_unpaired() {
        let dir = tempfile::tempdir().unwrap();
        let s = StateDir::open(dir.path()).unwrap();
        std::fs::write(dir.path().join("devices.json"), "{not json").unwrap();
        assert!(s.hello("0.1.0").is_err());
    }

    #[test]
    fn settings_default_and_override() {
        assert_eq!(Settings::from_map(&Default::default()), Settings::default());
        let m: serde_json::Map<String, Value> = serde_json::from_str(r#"{"port":19001,"limits":{"maxBodyBytes":10,"pollMs":0}}"#).unwrap();
        let s = Settings::from_map(&m);
        assert_eq!(s.port, 19001);
        assert_eq!(s.max_body_bytes, 10);
        assert_eq!(s.poll_ms, Settings::default().poll_ms);
    }

    #[test]
    fn a_second_server_on_one_volume_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = StateDir::open(dir.path()).unwrap();
        a.hold_serve_lock(Duration::ZERO).unwrap();
        let mut b = StateDir::open(dir.path()).unwrap();
        assert!(matches!(b.hold_serve_lock(Duration::ZERO), Err(LockError::Busy)));
        drop(a);
        b.hold_serve_lock(Duration::ZERO).unwrap();
    }
}
