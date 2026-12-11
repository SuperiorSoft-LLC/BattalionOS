// SPDX-License-Identifier: MPL-2.0
//! MOD-CATALOG-1: the catalog as a swappable module (`catalog.*`, docs/os-modules.md 14, row 22). The compiled-in 1.0.0 reads the
//! catalog data (the sources, the local repos, the module feeds: all `os.json` `armory.*`, never built in) and gives
//! [`crate::modhost::install_from_index`] its fetch: it reads each module index, downloads the modules it lists, installs only
//! what verifies under the OS key, and swaps a newer one in live. The install engine stays the host's; this module only decides
//! what to fetch and calls it.
//!
//! Verbs (args are JSON objects):
//! - `catalog.sources` -> `{sources, localRepos, moduleFeeds, feeds}` (`feeds` = the module index urls read: `armory.moduleFeeds`,
//!   then `<local repo>/modules-index.json` of every local repo);
//! - `catalog.sync_modules` -> `{feeds: [{feed, error?, modules: [{index, id?, version?, result, error?}]}]}`. `result` is
//!   `swapped` (a newer version installed and now serving), `installed` (installed, not swapped: older than what is
//!   installed or no swapper), `present` (already installed) or `refused` (not signed, another key, tampered, unreachable file).
//!   A feed that cannot be read changes nothing: the serving module keeps serving;
//! - `catalog.last_sync` -> the last `catalog.sync_modules` answer (kept in the slot's state across a swap and a restart).
//!
//! A module installed this way gets NO host-call grant (MOD-PCNOTICES-2): only `modules.grant` gives it one.

use super::{Fetcher, Settings};
use crate::caps::{Caller, CapError};
use crate::modules::{Module, ModuleSettings, Slot};
use crate::Paths;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

pub const PREFIX: &str = "catalog.";
/// Only the OS holds it (an app's manifest cannot claim an `os.` permission, and a module's host call refuses `os.*`).
pub const PERMISSION: &str = "os.catalog";
/// The module index of a local repo, beside `os/latest.json` (LOCAL-REPO-1).
pub const LOCAL_MODULES_INDEX: &str = "modules-index.json";

/// Puts an installed module version live: `(id, version)` -> the version now serving. The OS passes `modhost::swap_installed`
/// over its slots.
pub type Swapper = Arc<dyn Fn(&str, &str) -> Result<String, String> + Send + Sync>;

/// What the module needs to fetch and swap modules: the OS key the modules must verify under, where bytes come from, and the swap.
#[derive(Clone)]
pub struct ModuleSync {
    pub key: String,
    pub fetcher: Arc<dyn Fetcher>,
    pub swapper: Swapper,
}

/// The compiled-in version.
pub struct CatalogModule {
    version: String,
    paths: Paths,
    sync: Option<ModuleSync>,
    /// The last `catalog.sync_modules` answer and the sources last seen: the module's state.
    state: Mutex<Value>,
}

impl CatalogModule {
    pub fn new(version: &str, paths: &Paths, sync: Option<ModuleSync>) -> CatalogModule {
        CatalogModule { version: version.into(), paths: paths.clone(), sync, state: Mutex::new(json!({})) }
    }

    fn st(&self) -> std::sync::MutexGuard<'_, Value> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn sources(&self) -> Value {
        let s = read_settings(&self.paths);
        let feeds = feed_urls(&s);
        json!({
            "sources": s.sources,
            "localRepos": s.local_repos.iter().map(|r| json!({"name": r.name, "path": r.path})).collect::<Vec<_>>(),
            "moduleFeeds": s.module_feeds,
            "feeds": feeds,
        })
    }

    fn sync_modules(&self) -> Result<Value, CapError> {
        let sync = self.sync.as_ref().ok_or_else(|| CapError::new("unavailable", "this catalog has no module fetch"))?;
        let s = read_settings(&self.paths);
        let out: Vec<Value> = feed_urls(&s).iter().map(|url| sync_feed(&self.paths, sync, &s, url)).collect();
        let answer = json!({ "feeds": out });
        self.st()["lastSync"] = answer.clone();
        Ok(answer)
    }
}

