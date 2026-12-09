// SPDX-License-Identifier: MPL-2.0
//! PCREPO-1: what is served from the "My apps" repo, read-only.
//!
//! - The catalog lists an entry only when its `publicKey` is this PC's device key (the rule of `local_catalog`), and only
//!   when every channel is a feed `apps/<id>/<name>.json` inside the repo. Channel urls are rewritten relative
//!   (`apps/<id>/stable.json`), so the phone resolves them against the server's `/v1/` base.
//! - A feed is served only when the catalog names it; its package urls are rewritten to the bare file name.
//! - A package or signature (`.bosapp`, `.minisig`, `.sig`) is served unchanged, only from `apps/<id>/` of a listed entry,
//!   after the path is canonicalised and checked to stay inside the repo.
//!
//! Names on the wire must match `[A-Za-z0-9._-]+` and not start with a dot, so `..`, separators and drive letters never
//! reach the file system. A linked repo (ARMORY-LOCAL-2) is never the shared repo.
//!
//! DEV-INSTALL-1: with "Share my local repos with my phone" on (share.json `localRepos`, off by default), the PC's other local
//! repos are served too, each at `repos/<slug>/` ([`served`], [`catalog_of`]): the same feed and package rules, files only from
//! that repo's folder. A linked repo's entries carry their own publisher key, as in the PC's own Armory; the phone lists them
//! only with its own "Developer installs" switch on.
//!
//! PHONE-CAL-1: an id two served repos list is served once, the earlier repo's, unless a later repo's feeds offer a strictly
//! newer version: a stale copy left in "My apps" (say, built for the PC only) no longer hides a newer phone build.

use crate::armory::file_url_path;
use battalion_app_api::Version;
use crate::paths::Paths;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

pub const PACKAGE_EXTS: &[&str] = &[".bosapp", ".minisig", ".sig"];

/// A file or id name allowed on the wire.
pub fn safe_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 200 && !s.starts_with('.') && s.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

/// The folder of the local repo named `name` under `<home>/local-repos/` (or os.json `armory.localRepos`). A linked
/// repo (its repo.json carries `path`) is not served.
pub fn find(paths: &Paths, name: &str) -> Option<PathBuf> {
    let want = name.trim();
    if let Ok(rd) = std::fs::read_dir(paths.root().join("local-repos")) {
        let mut dirs: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_dir()).collect();
        dirs.sort();
        for d in dirs {
            let Some(v) = std::fs::read(d.join("repo.json")).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) else { continue };
            if v.get("name").and_then(|n| n.as_str()).is_some_and(|n| n.trim().eq_ignore_ascii_case(want)) {
                let linked = v.get("path").and_then(|p| p.as_str()).is_some_and(|p| !p.trim().is_empty());
                return (!linked).then_some(d);
            }
        }
    }
    crate::armory::Settings::load(paths).local_repos.into_iter().find(|r| r.name.trim().eq_ignore_ascii_case(want) && !r.path.trim().is_empty()).map(|r| PathBuf::from(r.path))
}

fn norm(p: &str) -> String {
    let s = p.replace('\\', "/");
    s.trim_start_matches("//?/").trim_end_matches('/').to_string()
}

/// `url` (a `file:` url, or a relative path) as a path relative to `base`, with `/` separators; `None` when it is
/// outside `base`, absolute elsewhere, or names a parent.
fn relative(base: &Path, url: &str) -> Option<String> {
    let rel = if url.starts_with("file:") {
        let p = norm(&file_url_path(url)?.to_string_lossy());
        let b = norm(&base.to_string_lossy());
        if p.len() <= b.len() + 1 || !p.is_char_boundary(b.len()) || !p[..b.len()].eq_ignore_ascii_case(&b) || p.as_bytes()[b.len()] != b'/' {
            return None;
        }
        p[b.len() + 1..].to_string()
    } else if url.contains(':') || url.starts_with('/') || url.starts_with('\\') {
        return None;
    } else {
        norm(url)
    };
    rel.split('/').all(safe_name).then_some(rel)
}

/// The served catalog: the body, its ETag, and the feed files each listed app may serve, keyed by the repo's prefix and the
/// app id (`"<id>"` for the shared repo, `"repos/<slug>/<id>"` for another local repo).
pub struct CatalogView {
    pub body: Vec<u8>,
    pub etag: String,
    pub feeds: BTreeMap<String, BTreeSet<String>>,
}

