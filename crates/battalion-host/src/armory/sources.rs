// SPDX-License-Identifier: MPL-2.0
//! SOURCES-LIVE-1: the one place the OS notices that where apps come from has changed, by itself.
//!
//! The Armory already merges every source into one listing ([`Armory::catalog`]): the remote catalogs of os.json
//! `armory.sources` (GitHub or any https host, conditional reads), each paired PC, and the local repos (`<home>/local-repos/*`,
//! their linked folders and os.json `armory.localRepos`). This service keeps a fingerprint of each and compares:
//!
//! ```text
//! check_local    os.json source lists, each local repo (catalog.json + the feeds it names)   cheap, no network
//! check_remote   every source through Armory::catalog (304 when unchanged) + the feed of each installed app
//! ```
//!
//! A change comes back as one [`SourcesChange`] (what changed, which sources, which installed apps are offered another
//! version). The host that runs the service (the desktop, the phone) decides when to look (file events, a timer, a resume)
//! and tells every app; nothing here names an app or a window. The feed of each installed app is read again on a change, so
//! the cached "update available" state ([`Armory::installed`]) is current without opening any page.

use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

/// One change in where apps come from.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SourcesChange {
    /// What changed: `settings` (os.json's source lists), `local` (a local repo or a linked folder), `remote` (a remote
    /// catalog or a paired PC's list), `updates` (an installed app is offered a version it was not offered before).
    pub what: Vec<String>,
    /// The sources that changed: a catalog url, `local:<repo name>`, or `os.json`.
    pub sources: Vec<String>,
    /// The installed apps now offered a newer version than before this change.
    pub updates: Vec<UpdateSeen>,
}

impl SourcesChange {
    fn add(&mut self, what: &str, sources: impl IntoIterator<Item = String>) {
        if !self.what.iter().any(|w| w == what) {
            self.what.push(what.into());
        }
        for s in sources {
            if !self.sources.contains(&s) {
                self.sources.push(s);
            }
        }
    }

    pub fn has(&self, what: &str) -> bool {
        self.what.iter().any(|w| w == what)
    }

    pub fn is_empty(&self) -> bool {
        self.what.is_empty()
    }
}

/// An installed app and the newer version its feed now offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpdateSeen {
    pub id: String,
    pub installed: String,
    pub available: String,
}

/// What a remote check found, and whether every source answered (a source served from the cache did not: the host waits less
/// before the next try).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteCheck {
    pub change: Option<SourcesChange>,
    pub reached: bool,
}

/// A folder a host with a file watch should watch for [`Sources::check_local`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct WatchTarget {
    pub path: PathBuf,
    pub recursive: bool,
}

type Prints = BTreeMap<String, String>;

#[derive(Default)]
struct Seen {
    local_seen: Option<Prints>,
    remote_seen: Option<Prints>,
    /// Installed app -> the newer version its cached feed offers (absent: none).
    offered: Option<BTreeMap<String, (String, String)>>,
}

pub struct Sources {
    armory: Arc<Armory>,
    seen: Mutex<Seen>,
    /// One check at a time (a file event and the timer may meet).
    busy: Mutex<()>,
}

impl Sources {
    pub fn new(armory: Arc<Armory>) -> Sources {
        Sources { armory, seen: Mutex::new(Seen::default()), busy: Mutex::new(()) }
    }

    pub fn armory(&self) -> &Arc<Armory> {
        &self.armory
    }

    fn seen(&self) -> std::sync::MutexGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Take the first view without reporting it: os.json's lists, the local repos and what each installed app is offered now
    /// (from the cache). The first [`Sources::check_remote`] then reports the updates it finds against this view.
    pub fn prime(&self) {
        let _b = self.busy.lock().unwrap_or_else(|p| p.into_inner());
        self.armory.reload_sources();
        let local = self.local_prints();
        let offered = self.offered_now();
        let mut s = self.seen();
        s.local_seen = Some(local);
        s.offered = Some(offered);
    }

    /// Read the local sources again (no network): os.json's source lists and each local repo. On a change the feeds of the
    /// installed apps that come from a local repo are read again (they are files). `None` = nothing changed.
    pub fn check_local(&self) -> Option<SourcesChange> {
        let _b = self.busy.lock().unwrap_or_else(|p| p.into_inner());
        let mut ch = SourcesChange::default();
        if self.armory.reload_sources() {
            ch.add("settings", ["os.json".to_string()]);
        }
        let now = self.local_prints();
        let changed = {
            let mut s = self.seen();
            let c = changed_keys(s.local_seen.as_ref(), &now);
            s.local_seen = Some(now);
            c
        };
        if !changed.is_empty() {
            ch.add("local", changed);
        }
        if ch.is_empty() {
            return None;
        }
        self.refresh_feeds(&self.local_listing());
        self.add_updates(&mut ch);
        Some(ch)
    }

