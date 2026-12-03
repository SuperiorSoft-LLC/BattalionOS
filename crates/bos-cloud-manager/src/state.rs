// SPDX-License-Identifier: MPL-2.0
//! The `/state` volume (design section 3.2), as far as the headless binary itself needs it: `manager.json` (made once,
//! with a fresh `instanceId`), its settings, and the serving lock.
//!
//! `manager.json` has the exact shape of the engine's `battalion_services::state::ManagerFile` (CM-A2): `{schema,
//! instanceId, settings}`, unknown settings kept. When the engine crate lands, [`StateDir::open`] hands the same root to
//! its `StateStore` and this module keeps only the serving lock and the settings read.
//!
//! `devices.json`, `pairing.json`, `nonces.json` and `audit.jsonl` belong to `DeviceSigned` (CM-B3).

use battalion_host::{lock::LockError, store, Lock};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

pub const MANAGER_SCHEMA: u32 = 1;
/// One serving manager per state volume. Not `lock`: that file is the engine's one-writer lock, taken per change, and
/// a lock held for the process lifetime would make every change answer `busy`.
pub const SERVE_LOCK: &str = "serve.lock";
/// `settings.controlPublicKey`: the pinned WebServices control key.
pub const CONTROL_KEY: &str = "controlPublicKey";

#[derive(Debug)]
pub enum PinError {
    /// Another key is pinned (the pinned one is kept).
    Pinned(String),
    Io(io::Error),
}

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
    /// The loopback port (`port`, default `services.managerPort` 18995); `--listen` wins.
    pub port: u16,
    /// The largest `POST /v1/cmd` body accepted (`limits.maxBodyBytes`).
    pub max_body_bytes: usize,
    /// CM-SEC4 M1: the longest one socket read may block (`limits.readTimeoutMs`); also the write timeout. Set on each
    /// accepted socket, never on the listener (on Linux that would also time out `accept()`). A client that stops
    /// sending is answered 408 by its own connection thread and never reaches the serving loop.
    pub read_timeout_ms: u64,
    /// CM-SEC4 M1: the whole body of one request must arrive within this (`limits.requestDeadlineMs`), so a client
    /// that drips one byte per read timeout is cut off too.
    pub request_deadline_ms: u64,
    /// The largest request line plus headers (`limits.maxHeaderBytes`).
    pub max_header_bytes: usize,
    /// Connections being read or waiting for their answer at once (`limits.maxConnections`); one over it is closed.
    pub max_connections: usize,
    /// How long `serve --takeover` waits for the serving lock (`limits.takeoverWaitMs`).
    pub takeover_wait_ms: u64,
    /// How often the accept loop checks for a stop signal (`limits.pollMs`); also the takeover's poll.
    pub poll_ms: u64,
    /// How long a new manager has to commit a takeover before the watchdog rolls back (`limits.takeoverWindowMs`).
    pub takeover_window_ms: u64,
    /// How long a takeover transition waits for `takeover.lock` (`limits.takeoverLockMs`).
    pub takeover_lock_ms: u64,
    /// The minisign public key manager releases must be signed with (`managerReleaseKey`); none: no self-update.
    pub release_key: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { port: battalion_services_api::names::DEFAULT_MANAGER_PORT, max_body_bytes: 1024 * 1024, read_timeout_ms: 5_000, request_deadline_ms: 10_000, max_header_bytes: 16 * 1024, max_connections: 32, takeover_wait_ms: 60_000, poll_ms: 250, takeover_window_ms: 60_000, takeover_lock_ms: 30_000, release_key: None }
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
            read_timeout_ms: lim("readTimeoutMs").filter(|v| *v > 0).unwrap_or(d.read_timeout_ms),
            request_deadline_ms: lim("requestDeadlineMs").filter(|v| *v > 0).unwrap_or(d.request_deadline_ms),
            max_header_bytes: lim("maxHeaderBytes").map(|v| v as usize).filter(|v| *v > 0).unwrap_or(d.max_header_bytes),
            max_connections: lim("maxConnections").map(|v| v as usize).filter(|v| *v > 0).unwrap_or(d.max_connections),
            takeover_wait_ms: lim("takeoverWaitMs").unwrap_or(d.takeover_wait_ms),
            poll_ms: lim("pollMs").filter(|v| *v > 0).unwrap_or(d.poll_ms),
            takeover_window_ms: lim("takeoverWindowMs").filter(|v| *v > 0).unwrap_or(d.takeover_window_ms),
            takeover_lock_ms: lim("takeoverLockMs").filter(|v| *v > 0).unwrap_or(d.takeover_lock_ms),
            release_key: m.get(crate::release::RELEASE_KEY).and_then(Value::as_str).map(|k| k.trim().to_string()).filter(|k| !k.is_empty()),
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

/// `store::sweep_temp`, skipping temp files whose name starts with `keep`.
pub fn sweep_except(dir: &std::path::Path, keep: &str) -> io::Result<usize> {
    let mut n = 0;
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let name = e.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') && name.ends_with(".tmp") && !name.starts_with(keep) && std::fs::remove_file(e.path()).is_ok() {
            n += 1;
        }
    }
    Ok(n)
}

/// The settings of a state root without opening it (the watchdog: it never writes `manager.json`).
pub fn read_settings(root: &std::path::Path) -> io::Result<Settings> {
    let m: Option<ManagerFile> = store::read_json(&root.join("manager.json"))?;
    Ok(m.map(|m| Settings::from_map(&m.settings)).unwrap_or_default())
}