/// DEV-INSTALL-1: where the PC's other local repos are served under `/v1/`: `repos/<slug>/apps/<id>/<file>`.
pub const REPOS_PREFIX: &str = "repos/";

/// DEV-INSTALL-1: one repo the PC serves.
#[derive(Debug, Clone, PartialEq)]
pub struct Served {
    /// Where its files live under `/v1/`: empty for the shared repo ("My apps"), `repos/<slug>/` for another local repo.
    pub prefix: String,
    pub name: String,
    pub dir: PathBuf,
    /// A linked repo (ARMORY-LOCAL-2): its entries carry their own publisher key, as in this PC's own Armory. Every other repo
    /// lists only entries signed with this PC's device key.
    pub linked: bool,
}

/// DEV-INSTALL-1: what the PC serves: the shared repo (`pcRepo.repo`, never a linked one), then, when `others` ("Share my local
/// repos with my phone", off by default), every other local repo of this PC at `repos/<slug>/`, linked ones included. The
/// folders are found as the Armory finds them (`<home>/local-repos/`, then os.json `armory.localRepos`); two repos whose
/// names give the same slug: the first is served.
pub fn served(paths: &Paths, primary: &str, others: bool) -> Vec<Served> {
    let mut out = Vec::new();
    if let Some(dir) = find(paths, primary) {
        out.push(Served { prefix: String::new(), name: primary.trim().to_string(), dir, linked: false });
    }
    if !others {
        return out;
    }
    let mut slugs = BTreeSet::new();
    for (name, dir, linked) in local_repos(paths) {
        if name.trim().eq_ignore_ascii_case(primary.trim()) {
            continue;
        }
        let slug = crate::armory::localrepo::slug(&name);
        if !safe_name(&slug) || !slugs.insert(slug.clone()) {
            continue;
        }
        out.push(Served { prefix: format!("{REPOS_PREFIX}{slug}/"), name, dir, linked });
    }
    out
}

/// Every local repo: `(name, folder, linked)`, the folders under `<home>/local-repos/` first (a linked one names its folder),
/// then os.json `armory.localRepos` (not linked: kept elsewhere, signed with the device key).
fn local_repos(paths: &Paths) -> Vec<(String, PathBuf, bool)> {
    let mut out: Vec<(String, PathBuf, bool)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(paths.root().join("local-repos")) {
        let mut dirs: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_dir()).collect();
        dirs.sort();
        for d in dirs {
            let Some(v) = std::fs::read(d.join("repo.json")).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) else { continue };
            let Some(name) = v.get("name").and_then(|n| n.as_str()).map(str::trim).filter(|n| !n.is_empty()).map(str::to_string) else { continue };
            match v.get("path").and_then(|p| p.as_str()).map(str::trim).filter(|p| !p.is_empty()) {
                Some(target) => out.push((name, PathBuf::from(target), true)),
                None => out.push((name, d, false)),
            }
        }
    }
    for r in crate::armory::Settings::load(paths).local_repos {
        if !r.path.trim().is_empty() && !out.iter().any(|(n, _, _)| n.eq_ignore_ascii_case(r.name.trim())) {
            out.push((r.name.trim().to_string(), PathBuf::from(r.path), false));
        }
    }
    out
}

/// The catalog of the shared repo alone (PCREPO-1): entries signed with `key`, channels at `apps/<id>/<file>.json`.
pub fn catalog(dir: Option<&Path>, key: Option<&str>, max_bytes: u64) -> io::Result<CatalogView> {
    let repos: Vec<Served> = dir.map(|d| Served { prefix: String::new(), name: String::new(), dir: d.to_path_buf(), linked: false }).into_iter().collect();
    catalog_of(&repos, key, max_bytes)
}

