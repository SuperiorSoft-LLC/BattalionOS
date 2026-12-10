// SPDX-License-Identifier: MPL-2.0
//! Catalog sources, the lenient read of each, the offline cache, and the per-app feed.
//!
//! A source that cannot be read is served from its last good copy (`<home>/catalog/`), and the
//! listing says so. A source that answers with a broken file never replaces a good copy.

use super::*;
use battalion_app_api::{Catalog, CatalogApp, Feed, CONTRACT};

#[derive(Debug, Clone, PartialEq)]
pub struct CatalogEntry {
    pub app: CatalogApp,
    pub source: String,
    /// The app's contract range includes the contract this OS speaks.
    pub compatible: bool,
    /// LOCAL-REPO-1: from a local repo on this machine (signed with this device's local key).
    pub from_local_repo: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Listing {
    pub apps: Vec<CatalogEntry>,
    /// (id or `?`, reason) for entries that did not pass; the others are still listed.
    pub rejected: Vec<(String, String)>,
    /// (source, reason) for sources that could not be read and had no cached copy.
    pub source_errors: Vec<(String, String)>,
    /// Sources served from the cache (stale: the network or the file did not answer).
    pub from_cache: Vec<String>,
    /// PCREPO-4: each paired PC ("Your PC"): online or offline, and whether its list is the last saved one.
    pub pc: Vec<super::PcListing>,
    /// KEY-MISMATCH-UPDATE-1: the entries an earlier source already listed for the same id (they are also in `rejected`).
    /// An installed app is updated from the entry signed by its pinned key, wherever that one is listed; an entry under
    /// another key is offered only as an explicit source switch ([`Armory::source_offers`]).
    pub others: Vec<CatalogEntry>,
}

fn cache_name(key: &str) -> String {
    sha256_hex(key.as_bytes())[..16].to_string()
}

/// SVC-APP-2 (gap 3): the folder of an `http(s)` url (everything up to its last `/`, query and fragment dropped), the base its
/// relative urls resolve against; `None` for any other url (a `file:` source resolves against its folder on disk instead).
pub(crate) fn http_base(url: &str) -> Option<&str> {
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return None;
    }
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let host_end = path.find("://").map(|i| i + 3).and_then(|s| path[s..].find('/').map(|j| s + j))?;
    let cut = path.rfind('/').filter(|c| *c >= host_end)?;
    Some(&path[..=cut])
}

/// SVC-APP-2 (gap 3): a catalog or feed read over `http(s)` may name its channels or packages by a plain path relative to
/// itself (`apps/x/feed.json`, `x-1.0.0.bosapp`), the same shape a linked local repo uses. Only plain relative paths are
/// resolved (no scheme, no leading `/`, no `.` or `..`), so the result is always a file under the same folder of the same host.
/// Text that is not json comes back as it was (the parser says what is wrong).
pub(crate) fn resolve_http_relative(text: String, url: &str, at: &[&str]) -> String {
    let Some(base) = http_base(url) else { return text };
    let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&text) else { return text };
    super::pcsource::resolve_at(&mut v, at, base);
    v.to_string()
}

impl Armory {
    pub(crate) fn catalog_cache_path(&self, source: &str) -> PathBuf {
        self.paths.catalog_dir().join(format!("{}.json", cache_name(source)))
    }
    /// KEY-MISMATCH-UPDATE-1: one cached feed per app, channel AND publisher key, so a feed read from a source signed by another
    /// key (a Dev local repo next to the release catalog) never stands for the installed publisher's offer. An empty key keeps
    /// the old per-channel name.
    pub(crate) fn feed_cache(&self, id: &str, channel: &str, key: &str) -> PathBuf {
        let key = key.trim();
        let name = if key.is_empty() { cache_name(channel) } else { cache_name(&format!("{channel}\n{key}")) };
        self.paths.catalog_dir().join("feeds").join(format!("{id}-{name}.json"))
    }

    fn validators_path(&self) -> PathBuf {
        self.paths.catalog_dir().join("validators.json")
    }

    fn validators(&self) -> std::collections::BTreeMap<String, Validator> {
        store::read_json(&self.validators_path()).ok().flatten().unwrap_or_default()
    }

    /// SOURCES-LIVE-1: remember (or, with empty validators, forget) what the server said about `url`'s copy.
    fn keep_validator(&self, url: &str, v: Validator) {
        let _g = self.validators_gate.lock().unwrap_or_else(|p| p.into_inner());
        let mut all = self.validators();
        let changed = if v.is_empty() { all.remove(url).is_some() } else { all.insert(url.to_string(), v.clone()) != Some(v) };
        if changed {
            let _ = store::write_json(&self.validators_path(), &all);
        }
    }

