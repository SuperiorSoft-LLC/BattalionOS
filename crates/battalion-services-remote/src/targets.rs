// SPDX-License-Identifier: MPL-2.0
//! `<home>/services/targets.json` (CLOUD-MANAGER.md 3.3): the servers this device added. This PC is not listed here.

use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};

/// One server, as saved. Field names are the design's (`targets.json`, section 3.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedTarget {
    pub id: String,
    pub label: String,
    /// `ssh` (an existing server) or `droplet` (phase D).
    pub kind: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    /// `key` (the device SSH key from the vault) or `ws-cert` (a 1-hour WebServices certificate for that key).
    pub auth: String,
    /// The vault key that logs in (`ssh-device`).
    #[serde(default)]
    pub ssh_key_ref: String,
    /// The pinned host key, `SHA256:...`.
    pub host_key_pin: String,
    #[serde(default)]
    pub manager_instance_id: String,
    /// This device's id in the manager's device set.
    #[serde(default)]
    pub device_id: String,
}

/// The file.
pub struct Targets {
    path: PathBuf,
}

impl Targets {
    pub fn in_home(home: &Path) -> Targets {
        Targets { path: home.join("services").join("targets.json") }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Every saved server. A missing file is an empty list; entries that do not read are skipped.
    pub fn all(&self) -> io::Result<Vec<SavedTarget>> {
        let v: Option<Vec<serde_json::Value>> = battalion_host::store::read_json(&self.path)?;
        Ok(v.unwrap_or_default().into_iter().filter_map(|t| serde_json::from_value(t).ok()).collect())
    }

    pub fn get(&self, id: &str) -> io::Result<Option<SavedTarget>> {
        Ok(self.all()?.into_iter().find(|t| t.id == id))
    }

    /// Add or replace (by id) one server. Entries this build cannot read are kept as they are.
    pub fn put(&self, t: &SavedTarget) -> io::Result<()> {
        let mut raw: Vec<serde_json::Value> = battalion_host::store::read_json(&self.path)?.unwrap_or_default();
        raw.retain(|v| v.get("id").and_then(|i| i.as_str()) != Some(t.id.as_str()));
        raw.push(serde_json::to_value(t).map_err(io::Error::other)?);
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        battalion_host::store::write_json(&self.path, &raw)
    }

    /// Forget one server. True when it was there.
    pub fn remove(&self, id: &str) -> io::Result<bool> {
        let mut raw: Vec<serde_json::Value> = battalion_host::store::read_json(&self.path)?.unwrap_or_default();
        let before = raw.len();
        raw.retain(|v| v.get("id").and_then(|i| i.as_str()) != Some(id));
        if raw.len() == before {
            return Ok(false);
        }
        battalion_host::store::write_json(&self.path, &raw)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: &str) -> SavedTarget {
        SavedTarget {
            id: id.into(),
            label: "Lab".into(),
            kind: "ssh".into(),
            host: "192.0.2.1".into(),
            port: 22,
            user: "bos".into(),
            auth: "key".into(),
            ssh_key_ref: "ssh-device".into(),
            host_key_pin: "SHA256:x".into(),
            manager_instance_id: "i".into(),
            device_id: "dev-1".into(),
        }
    }

    #[test]
    fn put_replaces_by_id_and_keeps_unknown_entries() {
        let dir = tempfile::tempdir().unwrap();
        let s = Targets::in_home(dir.path());
        assert!(s.all().unwrap().is_empty());
        std::fs::create_dir_all(dir.path().join("services")).unwrap();
        std::fs::write(s.path(), r#"[{"id":"future","kind":"satellite"}]"#).unwrap();
        s.put(&t("a")).unwrap();
        let mut b = t("a");
        b.label = "Renamed".into();
        s.put(&b).unwrap();
        assert_eq!(s.all().unwrap(), vec![b]);
        assert!(std::fs::read_to_string(s.path()).unwrap().contains("satellite"), "an entry this build cannot read is kept");
        assert!(s.remove("a").unwrap());
        assert!(!s.remove("a").unwrap());
    }
}