/// DEV-INSTALL-1: one catalog over every served repo, in order. An id listed by more than one repo is served once: the earlier
/// repo's entry, unless a later repo's feeds offer a strictly newer version (PHONE-CAL-1: a stale copy left in "My apps" must
/// not hide the newer build of a linked repo from the phone). Channel urls are relative to `/v1/`
/// (`<prefix>apps/<id>/<file>.json`); an entry of another local repo also carries `"repo": <its name>`.
/// The trust rule of each repo is the Armory's: the device key, except a linked repo whose entries carry their own key.
pub fn catalog_of(repos: &[Served], key: Option<&str>, max_bytes: u64) -> io::Result<CatalogView> {
    let mut apps: Vec<serde_json::Value> = Vec::new();
    let mut feeds = BTreeMap::new();
    // id -> (its index in `apps`, its key in `feeds`, the newest version its feeds offer)
    let mut chosen: BTreeMap<String, (usize, String, Option<Version>)> = BTreeMap::new();
    for r in repos {
        let dir = r.dir.as_path();
        let path = dir.join("catalog.json");
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > max_bytes) {
            if r.prefix.is_empty() {
                return Err(io::Error::other("catalog.json is too large"));
            }
            continue; // another repo's oversized catalog does not take the shared one down
        }
        let v: serde_json::Value = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or(serde_json::Value::Null),
            Err(e) if e.kind() == io::ErrorKind::NotFound => serde_json::Value::Null,
            Err(e) if r.prefix.is_empty() => return Err(e),
            Err(_) => continue,
        };
        for mut e in v.get("apps").and_then(|a| a.as_array()).cloned().unwrap_or_default() {
            let Some(id) = e.get("id").and_then(|i| i.as_str()).map(str::to_string).filter(|i| safe_name(i)) else { continue };
            let entry_key = e.get("publicKey").and_then(|k| k.as_str()).map(str::trim).unwrap_or_default();
            let trusted = if r.linked { !entry_key.is_empty() } else { key.is_some_and(|k| k.trim() == entry_key) };
            if !trusted {
                continue;
            }
            let Some(chans) = e.get_mut("channels").and_then(|c| c.as_object_mut()) else { continue };
            let mut files = BTreeSet::new();
            let mut ok = !chans.is_empty();
            for url in chans.values_mut() {
                let rel = url.as_str().and_then(|u| relative(dir, u));
                match rel.as_deref().map(|r| r.split('/').collect::<Vec<_>>()) {
                    Some(parts) if parts.len() == 3 && parts[0] == "apps" && parts[1] == id && parts[2].ends_with(".json") => {
                        files.insert(parts[2].to_string());
                        *url = format!("{}{}", r.prefix, rel.unwrap()).into();
                    }
                    _ => ok = false,
                }
            }
            if !ok {
                continue;
            }
            let version = files.iter().filter_map(|f| feed_version(dir, &id, f, max_bytes)).max();
            if let Some((_, _, best)) = chosen.get(&id) {
                // An equal, older or unreadable copy never displaces the earlier repo's entry.
                if version.is_none() || version <= *best {
                    continue;
                }
            }
            if !r.prefix.is_empty() {
                e["repo"] = r.name.clone().into();
            }
            let feed_key = format!("{}{id}", r.prefix);
            match chosen.get_mut(&id) {
                Some(c) => {
                    feeds.remove(&c.1);
                    apps[c.0] = e;
                    c.1 = feed_key.clone();
                    c.2 = version;
                }
                None => {
                    chosen.insert(id, (apps.len(), feed_key.clone(), version));
                    apps.push(e);
                }
            }
            feeds.insert(feed_key, files);
        }
    }
    let body = (serde_json::to_string_pretty(&serde_json::json!({"schema": 2, "apps": apps})).unwrap() + "\n").into_bytes();
    let etag = format!("\"{}\"", Sha256::digest(&body).iter().take(16).map(|b| format!("{b:02x}")).collect::<String>());
    Ok(CatalogView { body, etag, feeds })
}