    /// Read every source (remote catalogs conditionally, so an unchanged one costs a `304`) and the feed of each installed
    /// app. The first call only takes the view of the catalogs; it still reports the updates found.
    pub fn check_remote(&self) -> RemoteCheck {
        let _b = self.busy.lock().unwrap_or_else(|p| p.into_inner());
        let mut ch = SourcesChange::default();
        if self.armory.reload_sources() {
            ch.add("settings", ["os.json".to_string()]);
        }
        let mut reached = false;
        if let Ok(listing) = self.armory.catalog() {
            reached = listing.from_cache.is_empty() && listing.source_errors.iter().all(|(s, _)| s.starts_with("local:")) && listing.pc.iter().all(|p| !p.stale);
            let now = remote_prints(&listing);
            let changed = {
                let mut s = self.seen();
                let c = changed_keys(s.remote_seen.as_ref(), &now);
                s.remote_seen = Some(now);
                c
            };
            if !changed.is_empty() {
                ch.add("remote", changed);
            }
            reached &= self.refresh_feeds(&listing);
        }
        self.add_updates(&mut ch);
        RemoteCheck { change: (!ch.is_empty()).then_some(ch), reached }
    }

    /// The folders a file watch should cover: the OS home (os.json; not recursive), `<home>/local-repos/` (recursive) and each
    /// local repo kept elsewhere (a linked folder, an os.json `localRepos` folder; recursive). A folder that does not exist is
    /// left out.
    pub fn watch_targets(&self) -> Vec<WatchTarget> {
        let root = self.armory.paths.root().to_path_buf();
        let repos = root.join("local-repos");
        let _ = std::fs::create_dir_all(&repos);
        let mut out = BTreeSet::new();
        out.insert(WatchTarget { path: root.clone(), recursive: false });
        out.insert(WatchTarget { path: repos.clone(), recursive: true });
        for r in self.armory.local_repos() {
            if !r.dir.starts_with(&repos) && r.dir.is_dir() {
                out.insert(WatchTarget { path: r.dir, recursive: true });
            }
        }
        out.into_iter().collect()
    }

    /// Does a file event at `path` concern the sources? os.json, a folder coming or going right under `<home>/local-repos/`, and
    /// any `.json` file (repo.json, catalog.json, a feed) under a local repo. Packages, caches and logs do not.
    pub fn concerns(&self, path: &Path) -> bool {
        let root = self.armory.paths.root();
        let repos = root.join("local-repos");
        if path == self.armory.paths.os_json() || path.parent() == Some(repos.as_path()) {
            return true;
        }
        let json = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json"));
        json && (path.starts_with(&repos) || self.armory.local_repos().iter().any(|r| path.starts_with(&r.dir)))
    }

    /// Each local repo's fingerprint: its folder, its catalog.json, the size and time of each feed file its channels name and of
    /// its OS feed (OS-LOCAL-CHANNEL-2).
    fn local_prints(&self) -> Prints {
        let max = self.armory.settings.max_catalog_bytes;
        let mut out = Prints::new();
        for r in self.armory.local_repos() {
            let mut h = Sha256::new();
            h.update(r.dir.to_string_lossy().as_bytes());
            let cat = r.dir.join("catalog.json");
            match std::fs::metadata(&cat) {
                Ok(m) if m.len() <= max => {
                    let bytes = std::fs::read(&cat).unwrap_or_default();
                    h.update(&bytes);
                    for f in channel_files(&r.dir, &bytes) {
                        h.update(f.to_string_lossy().as_bytes());
                        h.update(stamp(&f).as_bytes());
                    }
                }
                Ok(m) => h.update(format!("\0large {}", stamp_of(&m)).as_bytes()),
                Err(_) => h.update(b"\0none"),
            }
            // OS-LOCAL-CHANNEL-2: the repo's OS feed (os/latest.json) counts too, so a build published to it reaches the OS row.
            let os_feed = r.dir.join(super::osupdate::OS_LOCAL_FEED);
            if os_feed.is_file() {
                h.update(b"h.update(b" os");os");
                h.update(stamp(&os_feed).as_bytes());
            }
            out.insert(format!("local:{}", r.name), hex(&h.finalize()));
        }
        out
    }

    /// The local repos' entries, after the ids the cached remote catalogs list (a remote id wins, as in [`Armory::catalog`]).
    fn local_listing(&self) -> Listing {
        let mut out = Listing::default();
        let mut seen: BTreeSet<String> = self.armory.cached_channels().into_keys().collect();
        self.armory.local_catalog(&mut out, &mut seen);
        out
    }

