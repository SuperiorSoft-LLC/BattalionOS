// SPDX-License-Identifier: MPL-2.0
//! PUSH-1: the notices this PC holds for its paired phones (design: push-1 DESIGN.md).
//!
//! ```text
//! <home>/pc-repo/notices.json      {"schema": 1, "next": n, "devices": {"<deviceId>": [notice, ..]}}
//! <home>/pc-repo/catalog-seen.json {"<appId>": {"name": .., "versions": {"<channel>": "<version>"}}}
//! GET  /v1/notices                 -> {"notices": [..]} (this device's, oldest first)
//! POST /v1/notices/ack {"ids": []} -> {"acked": n}
//! ```
//!
//! Each paired device has its own copy of every notice, so one phone's ack never takes another's. A repeat with the same
//! `tag` replaces the pending one. Each device keeps at most `pcRepo.noticesPerDevice` notices (the oldest go first), and
//! a notice older than `pcRepo.noticeTtlMs` is dropped unread.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

pub const NOTICES_FILE: &str = "notices.json";
pub const SEEN_FILE: &str = "catalog-seen.json";

/// The kinds of notices (the phone may group or route by kind).
pub const KIND_TEST: &str = "test";
pub const KIND_NEW_APP: &str = "pc.newApp";
pub const KIND_APP: &str = "app";

/// A notice to queue: the caller's part (the id and time are added by the queue).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewNotice {
    pub kind: String,
    pub title: String,
    pub text: String,
    /// Same tag = the pending one is replaced (and the phone replaces the shown one).
    pub tag: Option<String>,
    /// What a tap opens on the phone: `pc:<appId>` (Armory > Your PC), `app:<id>`, or none (BattalionOS).
    pub route: Option<String>,
}

/// A queued notice as the phone gets it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    pub id: String,
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    /// When it was queued (ms since the epoch).
    pub at: u64,
}

#[derive(Serialize, Deserialize, Default)]
struct File {
    schema: u32,
    next: u64,
    devices: BTreeMap<String, Vec<Notice>>,
}

/// `<dir>/notices.json`, kept in memory and written on every change.
pub struct Queue {
    path: PathBuf,
    /// MOD-BASE-1: false once the `pcqueue.` slot keeps the state (`Slot::persist`); the old file is then only read, never written.
    write_file: bool,
    next: u64,
    devices: BTreeMap<String, Vec<Notice>>,
}

fn clip(s: &str, max: usize) -> String {
    let t: String = s.chars().filter(|c| !c.is_control() || *c == '\n').collect();
    t.trim().chars().take(max).collect()
}

impl Queue {
    pub fn load(dir: &Path) -> Queue {
        let path = dir.join(NOTICES_FILE);
        let f: File = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Queue { path, write_file: true, next: f.next, devices: f.devices }
    }

    /// MOD-BASE-1: stop writing `notices.json`; the slot's state file holds the queue from now on. What `load` read from the
    /// old file is the one-time import (a state file already saved by the slot replaces it at `Slot::persist`).
    pub fn without_file(mut self) -> Queue {
        self.write_file = false;
        self
    }

    fn save(&self) -> io::Result<()> {
        if !self.write_file {
            return Ok(());
        }
        if let Some(d) = self.path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let f = File { schema: 1, next: self.next, devices: self.devices.clone() };
        crate::store::write_atomic(&self.path, (serde_json::to_string_pretty(&f).unwrap() + "\n").as_bytes())
    }