    /// SOURCES-LIVE-1: read a catalog or feed at `url` and turn it into checked text with `check`; the checked text is kept at
    /// `cache`. With a copy in the cache the read is conditional (`If-None-Match` / `If-Modified-Since`): a `304` serves the
    /// cached copy as current, so an unchanged remote file costs one small answer. A broken answer never replaces the cache
    /// and keeps no validators. Returns the checked value and `true` when the server sent a new body.
    pub(crate) fn read_checked<T>(&self, url: &str, max: u64, what: &'static str, cache: &Path, check: impl Fn(String) -> Result<(String, T)>) -> Result<(T, bool)> {
        let utf8 = |b: Vec<u8>| String::from_utf8(b).map_err(|e| if what == "feed" { ArmoryError::Feed(e.to_string()) } else { ArmoryError::Catalog(e.to_string()) });
        let known = if cache.is_file() { self.validators().remove(url).unwrap_or_default() } else { Validator::default() };
        let got = net::fetch_small_if(&*self.fetcher, url, max, what, &known)?;
        let (bytes, v) = match got {
            Some(fresh) => fresh,
            None => {
                if let Some(Ok((_, t))) = std::fs::read_to_string(cache).ok().map(&check) {
                    return Ok((t, false));
                }
                // The cached copy is gone or no longer reads: ask for the whole file.
                self.keep_validator(url, Validator::default());
                net::fetch_small_if(&*self.fetcher, url, max, what, &Validator::default())?.ok_or_else(|| ArmoryError::Fetch { url: url.into(), reason: "not modified, and no copy is kept".into() })?
            }
        };
        let (text, t) = check(utf8(bytes)?)?;
        let _ = store::write_atomic(cache, text.as_bytes());
        self.keep_validator(url, v);
        Ok((t, true))
    }

    /// Read every source. `Err(Offline)` only when sources are set and none gave anything, not
    /// even from the cache.
    pub fn catalog(&self) -> Result<Listing> {
        let mut out = Listing::default();
        let mut seen = std::collections::BTreeSet::new();
        let mut any = false;
        let sources = self.source_urls();
        for src in &sources {
            let cache = self.catalog_cache_path(src);
            let fresh = self.read_checked(src, self.settings.max_catalog_bytes, "catalog", &cache, |t| {
                // SVC-APP-2 (gap 3): an http catalog's relative channel urls resolve against the catalog's own url.
                let t = resolve_http_relative(t, src, &["apps", "*", "channels", "*"]);
                // CATALOG-FIELDS-1: and its relative screenshot urls the same way.
                let t = resolve_http_relative(t, src, &["apps", "*", "screenshots", "*"]);
                Catalog::parse_lenient(&t).map(|p| (t, p)).map_err(|e| ArmoryError::Catalog(e.to_string()))
            });
            let (apps, bad) = match fresh {
                Ok((parsed, _)) => parsed,
                Err(why) => match std::fs::read_to_string(&cache).ok().and_then(|t| Catalog::parse_lenient(&t).ok()) {
                    Some(parsed) => {
                        out.from_cache.push(src.clone());
                        parsed
                    }
                    None => {
                        out.source_errors.push((src.clone(), why.to_string()));
                        continue;
                    }
                },
            };
            any = true;
            out.rejected.extend(bad.into_iter().map(|(id, e)| (id, e.to_string())));
            for app in apps {
                // PCREPO-4: a `pc://` url belongs to a paired PC's own source only.
                if let Some(u) = app.channels.values().find(|u| u.starts_with(super::pcsource::PC_SCHEME)) {
                    out.rejected.push((app.id.clone(), format!("{src}: channel {u} names a paired PC; only that PC's source may")));
                    continue;
                }
                let compatible = app.contract.min <= CONTRACT && CONTRACT <= app.contract.max;
                if !seen.insert(app.id.clone()) {
                    out.rejected.push((app.id.clone(), format!("already listed by an earlier source (not {src})")));
                    out.others.push(CatalogEntry { app, source: src.clone(), compatible, from_local_repo: false });
                    continue;
                }
                out.apps.push(CatalogEntry { app, source: src.clone(), compatible, from_local_repo: false });
            }
        }
        // PCREPO-4: then each paired PC ("Your PC"), after the remote sources (a remote id wins).
        let before = out.apps.len();
        self.pc_catalog(&mut out, &mut seen);
        // LOCAL-REPO-1: local repos after the remote sources (a remote id wins), read from disk, never cached.
        self.local_catalog(&mut out, &mut seen);
        if !sources.is_empty() && !any && out.apps.len() == before {
            let why = out.source_errors.first().map(|(_, e)| e.clone()).unwrap_or_default();
            return Err(ArmoryError::Offline(why));
        }
        Ok(out)
    }