/// The version the feed `apps/<id>/<file>` of `dir` offers; `None` when it cannot be read or names no valid version.
fn feed_version(dir: &Path, id: &str, file: &str, max_bytes: u64) -> Option<Version> {
    let path = inside(dir, id, file)?;
    if std::fs::metadata(&path).ok()?.len() > max_bytes {
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
    Version::parse(v.get("version")?.as_str()?)
}

/// The feed `apps/<id>/<file>` with its package urls as bare file names (a platform whose package is elsewhere is dropped).
pub fn feed(dir: &Path, id: &str, file: &str, max_bytes: u64) -> io::Result<Vec<u8>> {
    let path = inside(dir, id, file).ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    if std::fs::metadata(&path)?.len() > max_bytes {
        return Err(io::Error::other("feed is too large"));
    }
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&path)?).map_err(|_| io::Error::other("feed is not json"))?;
    let app_dir = dir.join("apps").join(id);
    if let Some(plats) = v.get_mut("platforms").and_then(|p| p.as_object_mut()) {
        plats.retain(|_, p| {
            let rel = p.get("url").and_then(|u| u.as_str()).and_then(|u| relative(&app_dir, u)).filter(|r| !r.contains('/'));
            match rel {
                Some(r) => {
                    p["url"] = r.into();
                    true
                }
                None => false,
            }
        });
    }
    Ok((serde_json::to_string_pretty(&v).unwrap() + "\n").into_bytes())
}

// ---- PHONE-LOCAL-UPD-2: OS packages from the local repos ---------------------------------------------------------------
//
// A paired device reads BattalionOS itself from its PC the way the PC's own `local` OS channel does (OS-LOCAL-CHANNEL-1): from
// `<repo>/os/<name>.json`. Nothing here knows a platform: `<name>` is whatever feed the device asks for (`android.json` for the
// phone, `latest.json` for a desktop), and the package is any file under `<repo>/os/` with an OS package extension.
//
//   GET /v1/os/<name>.json                 the newest `version` among the served repos' `os/<name>.json`; its relative
//                                          package urls (top-level `url`, `platforms.*.url`) become `/v1/<prefix>os/<path>`
//   GET /v1/os/<path..>                    a package of the shared repo   (`<prefix>` empty)
//   GET /v1/repos/<slug>/os/<path..>       a package of another local repo (`<prefix>` = `repos/<slug>/`)
//
// The device checks what it installs itself (the feed's sha256, and Android checks the signing certificate and versionCode), so
// the PC's repos are served for the OS whatever "Share my local repos" says: that switch is about apps.

/// Where a local repo keeps the OS's feeds and packages.
pub const OS_DIR: &str = "os";
/// The files an OS package route may serve (a feed is served only by [`os_feed`]).
pub const OS_PACKAGE_EXTS: &[&str] = &[".apk", ".msi", ".exe", ".sig", ".minisig", ".sha256"];

/// `url` of a feed in `<repo>/os/` as the PC serves it: `/v1/<prefix>os/<path>` when it is a file under `os/` (relative, or a
/// `file:` url inside it); `None` for anything else (an `https:` url is left to the device to refuse).
fn os_url(r: &Served, url: &str) -> Option<String> {
    let rel = relative(&r.dir.join(OS_DIR), url)?;
    Some(format!("/v1/{}{OS_DIR}/{rel}", r.prefix))
}

/// The OS feed `<name>` (one wire name ending `.json`) across `repos`: the one that offers the highest `version` (on a tie, the
/// earlier repo's), with its package urls rewritten by [`os_url`]. `None` when no repo holds a readable one.
pub fn os_feed(repos: &[Served], name: &str, max_bytes: u64) -> Option<Vec<u8>> {
    if !safe_name(name) || !name.ends_with(".json") {
        return None;
    }
    let mut best: Option<(Option<Version>, serde_json::Value)> = None;
    for r in repos {
        let path = r.dir.join(OS_DIR).join(name);
        if !std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= max_bytes) {
            continue;
        }
        let Some(mut v) = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()).filter(|v| v.is_object()) else { continue };
        let ver = v.get("version").and_then(|x| x.as_str()).and_then(Version::parse);
        if let Some(u) = v.get("url").and_then(|u| u.as_str()).and_then(|u| os_url(r, u)) {
            v["url"] = u.into();
        }
        if let Some(plats) = v.get_mut("platforms").and_then(|p| p.as_object_mut()) {
            for p in plats.values_mut() {
                if let Some(u) = p.get("url").and_then(|u| u.as_str()).and_then(|u| os_url(r, u)) {
                    p["url"] = u.into();
                }
            }
        }
        let better = match &best {
            None => true,
            Some((b, _)) => ver.is_some() && (b.is_none() || ver > *b),
        };
        if better {
            best = Some((ver, v));
        }
    }
    best.map(|(_, v)| (serde_json::to_string_pretty(&v).unwrap() + "\n").into_bytes())
}