    /// Queues `n` for every device in `devices`; returns how many devices got it. Expired notices go first, then the
    /// oldest beyond `cap`.
    pub fn push(&mut self, devices: &[String], n: &NewNotice, now: u64, cap: usize, ttl_ms: u64) -> io::Result<usize> {
        if devices.is_empty() {
            return Ok(0);
        }
        let title = clip(&n.title, 80);
        if title.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a notice needs a title"));
        }
        let text = clip(&n.text, 400);
        let tag = n.tag.as_deref().map(|t| clip(t, 64)).filter(|t| !t.is_empty());
        let route = n.route.as_deref().map(|r| clip(r, 512)).filter(|r| !r.is_empty());
        for d in devices {
            self.next += 1;
            let notice = Notice { id: format!("{now:x}-{}", self.next), kind: clip(&n.kind, 40), title: title.clone(), text: text.clone(), tag: tag.clone(), route: route.clone(), at: now };
            let q = self.devices.entry(d.clone()).or_default();
            q.retain(|x| x.at + ttl_ms > now && (tag.is_none() || x.tag != tag));
            q.push(notice);
            let over = q.len().saturating_sub(cap.max(1));
            q.drain(..over);
        }
        self.save()?;
        Ok(devices.len())
    }

    /// The device's pending notices, oldest first (expired ones are dropped from what is answered and from the file).
    pub fn pending(&mut self, device: &str, now: u64, ttl_ms: u64) -> Vec<Notice> {
        let Some(q) = self.devices.get_mut(device) else { return Vec::new() };
        let before = q.len();
        q.retain(|x| x.at + ttl_ms > now);
        let out = q.clone();
        if out.len() != before {
            let _ = self.save();
        }
        out
    }

    /// Removes the device's notices named in `ids`; returns how many were removed.
    pub fn ack(&mut self, device: &str, ids: &[String]) -> io::Result<usize> {
        let Some(q) = self.devices.get_mut(device) else { return Ok(0) };
        let before = q.len();
        q.retain(|x| !ids.contains(&x.id));
        let n = before - q.len();
        if q.is_empty() {
            self.devices.remove(device);
        }
        if n > 0 {
            self.save()?;
        }
        Ok(n)
    }

    /// The whole queue as JSON bytes (the state a new version of the queue module takes over).
    pub fn export(&self) -> Vec<u8> {
        serde_json::to_vec(&File { schema: 1, next: self.next, devices: self.devices.clone() }).unwrap_or_default()
    }

    /// Replaces the queue with exported bytes (and saves).
    pub fn import(&mut self, bytes: &[u8]) -> Result<(), String> {
        let f: File = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        self.next = f.next;
        self.devices = f.devices;
        self.save().map_err(|e| e.to_string())
    }

    /// Notices waiting for any device.
    pub fn queued(&self) -> usize {
        self.devices.values().map(Vec::len).sum()
    }

    /// The device was revoked: its notices go.
    pub fn drop_device(&mut self, device: &str) -> io::Result<()> {
        if self.devices.remove(device).is_some() {
            self.save()?;
        }
        Ok(())
    }

    pub fn clear(&mut self) -> io::Result<()> {
        self.devices.clear();
        self.save()
    }
}

// ---- "New from your PC": what the served catalog had at the last look -----------------------------------------------------

/// One app as last seen: its name and the version of each channel.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct SeenApp {
    pub name: String,
    pub versions: BTreeMap<String, String>,
}

pub type Seen = BTreeMap<String, SeenApp>;

