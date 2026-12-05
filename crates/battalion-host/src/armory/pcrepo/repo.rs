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

use crate::armory::file_url_path;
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

/// DEV-INSTALL-1: one catalog over every served repo, in order (an id listed by an earlier repo wins). Channel urls are
/// relative to `/v1/` (`<prefix>apps/<id>/<file>.json`); an entry of another local repo also carries `"repo": <its name>`.
/// The trust rule of each repo is the Armory's: the device key, except a linked repo whose entries carry their own key.
pub fn catalog_of(repos: &[Served], key: Option<&str>, max_bytes: u64) -> io::Result<CatalogView> {
    let mut apps = Vec::new();
    let mut feeds = BTreeMap::new();
    let mut ids = BTreeSet::new();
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
            if !trusted || ids.contains(&id) {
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
            if ok {
                if !r.prefix.is_empty() {
                    e["repo"] = r.name.clone().into();
                }
                feeds.insert(format!("{}{id}", r.prefix), files);
                ids.insert(id);
                apps.push(e);
            }
        }
    }
    let body = (serde_json::to_string_pretty(&serde_json::json!({"schema": 2, "apps": apps})).unwrap() + "\n").into_bytes();
    let etag = format!("\"{}\"", Sha256::digest(&body).iter().take(16).map(|b| format!("{b:02x}")).collect::<String>());
    Ok(CatalogView { body, etag, feeds })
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
}