    /// ARMORY-CHANNEL-SWITCH: the channel names each app's catalog entry lists, from the cached catalogs only (no
    /// network; first source wins, as in [`Armory::catalog`]). An app no cached catalog names is absent.
    pub fn cached_channels(&self) -> std::collections::BTreeMap<String, Vec<String>> {
        let mut out = std::collections::BTreeMap::new();
        for src in &self.source_urls() {
            let Some((apps, _)) = std::fs::read_to_string(self.catalog_cache_path(src)).ok().and_then(|t| Catalog::parse_lenient(&t).ok()) else { continue };
            for app in apps {
                out.entry(app.id.clone()).or_insert_with(|| app.channels.keys().cloned().collect());
            }
        }
        out
    }

    pub fn find(&self, id: &str) -> Result<CatalogEntry> {
        self.paths.app_dir(id)?;
        let listing = self.catalog()?;
        listing.apps.into_iter().find(|e| e.app.id == id).ok_or_else(|| ArmoryError::NotInCatalog(id.into()))
    }

    /// KEY-MISMATCH-UPDATE-1: every entry the sources list for `id`, the listed one first, then the ones an earlier source
    /// shadowed (in source order).
    pub fn entries_of(&self, id: &str) -> Result<Vec<CatalogEntry>> {
        self.paths.app_dir(id)?;
        let l = self.catalog()?;
        let out: Vec<CatalogEntry> = l.apps.into_iter().chain(l.others).filter(|e| e.app.id == id).collect();
        if out.is_empty() {
            return Err(ArmoryError::NotInCatalog(id.into()));
        }
        Ok(out)
    }

    /// KEY-MISMATCH-UPDATE-1: the entry an installed app updates from: the one signed by its pinned key, wherever it is listed.
    /// SIG-ROT-ED-1: None under that key: the entry whose recorded Ed25519 rotation chain leads from the pinned key to its key.
    /// None of either: the listed entry (the update then refuses it with `KeyChanged`, as before).
    pub(crate) fn find_pinned(&self, id: &str, pinned: &str) -> Result<CatalogEntry> {
        let mut all = self.entries_of(id)?;
        let i = if pinned.trim().is_empty() {
            0
        } else {
            all.iter().position(|e| e.app.public_key.trim() == pinned.trim()).or_else(|| all.iter().position(|e| self.key_rotates_to(pinned, &e.app))).unwrap_or(0)
        };
        Ok(all.swap_remove(i))
    }

    /// SIG-ROT-ED-1: does the entry's `publicKeyRotations` chain lead from the `pinned` Ed25519 key to the entry's key, every
    /// record signed by the key it replaces and by the post-quantum key pinned for `pinned` (when one is)? Checks the records
    /// only (no package, no pin moves); the package check follows the chain again before anything is replaced.
    pub(crate) fn key_rotates_to(&self, pinned: &str, app: &CatalogApp) -> bool {
        if pinned.trim().is_empty() || app.public_key_rotations.is_empty() {
            return false;
        }
        sig::ed_chain_end(&self.paths, pinned, &app.public_key_rotations).is_ok_and(|end| sig::key_index(&end.key) == sig::key_index(&app.public_key))
    }

    /// SIG-ROT-OS-1: the publisher key whose cached feed is an installed app's offer, read from the cached catalogs (no
    /// network): the `pinned` key when a cached entry is still signed by it, else the key of a cached entry whose recorded
    /// rotation chain leads from `pinned` to it ([`Armory::key_rotates_to`]), else `pinned`. So after a publisher rotated its
    /// key the list still shows the Update the update would apply, and a stranger's entry never stands for the offer.
    pub(crate) fn offer_key(&self, id: &str, pinned: &str) -> String {
        if pinned.trim().is_empty() {
            return pinned.to_string();
        }
        let apps: Vec<CatalogApp> = self
            .source_urls()
            .iter()
            .filter_map(|src| std::fs::read_to_string(self.catalog_cache_path(src)).ok().and_then(|t| Catalog::parse_lenient(&t).ok()))
            .flat_map(|(apps, _)| apps)
            .filter(|a| a.id == id)
            .collect();
        if apps.iter().any(|a| a.public_key.trim() == pinned.trim()) {
            return pinned.to_string();
        }
        apps.iter().find(|a| self.key_rotates_to(pinned, a)).map(|a| a.public_key.clone()).unwrap_or_else(|| pinned.to_string())
    }