impl Module for CatalogModule {
    fn version(&self) -> String {
        self.version.clone()
    }

    fn call(&self, _caller: &Caller, cmd: &str, _args: &Value) -> Result<Value, CapError> {
        match cmd {
            "catalog.sources" => {
                let v = self.sources();
                self.st()["sources"] = v.clone();
                Ok(v)
            }
            "catalog.sync_modules" => self.sync_modules(),
            "catalog.last_sync" => Ok(self.st().get("lastSync").cloned().unwrap_or_else(|| json!({"feeds": []}))),
            _ => Err(CapError::new("unknown", format!("no such command '{cmd}'"))),
        }
    }

    fn export_state(&self) -> Result<Vec<u8>, String> {
        let mut v = self.st().clone();
        v["sources"] = self.sources();
        v["v"] = json!(1);
        Ok(v.to_string().into_bytes())
    }

    fn import_state(&self, state: &[u8]) -> Result<(), String> {
        if state.is_empty() {
            return Ok(());
        }
        let v: Value = serde_json::from_slice(state).map_err(|e| format!("the catalog state is not json: {e}"))?;
        if v["v"].as_u64().unwrap_or(1) > 1 {
            return Err("the catalog state is from a newer version".into());
        }
        *self.st() = v;
        Ok(())
    }
}

/// The OS itself, the one caller that holds [`PERMISSION`].
pub fn os_caller() -> Caller {
    Caller { id: "os".into(), permissions: vec![PERMISSION.into()], user: crate::paths::UserId::owner() }
}

fn slots() -> &'static Mutex<HashMap<PathBuf, Arc<Slot>>> {
    static S: OnceLock<Mutex<HashMap<PathBuf, Arc<Slot>>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The `catalog.` slot of this OS home: made once per process and shared by every caller after that.
pub fn slot(paths: &Paths, sync: Option<ModuleSync>) -> Arc<Slot> {
    let root = paths.root().to_path_buf();
    let key = std::fs::canonicalize(&root).unwrap_or(root);
    let mut g = slots().lock().unwrap_or_else(|p| p.into_inner());
    if let Some(s) = g.get(&key) {
        return s.clone();
    }
    let s = Slot::new(PREFIX, Some(PERMISSION), Arc::new(CatalogModule::new("1.0.0", paths, sync)), ModuleSettings::load(paths)).expect("the catalog module starts");
    s.persist(paths.module_state(PREFIX.trim_end_matches('.')));
    g.insert(key, s.clone());
    s
}

/// MOD-CATALOG-2: what a host does at start. Builds the [`ModuleSync`] (the OS `key`, the armory fetcher: `https:` and `file:`, a
/// loopback `http:` only under `armory.devAllowLoopbackHttp`; the swap over `others` plus the catalog itself) and registers the
/// `catalog.` slot. Without a key nothing could verify a module, so the slot only reports the sources. Returns the slot and the full
/// slot list (`others` + the catalog) for the host's swap capabilities and its boot.
pub fn wire(paths: &Paths, others: &[Arc<Slot>], key: &str) -> (Arc<Slot>, Vec<Arc<Slot>>) {
    let cell: Arc<std::sync::OnceLock<Vec<Arc<Slot>>>> = Arc::new(std::sync::OnceLock::new());
    let sync = (!key.trim().is_empty()).then(|| {
        let s = read_settings(paths);
        let (p, k, c) = (paths.clone(), key.trim().to_string(), cell.clone());
        let swapper: Swapper = Arc::new(move |id, v| crate::modhost::swap_installed(&p, c.get().map(|v| v.as_slice()).unwrap_or(&[]), &k, id, v));
        ModuleSync { key: key.trim().to_string(), fetcher: Arc::new(crate::armory::DefaultFetcher { timeout_ms: s.http_timeout_ms, allow_loopback_http: s.dev_allow_loopback_http }), swapper }
    });
    let has_sync = sync.is_some();
    let catalog = crate::modules::catalog_slot(paths, sync);
    let mut all = others.to_vec();
    all.push(catalog.clone());
    let _ = cell.set(all.clone());
    if !has_sync {
        crate::oslog::line("modules: catalog: no OS key, module feeds are not synced".to_string());
    }
    (catalog, all)
}