pub fn load_seen(dir: &Path) -> Option<Seen> {
    std::fs::read(dir.join(SEEN_FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

pub fn save_seen(dir: &Path, seen: &Seen) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    crate::store::write_atomic(&dir.join(SEEN_FILE), (serde_json::to_string_pretty(seen).unwrap() + "\n").as_bytes())
}

/// The served catalog now: each listed app's name and its channels' versions (a feed that cannot be read has no version).
pub fn snapshot(repo_dir: &Path, key: &str, max_catalog: u64, max_feed: u64) -> io::Result<Seen> {
    let repo = super::repo::Served { prefix: String::new(), name: String::new(), dir: repo_dir.to_path_buf(), linked: false };
    snapshot_of(&[repo], Some(key), max_catalog, max_feed)
}

/// DEV-INSTALL-1: the same over every served repo (the shared one, and the PC's other local repos when they are shared).
pub fn snapshot_of(repos: &[super::repo::Served], key: Option<&str>, max_catalog: u64, max_feed: u64) -> io::Result<Seen> {
    let view = super::repo::catalog_of(repos, key, max_catalog)?;
    let v: serde_json::Value = serde_json::from_slice(&view.body).unwrap_or_default();
    let mut out = Seen::new();
    for e in v.get("apps").and_then(|a| a.as_array()).cloned().unwrap_or_default() {
        let Some(id) = e.get("id").and_then(|i| i.as_str()) else { continue };
        let name = e.get("name").and_then(|n| n.as_str()).unwrap_or(id).to_string();
        let mut versions = BTreeMap::new();
        for (chan, url) in e.get("channels").and_then(|c| c.as_object()).cloned().unwrap_or_default() {
            let Some(url) = url.as_str() else { continue };
            // The repo whose prefix the channel url carries (the longest; the shared repo's prefix is empty).
            let Some(repo) = repos.iter().filter(|r| url.starts_with(&r.prefix)).max_by_key(|r| r.prefix.len()) else { continue };
            let Some(file) = url.rsplit('/').next() else { continue };
            let ver = super::repo::feed(&repo.dir, id, file, max_feed)
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                .and_then(|f| f.get("version").and_then(|v| v.as_str()).map(str::to_string));
            if let Some(ver) = ver {
                versions.insert(chan, ver);
            }
        }
        out.insert(id.to_string(), SeenApp { name, versions });
    }
    Ok(out)
}

/// What changed from `before` to `now`: a new app, or a new version on a channel. One notice per app (the newest change).
pub fn changes(before: &Seen, now: &Seen) -> Vec<NewNotice> {
    let mut out = Vec::new();
    for (id, app) in now {
        let route = Some(format!("pc:{id}"));
        let tag = Some(format!("pc-app-{id}"));
        match before.get(id) {
            None => out.push(NewNotice {
                kind: KIND_NEW_APP.into(),
                title: format!("New from your PC: {}", app.name),
                text: match app.versions.get("stable").or_else(|| app.versions.values().next()) {
                    Some(v) => format!("{} {v} is ready to install. Tap to see it in Armory > Your PC.", app.name),
                    None => format!("{} is ready to install. Tap to see it in Armory > Your PC.", app.name),
                },
                tag,
                route,
            }),
            Some(old) => {
                let newer: Vec<(&String, &String)> = app.versions.iter().filter(|(c, v)| old.versions.get(*c) != Some(*v)).collect();
                if let Some((chan, ver)) = newer.iter().find(|(c, _)| c.as_str() == "stable").or(newer.first()) {
                    let on = if chan.as_str() == "stable" { String::new() } else { format!(" ({chan})") };
                    out.push(NewNotice {
                        kind: KIND_NEW_APP.into(),
                        title: format!("{} {ver} on your PC", app.name),
                        text: format!("A new version{on} is ready. Tap to see it in Armory > Your PC."),
                        tag,
                        route,
                    });
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(title: &str, tag: Option<&str>) -> NewNotice {
        NewNotice { kind: KIND_TEST.into(), title: title.into(), text: "t".into(), tag: tag.map(str::to_string), route: None }
    }
    fn devs(d: &[&str]) -> Vec<String> {
        d.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn each_device_has_its_own_copy_and_its_own_ack() {
        let dir = tempfile::tempdir().unwrap();
        let mut q = Queue::load(dir.path());
        assert_eq!(q.push(&devs(&["a", "b"]), &n("Hello", None), 1_000, 10, 60_000).unwrap(), 2);
        let a = q.pending("a", 1_001, 60_000);
        let b = q.pending("b", 1_001, 60_000);
        assert_eq!((a.len(), b.len(), a[0].title.as_str()), (1, 1, "Hello"));
        assert_ne!(a[0].id, b[0].id);
        assert_eq!(q.ack("a", &[a[0].id.clone(), b[0].id.clone()]).unwrap(), 1, "a cannot ack b's copy");
        assert!(q.pending("a", 1_002, 60_000).is_empty());
        assert_eq!(q.pending("b", 1_002, 60_000).len(), 1);
        // The file holds it across a restart.
        assert_eq!(Queue::load(dir.path()).pending("b", 1_003, 60_000), b);
    }

    #[test]
    fn a_tag_replaces_the_pending_one_and_the_cap_and_ttl_hold() {
        let dir = tempfile::tempdir().unwrap();
        let mut q = Queue::load(dir.path());
        q.push(&devs(&["a"]), &n("one", Some("t")), 0, 3, 100).unwrap();
        q.push(&devs(&["a"]), &n("two", Some("t")), 1, 3, 100).unwrap();
        assert_eq!(q.pending("a", 2, 100).iter().map(|x| x.title.as_str()).collect::<Vec<_>>(), ["two"]);
        for i in 0..5 {
            q.push(&devs(&["a"]), &n(&format!("n{i}"), None), 10 + i, 3, 100).unwrap();
        }
        assert_eq!(q.pending("a", 20, 100).iter().map(|x| x.title.as_str()).collect::<Vec<_>>(), ["n2", "n3", "n4"]);
        assert!(q.pending("a", 200, 100).is_empty(), "expired");
        assert_eq!(q.push(&[], &n("x", None), 0, 3, 100).unwrap(), 0);
        assert!(q.push(&devs(&["a"]), &n("  ", None), 0, 3, 100).is_err());
    }

    #[test]
    fn revoke_and_reset_drop_the_notices() {
        let dir = tempfile::tempdir().unwrap();
        let mut q = Queue::load(dir.path());
        q.push(&devs(&["a", "b"]), &n("x", None), 0, 3, 100).unwrap();
        q.drop_device("a").unwrap();
        assert_eq!(q.queued(), 1);
        q.clear().unwrap();
        assert_eq!(Queue::load(dir.path()).queued(), 0);
    }

    #[test]
    fn a_new_app_or_version_makes_one_notice_each() {
        let app = |name: &str, v: &[(&str, &str)]| SeenApp { name: name.into(), versions: v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() };
        let before: Seen = [("notes".to_string(), app("Notes", &[("stable", "1.0.0")]))].into();
        let now: Seen = [("notes".to_string(), app("Notes", &[("stable", "1.1.0"), ("beta", "1.2.0")])), ("todo".to_string(), app("Todo", &[("stable", "0.1.0")]))].into();
        let c = changes(&before, &now);
        assert_eq!(c.len(), 2);
        assert_eq!((c[0].title.as_str(), c[0].route.as_deref(), c[0].tag.as_deref()), ("Notes 1.1.0 on your PC", Some("pc:notes"), Some("pc-app-notes")));
        assert_eq!((c[1].title.as_str(), c[1].kind.as_str()), ("New from your PC: Todo", KIND_NEW_APP));
        assert!(c[1].text.contains("0.1.0"));
        assert!(changes(&now, &now).is_empty());
        let beta_only: Seen = [("notes".to_string(), app("Notes", &[("stable", "1.1.0"), ("beta", "1.3.0")]))].into();
        assert_eq!(changes(&now, &beta_only)[0].text, "A new version (beta) is ready. Tap to see it in Armory > Your PC.");
    }
}