impl StateDir {
    /// Open (and create) the state root; makes `manager.json` with a fresh `instanceId` the first time and never
    /// changes it after. Temp files a crashed writer left are swept by [`StateDir::sweep`] once the serving lock is
    /// held: before that another manager (the one being taken over) may be writing.
    pub fn open(root: impl Into<PathBuf>) -> io::Result<StateDir> {
        let root = root.into();
        std::fs::create_dir_all(&root)?;
        let s = StateDir { root, serve_lock: None };
        if s.read_manager()?.is_none() {
            store::write_json(&s.path("manager.json"), &ManagerFile { schema: MANAGER_SCHEMA, instance_id: new_uuid()?, settings: Default::default() })?;
        }
        Ok(s)
    }

    /// Remove temp files a crashed writer left. Call it holding the serving lock. The takeover record's temp files
    /// are left alone: the watchdog writes that record from another container (under `takeover.lock`), and the
    /// takeover sweeps its own under that lock.
    pub fn sweep(&self) -> io::Result<usize> {
        sweep_except(&self.root, ".takeover.")
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// The state root (the engine's `StateStore` opens the same folder).
    pub fn root(&self) -> &std::path::Path {
        &self.root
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

    /// Pin the WebServices control key (`settings.controlPublicKey`). The first key is kept; a different one later is
    /// refused unless `replace` (the host-shell `serve --new-control-key`). Returns the key now pinned.
    pub fn pin_control_key(&self, key: &str, replace: bool) -> Result<String, PinError> {
        let mut m = self.manager().map_err(PinError::Io)?;
        let key = key.trim();
        match m.settings.get(CONTROL_KEY).and_then(Value::as_str) {
            Some(pinned) if pinned == key => return Ok(pinned.to_string()),
            Some(pinned) if !replace => return Err(PinError::Pinned(pinned.to_string())),
            _ => {}
        }
        m.settings.insert(CONTROL_KEY.into(), Value::String(key.into()));
        store::write_json(&self.path("manager.json"), &m).map_err(PinError::Io)?;
        Ok(key.to_string())
    }

    /// CM-A7b `settings.set`: store one validated setting (`None` removes it, so it takes its default). Keys outside
    /// `battalion_services_api::settings::SETTABLE` never reach here: the caller validated them.
    pub fn set_setting(&self, key: &str, value: Option<Value>) -> io::Result<()> {
        let mut m = self.manager()?;
        battalion_services_api::settings::apply(&mut m.settings, key, value);
        store::write_json(&self.path("manager.json"), &m)
    }

    /// The pinned control key, if any.
    pub fn control_key(&self) -> io::Result<Option<String>> {
        Ok(self.manager()?.settings.get(CONTROL_KEY).and_then(Value::as_str).map(str::to_string))
    }

    /// Keep the dial-home endpoint from `--config` (`settings.dialHome {apiUrl, serverId}`; phase D uses it). Never the
    /// bootstrap token: that stays in memory. Written only when it changed.
    pub fn set_dial_home(&self, api_url: Option<&str>, server_id: Option<&str>) -> io::Result<()> {
        if api_url.is_none() && server_id.is_none() {
            return Ok(());
        }
        let mut m = self.manager()?;
        let mut dh = serde_json::Map::new();
        if let Some(u) = api_url {
            dh.insert("apiUrl".into(), Value::String(u.into()));
        }
        if let Some(s) = server_id {
            dh.insert("serverId".into(), Value::String(s.into()));
        }
        let dh = Value::Object(dh);
        if m.settings.get("dialHome") == Some(&dh) {
            return Ok(());
        }
        m.settings.insert("dialHome".into(), dh);
        store::write_json(&self.path("manager.json"), &m)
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
    fn dial_home_is_kept_without_the_token_and_settings_survive() {
        let dir = tempfile::tempdir().unwrap();
        let s = StateDir::open(dir.path()).unwrap();
        let id = s.manager().unwrap().instance_id;
        s.set_dial_home(Some("https://api.example.com"), Some("srv-1")).unwrap();
        let m = s.manager().unwrap();
        assert_eq!(m.instance_id, id);
        assert_eq!(m.settings["dialHome"]["serverId"], "srv-1");
        let raw = std::fs::read_to_string(dir.path().join("manager.json")).unwrap();
        assert!(!raw.contains("bootstrap"));
    }

    #[test]
    fn a_pinned_control_key_is_never_overwritten_without_intent() {
        let dir = tempfile::tempdir().unwrap();
        let s = StateDir::open(dir.path()).unwrap();
        assert_eq!(s.control_key().unwrap(), None);
        assert_eq!(s.pin_control_key("RWQfirst", false).unwrap(), "RWQfirst");
        assert_eq!(s.pin_control_key("RWQfirst", false).unwrap(), "RWQfirst");
        assert!(matches!(s.pin_control_key("RWQother", false), Err(PinError::Pinned(k)) if k == "RWQfirst"));
        assert_eq!(s.control_key().unwrap().as_deref(), Some("RWQfirst"));
        assert_eq!(s.pin_control_key("RWQother", true).unwrap(), "RWQother");
        assert_eq!(StateDir::open(dir.path()).unwrap().control_key().unwrap().as_deref(), Some("RWQother"));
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