    /// The feed of one app and channel; `true` = served from the cache.
    pub fn feed(&self, app: &CatalogApp, channel: &str) -> Result<(Feed, bool)> {
        let url = app.channels.get(channel).ok_or_else(|| ArmoryError::NoChannel { id: app.id.clone(), channel: channel.into() })?;
        let cache = self.feed_cache(&app.id, channel, &app.public_key);
        let fresh = self.read_checked(url, self.settings.max_feed_bytes, "feed", &cache, |t| {
            // ARMORY-LOCAL-2: a feed read from a file may name its packages by a path relative to itself.
            let t = match file_url_path(url).as_deref().and_then(Path::parent) {
                Some(dir) => super::localrepo::resolve_relative(&t, dir, &["platforms", "*", "url"]),
                // SVC-APP-2 (gap 3): an http feed's relative package urls resolve against the feed's own url.
                None => resolve_http_relative(t, url, &["platforms", "*", "url"]),
            };
            // PCREPO-4: a paired PC's feed names its packages relative to itself, and never another host.
            let t = if url.starts_with(super::pcsource::PC_SCHEME) { super::pcsource::resolve_feed(&t, url)? } else { super::pcsource::no_pc_urls(t)? };
            Feed::parse(&t).map(|f| (t, f)).map_err(|e| ArmoryError::Feed(e.to_string()))
        });
        match fresh {
            Ok((feed, _)) => Ok((feed, false)),
            Err(why) => match std::fs::read_to_string(&cache).ok().and_then(|t| Feed::parse(&t).ok()) {
                Some(feed) => Ok((feed, true)),
                // UPDATE-CHANNELS-2: a channel whose feed is not there (404) says so in plain words.
                None if why.to_string().contains("404") || file_url_path(url).is_some_and(|p| !p.exists()) => Err(ArmoryError::Feed(format!("No builds on the '{channel}' channel of {} yet (its feed {url} is not there)", app.id))),
                None => Err(why),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_base_of_an_http_url_is_its_folder() {
        assert_eq!(http_base("http://127.0.0.1:4100/catalog.json"), Some("http://127.0.0.1:4100/"));
        assert_eq!(http_base("https://example.org/repo/apps/x/feed.json?v=2#a"), Some("https://example.org/repo/apps/x/"));
        assert_eq!(http_base("HTTPS://Example.org/a/b"), Some("HTTPS://Example.org/a/"));
        assert_eq!(http_base("https://example.org"), None, "no path: nothing to be relative to");
        assert_eq!(http_base("file:///C:/repo/catalog.json"), None);
        assert_eq!(http_base("pc://abc/v1/catalog.json"), None);
    }

    #[test]
    fn an_http_catalog_and_feed_resolve_plain_relative_urls_and_nothing_else() {
        let cat = r#"{"schema":2,"apps":[{"id":"a","channels":{"stable":"apps/a/feed.json","beta":"https://other.example/feed.json","bad":"../x.json","rooted":"/etc/x.json"}}]}"#;
        let out: serde_json::Value = serde_json::from_str(&resolve_http_relative(cat.into(), "https://repo.example/r/catalog.json", &["apps", "*", "channels", "*"])).unwrap();
        let ch = &out["apps"][0]["channels"];
        assert_eq!(ch["stable"], "https://repo.example/r/apps/a/feed.json", "the same shape as a linked folder");
        assert_eq!(ch["beta"], "https://other.example/feed.json", "an absolute url stays");
        assert_eq!(ch["bad"], "../x.json", "a parent is never resolved (the parser refuses it)");
        assert_eq!(ch["rooted"], "/etc/x.json");
        let feed = r#"{"version":"1.0.0","platforms":{"windows-x86_64":{"url":"a-1.0.0.bosapp"}}}"#;
        let out: serde_json::Value = serde_json::from_str(&resolve_http_relative(feed.into(), "http://127.0.0.1:1/apps/a/feed.json", &["platforms", "*", "url"])).unwrap();
        assert_eq!(out["platforms"]["windows-x86_64"]["url"], "http://127.0.0.1:1/apps/a/a-1.0.0.bosapp");
        assert_eq!(resolve_http_relative("not json".into(), "http://h/x.json", &["a"]), "not json");
        assert_eq!(resolve_http_relative(feed.into(), "file:///C:/r/feed.json", &["platforms", "*", "url"]), feed, "a file source is not touched here");
    }
}