/// MOD-CATALOG-2: one `catalog.sync_modules` as the OS, on its own thread (never on start-up's path), the result logged. The caller
/// chooses when: once at start, then on the auto-update timer.
pub fn sync_in_background(catalog: Arc<Slot>, by: &str) -> std::thread::JoinHandle<Option<Value>> {
    let by = by.to_string();
    std::thread::Builder::new().name("bos-module-sync".into()).spawn(move || match catalog.call(&os_caller(), "catalog.sync_modules", &json!({})) {
        Ok(v) => {
            for f in v["feeds"].as_array().into_iter().flatten() {
                let feed = f["feed"].as_str().unwrap_or("");
                match f["error"].as_str() {
                    Some(e) => crate::oslog::line(format!("modules: sync ({by}) {feed}: {e}")),
                    None => {
                        for m in f["modules"].as_array().into_iter().flatten() {
                            crate::oslog::line(format!("modules: sync ({by}) {feed}: {} {} {}{}", m["id"].as_str().unwrap_or("?"), m["version"].as_str().unwrap_or("?"), m["result"].as_str().unwrap_or("?"), m["error"].as_str().map(|e| format!(" ({e})")).unwrap_or_default()));
                        }
                    }
                }
            }
            Some(v)
        }
        Err(e) => {
            crate::oslog::line(format!("modules: sync ({by}): {}", e.message));
            None
        }
    }).expect("the module sync thread starts")
}

/// The `armory` section of os.json (the defaults when it is missing or half written).
fn read_settings(paths: &Paths) -> Settings {
    let root: Value = std::fs::read(paths.os_json()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
    root.get("armory").cloned().and_then(|a| serde_json::from_value(a).ok()).unwrap_or_default()
}

/// The module index urls: the settings' own, then each local repo's `modules-index.json`; no duplicates.
fn feed_urls(s: &Settings) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for u in s.module_feeds.iter().map(|u| u.trim().to_string()).chain(s.local_repos.iter().map(|r| file_url(&PathBuf::from(&r.path).join(LOCAL_MODULES_INDEX)))) {
        if !u.is_empty() && !out.contains(&u) {
            out.push(u);
        }
    }
    out
}

fn file_url(p: &std::path::Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if s.starts_with('/') { format!("file://{s}") } else { format!("file:///{s}") }
}

fn is_absolute_url(u: &str) -> bool {
    u.contains("://") || u.starts_with("file:")
}

/// `rel` against the folder of the index at `base`; an absolute url stays as it is.
fn resolve(base: &str, rel: &str) -> Result<String, String> {
    if is_absolute_url(rel) {
        return Ok(rel.to_string());
    }
    if rel.starts_with('/') || rel.split(['/', '\\']).any(|p| p == ".." || p == ".") {
        return Err(format!("'{rel}' is not a plain relative path"));
    }
    if let Some(dir) = super::file_url_path(base).as_deref().and_then(|p| p.parent()) {
        return Ok(file_url(&dir.join(rel)));
    }
    super::catalog::http_base(base).map(|b| format!("{b}{rel}")).ok_or_else(|| format!("'{rel}' cannot be resolved against {base}"))
}