/// `<dir>/os/<rel..>`, canonicalised, when every segment is a wire name, the last one has an OS package extension and it is a
/// file that stays inside `<dir>/os`.
pub fn os_file(dir: &Path, rel: &[&str]) -> Option<PathBuf> {
    let last = rel.last()?;
    if !rel.iter().all(|s| safe_name(s)) || !OS_PACKAGE_EXTS.iter().any(|e| last.to_ascii_lowercase().ends_with(e)) {
        return None;
    }
    let root = std::fs::canonicalize(dir.join(OS_DIR)).ok()?;
    let p = std::fs::canonicalize(rel.iter().fold(dir.join(OS_DIR), |p, s| p.join(s))).ok()?;
    (p.starts_with(&root) && p.is_file()).then_some(p)
}

/// `<dir>/apps/<id>/<file>`, canonicalised, when it is a file that stays inside `<dir>`.
pub fn inside(dir: &Path, id: &str, file: &str) -> Option<PathBuf> {
    if !safe_name(id) || !safe_name(file) {
        return None;
    }
    let root = std::fs::canonicalize(dir).ok()?;
    let p = std::fs::canonicalize(dir.join("apps").join(id).join(file)).ok()?;
    (p.starts_with(&root) && p.is_file()).then_some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_names_refuse_traversal() {
        for bad in ["", ".", "..", "../x", "a/b", "a\\b", "C:x", ".hidden", "a b", "%2e%2e"] {
            assert!(!safe_name(bad), "{bad}");
        }
        assert!(safe_name("notes-1.2.0-windows-x64.bosapp.minisig"));
    }

    #[test]
    fn relative_urls_stay_inside_the_base() {
        let base = Path::new("C:/bos/local-repos/my-apps");
        assert_eq!(relative(base, "file:///C:/bos/local-repos/my-apps/apps/x/stable.json").as_deref(), Some("apps/x/stable.json"));
        assert_eq!(relative(base, "file:///c:/BOS/local-repos/my-apps/apps/x/stable.json").as_deref(), Some("apps/x/stable.json"));
        assert_eq!(relative(base, "file:///C:/bos/local-repos/my-apps-2/apps/x/stable.json"), None);
        assert_eq!(relative(base, "file:///C:/bos/local-repos/my-apps/apps/../../x.json"), None);
        assert_eq!(relative(base, "https://example.com/apps/x/stable.json"), None);
        assert_eq!(relative(base, "apps/x/stable.json").as_deref(), Some("apps/x/stable.json"));
        assert_eq!(relative(base, "/etc/passwd"), None);
    }

    /// PHONE-LOCAL-UPD-2: the OS feed is the newest across the repos, its package urls rooted at the repo's `/v1/` place; only
    /// OS package files under `os/` are served.
    #[test]
    fn os_feeds_and_packages_come_from_the_repos_os_folder() {
        let d = tempfile::Builder::new().prefix("bos-osrepo-").tempdir().unwrap();
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        for (dir, v) in [(&a, "0.1.23"), (&b, "0.1.24")] {
            std::fs::create_dir_all(dir.join("os/android")).unwrap();
            std::fs::write(dir.join("os/android/B.apk"), b"apk").unwrap();
            std::fs::write(dir.join("os/notes.txt"), b"x").unwrap();
            std::fs::write(dir.join("os/android.json"), serde_json::json!({"version": v, "url": "android/B.apk", "platforms": {"w": {"url": "x/I.msi"}, "h": {"url": "https://e.com/I.msi"}}}).to_string()).unwrap();
        }
        let repos = vec![
            Served { prefix: String::new(), name: "a".into(), dir: a.clone(), linked: false },
            Served { prefix: "repos/b/".into(), name: "b".into(), dir: b.clone(), linked: false },
        ];
        let v: serde_json::Value = serde_json::from_slice(&os_feed(&repos, "android.json", 1 << 20).unwrap()).unwrap();
        assert_eq!(v["version"], "0.1.24");
        assert_eq!(v["url"], "/v1/repos/b/os/android/B.apk");
        assert_eq!(v["platforms"]["w"]["url"], "/v1/repos/b/os/x/I.msi");
        assert_eq!(v["platforms"]["h"]["url"], "https://e.com/I.msi");
        let v: serde_json::Value = serde_json::from_slice(&os_feed(&repos[..1], "android.json", 1 << 20).unwrap()).unwrap();
        assert_eq!(v["url"], "/v1/os/android/B.apk");
        assert!(os_feed(&repos, "android.json", 10).is_none(), "an oversized feed is not served");
        assert!(os_feed(&repos, "../android.json", 1 << 20).is_none());
        assert!(os_feed(&repos, "missing.json", 1 << 20).is_none());
        assert!(os_file(&a, &["android", "B.apk"]).is_some());
        for bad in [&["notes.txt"][..], &["android.json"], &["..", "os", "android", "B.apk"], &["android", "..", "android", "B.apk"], &[]] {
            assert!(os_file(&a, bad).is_none(), "{bad:?}");
        }
    }

    /// A repo folder holding `apps` as `(id, version)`, each with a stable feed, signed (catalog key) with `key`.
    fn repo(dir: &Path, key: &str, apps: &[(&str, &str)]) {
        let mut list = Vec::new();
        for (id, version) in apps {
            let app = dir.join("apps").join(id);
            std::fs::create_dir_all(&app).unwrap();
            std::fs::write(app.join("stable.json"), serde_json::json!({"version": version, "contract": 1, "platforms": {}}).to_string()).unwrap();
            list.push(serde_json::json!({"id": id, "publicKey": key, "channels": {"stable": format!("apps/{id}/stable.json")}}));
        }
        std::fs::write(dir.join("catalog.json"), serde_json::json!({"schema": 2, "apps": list}).to_string()).unwrap();
    }

    fn listed(view: &CatalogView) -> Vec<(String, String)> {
        let v: serde_json::Value = serde_json::from_slice(&view.body).unwrap();
        v["apps"].as_array().unwrap().iter().map(|e| (e["id"].as_str().unwrap().to_string(), e["channels"]["stable"].as_str().unwrap().to_string())).collect()
    }

    #[test]
    fn a_later_repo_wins_an_id_only_with_a_strictly_newer_version() {
        let root = crate::test_dir::TestDir::new("bos-pcrepo-shadow");
        let (mine, dev) = (root.join("my-apps"), root.join("dev"));
        repo(&mine, "DEVICE", &[("cal", "0.2.1"), ("same", "1.0.0"), ("older", "2.0.0"), ("only-mine", "1.0.0")]);
        repo(&dev, "TEST", &[("cal", "0.3.1"), ("same", "1.0.0"), ("older", "1.9.0"), ("only-dev", "0.1.0")]);
        let repos = vec![
            Served { prefix: String::new(), name: "My apps".into(), dir: mine.clone(), linked: false },
            Served { prefix: format!("{REPOS_PREFIX}dev/"), name: "Dev".into(), dir: dev.clone(), linked: true },
        ];
        let view = catalog_of(&repos, Some("DEVICE"), 1 << 20).unwrap();
        let got = listed(&view);
        let url = |id: &str| got.iter().find(|(i, _)| i == id).map(|(_, u)| u.clone());
        assert_eq!(got.len(), 5, "{got:?}");
        assert_eq!(url("cal").as_deref(), Some("repos/dev/apps/cal/stable.json"), "the newer copy is served");
        assert_eq!(url("same").as_deref(), Some("apps/same/stable.json"), "a tie keeps the earlier repo's");
        assert_eq!(url("older").as_deref(), Some("apps/older/stable.json"), "an older copy never wins");
        assert!(url("only-mine").is_some() && url("only-dev").is_some());
        // Only the served copy's feeds may be fetched.
        assert!(view.feeds.contains_key("repos/dev/cal") && !view.feeds.contains_key("cal"), "{:?}", view.feeds);
        assert!(view.feeds.contains_key("same") && !view.feeds.contains_key("repos/dev/same"));
        // An unreadable feed in the later repo does not displace the earlier entry.
        std::fs::write(dev.join("apps").join("older").join("stable.json"), b"not json").unwrap();
        repo(&dev, "TEST", &[("cal", "0.3.1")]);
        std::fs::write(dev.join("apps").join("cal").join("stable.json"), b"{").unwrap();
        let got = listed(&catalog_of(&repos, Some("DEVICE"), 1 << 20).unwrap());
        assert!(got.iter().any(|(i, u)| i == "cal" && u == "apps/cal/stable.json"), "{got:?}");
    }
}