    /// Read the feed of each installed app `listing` lists (on its channel) so the cache holds what it offers now. `false` when
    /// a feed could not be read and its cached copy was served.
    fn refresh_feeds(&self, listing: &Listing) -> bool {
        let Ok(installed) = self.armory.installed() else { return true };
        let mut fresh = true;
        for app in installed {
            let channel = app.channel.as_deref().unwrap_or("stable");
            // KEY-MISMATCH-UPDATE-1: the feed of the entry signed by the pinned key (another publisher's is no update);
            // SIG-ROT-OS-1: else the entry a recorded rotation chain leads to from the pinned key.
            let pinned = self.armory.load_current(&app.id).ok().flatten().map(|c| c.public_key).unwrap_or_default();
            let of_id = || listing.apps.iter().chain(&listing.others).filter(|e| e.app.id == app.id);
            let rotated = || of_id().find(|e| self.armory.key_rotates_to(&pinned, &e.app));
            let Some(e) = of_id().find(|e| e.app.public_key.trim() == pinned.trim()).or_else(rotated).or_else(|| of_id().next()) else { continue };
            if e.app.channels.contains_key(channel) {
                match self.armory.feed(&e.app, channel) {
                    Ok((_, stale)) => fresh &= !stale,
                    Err(_) => fresh = false,
                }
            }
        }
        fresh
    }

    fn offered_now(&self) -> BTreeMap<String, (String, String)> {
        self.armory.installed().unwrap_or_default().into_iter().filter_map(|a| a.available.map(|v| (a.id, (a.version, v)))).collect()
    }

    /// The installed apps offered a version they were not offered at the last look.
    fn add_updates(&self, ch: &mut SourcesChange) {
        let now = self.offered_now();
        let before = self.seen().offered.replace(now.clone()).unwrap_or_default();
        let new: Vec<UpdateSeen> = now.into_iter().filter(|(id, v)| before.get(id) != Some(v)).map(|(id, (installed, available))| UpdateSeen { id, installed, available }).collect();
        if !new.is_empty() {
            ch.add("updates", []);
            ch.updates = new;
        }
    }
}

/// Each remote source's fingerprint: the entries it gave (a paired PC's included), as json.
fn remote_prints(listing: &Listing) -> Prints {
    let mut by: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for e in listing.apps.iter().filter(|e| !e.from_local_repo) {
        by.entry(e.source.clone()).or_default().push(serde_json::to_string(&e.app).unwrap_or_default());
    }
    by.into_iter()
        .map(|(src, mut apps)| {
            apps.sort();
            (src, sha256_hex(apps.join("\n").as_bytes()))
        })
        .collect()
}

/// The keys that are new, gone or different since `before`; nothing at the first look.
fn changed_keys(before: Option<&Prints>, now: &Prints) -> Vec<String> {
    let Some(before) = before else { return Vec::new() };
    let mut out: Vec<String> = now.iter().filter(|(k, v)| before.get(*k) != Some(*v)).map(|(k, _)| k.clone()).collect();
    out.extend(before.keys().filter(|k| !now.contains_key(*k)).cloned());
    out
}

/// The files a local catalog's channels name (relative to the repo, or `file:` urls), inside the repo only.
fn channel_files(dir: &Path, catalog: &[u8]) -> Vec<PathBuf> {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(catalog) else { return Vec::new() };
    let mut out = Vec::new();
    for app in v.get("apps").and_then(|a| a.as_array()).into_iter().flatten() {
        for url in app.get("channels").and_then(|c| c.as_object()).into_iter().flat_map(|c| c.values()).filter_map(|u| u.as_str()) {
            let p = if url.contains(':') { file_url_path(url) } else { Some(dir.join(url)) };
            if let Some(p) = p.filter(|p| !p.components().any(|c| matches!(c, std::path::Component::ParentDir)) && p.starts_with(dir)) {
                out.push(p);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn stamp(p: &Path) -> String {
    std::fs::metadata(p).map(|m| stamp_of(&m)).unwrap_or_else(|_| "none".into())
}

fn stamp_of(m: &std::fs::Metadata) -> String {
    let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{}:{t}", m.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_keys_reports_new_gone_and_different_but_nothing_at_first() {
        let a: Prints = [("x".into(), "1".into()), ("y".into(), "2".into())].into();
        let b: Prints = [("x".into(), "1".into()), ("y".into(), "3".into()), ("z".into(), "4".into())].into();
        assert!(changed_keys(None, &a).is_empty());
        assert!(changed_keys(Some(&a), &a).is_empty());
        let mut c = changed_keys(Some(&a), &b);
        c.sort();
        assert_eq!(c, vec!["y".to_string(), "z".to_string()]);
        let mut d = changed_keys(Some(&b), &a);
        d.sort();
        assert_eq!(d, vec!["y".to_string(), "z".to_string()], "z is gone, y differs");
    }

    #[test]
    fn channel_files_stay_inside_the_repo() {
        let dir = Path::new("/r");
        let cat = br#"{"apps":[{"channels":{"stable":"apps/a/stable.json","x":"../out.json","y":"file:///r/apps/b/feed.json","z":"https://h/f.json"}}]}"#;
        let f = channel_files(dir, cat);
        assert!(f.contains(&dir.join("apps/a/stable.json")));
        assert!(f.iter().all(|p| !p.to_string_lossy().contains("out.json")), "a parent path is never read");
        assert!(f.iter().all(|p| !p.to_string_lossy().contains("h/f.json")), "a web url is not a file");
        assert!(channel_files(dir, b"not json").is_empty());
    }
}