fn read_url(fetcher: &dyn Fetcher, url: &str, max: u64) -> Result<Vec<u8>, String> {
    let rd = fetcher.open(url).map_err(|e| format!("{url}: {e}"))?;
    let mut buf = Vec::new();
    rd.take(max + 1).read_to_end(&mut buf).map_err(|e| format!("{url}: {e}"))?;
    if buf.len() as u64 > max {
        return Err(format!("{url}: larger than {max} bytes"));
    }
    Ok(buf)
}

/// A dotted version as numbers, for "is this newer".
fn ver(v: &str) -> Vec<u64> {
    v.split(['.', '-', '+']).map(|p| p.parse().unwrap_or(0)).collect()
}

fn sync_feed(paths: &Paths, sync: &ModuleSync, s: &Settings, url: &str) -> Value {
    let fail = |e: String| json!({ "feed": url, "error": e, "modules": [] });
    let text = match read_url(&*sync.fetcher, url, s.max_catalog_bytes).and_then(|b| String::from_utf8(b).map_err(|_| "the module index is not text".to_string())) {
        Ok(t) => t,
        Err(e) => return fail(e),
    };
    let Ok(index) = serde_json::from_str::<Value>(&text) else { return fail("the module index is not JSON".into()) };
    let entries = index["modules"].as_array().cloned().unwrap_or_default();
    // Resolve each entry's urls against the index, and note what the entry is (id, version) from its manifest, for the report and
    // for "is it newer than what is installed".
    let mut keep: Vec<Value> = Vec::new();
    let mut notes: Vec<(usize, Option<(String, String)>)> = Vec::new();
    let mut modules: Vec<Value> = Vec::new();
    let before = crate::modhost::installed(paths);
    for (i, e) in entries.iter().enumerate() {
        let mut e = e.clone();
        let mut bad = None;
        for k in ["wasm", "sig", "pq"] {
            if let Some(u) = e.get(k).and_then(Value::as_str).map(String::from) {
                match resolve(url, &u) {
                    Ok(r) => e[k] = json!(r),
                    Err(why) => bad = Some(why),
                }
            }
        }
        let id_ver = e.get("manifest").and_then(Value::as_str).and_then(|m| crate::modules::manifest::ModuleManifest::parse(m).ok()).map(|m| (m.id, m.version));
        if let Some(why) = bad {
            modules.push(json!({ "index": i, "result": "refused", "error": why }));
            continue;
        }
        notes.push((i, id_ver));
        keep.push(e);
    }
    let max = s.max_package_bytes;
    let fetch = |u: &str| read_url(&*sync.fetcher, u, max);
    let results = crate::modhost::install_from_index(paths, &sync.key, &json!({ "modules": keep }).to_string(), &fetch);
    for ((i, id_ver), r) in notes.into_iter().zip(results) {
        let mut m = json!({ "index": i });
        if let Some((id, v)) = &id_ver {
            m["id"] = json!(id);
            m["version"] = json!(v);
        }
        match r {
            Err(e) => {
                m["result"] = json!("refused");
                m["error"] = json!(e);
            }
            Ok((id, version)) => {
                m["id"] = json!(id);
                m["version"] = json!(version);
                let was_there = before.iter().any(|(i2, v2, _)| *i2 == id && *v2 == version);
                let newest = before.iter().filter(|(i2, _, _)| *i2 == id).map(|(_, v2, _)| ver(v2)).max();
                if was_there {
                    m["result"] = json!("present");
                } else if newest.map(|n| ver(&version) > n).unwrap_or(true) {
                    match (sync.swapper)(&id, &version) {
                        Ok(_) => m["result"] = json!("swapped"),
                        // Installed and verified, but not live (a grant is missing, it was rolled back before, ...): said, not hidden.
                        Err(e) => {
                            m["result"] = json!("installed");
                            m["error"] = json!(e);
                        }
                    }
                } else {
                    m["result"] = json!("installed");
                }
            }
        }
        modules.push(m);
    }
    modules.sort_by_key(|m| m["index"].as_u64().unwrap_or(0));
    json!({ "feed": url, "modules": modules })
}
