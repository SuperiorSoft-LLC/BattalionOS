// SPDX-License-Identifier: MPL-2.0
//! OS-MODULES-1 step 6: modules installed under `<home>/modules/<id>/<version>/` are loaded at start-up and swapped live.
//! [`boot`] gives each slot the highest verified version on disk; [`ModulesCap`] (`modules.status`, `modules.swap`,
//! `modules.rollback`, permission `os.modules`, which no app manifest can name, so only the OS calls it) swaps one while the
//! OS runs. Every file goes through [`crate::armory::modloader::load_signed`] (the OS key) first: nothing unsigned loads.
//! Without the `wasm` feature a module file is refused with a clear message and the compiled-in version keeps serving.

use crate::modules::{Module, Slot};
use crate::armory::modloader::{self, Verified};
use crate::caps::{Caller, CapError, Capability};
use crate::Paths;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const PERMISSION: &str = "os.modules";

/// `1.2.3` as a sortable tuple (a version that does not parse sorts first, so it never wins).
fn ver(v: &str) -> (u64, u64, u64) {
    let mut p = v.split('.').map(|x| x.parse::<u64>().unwrap_or(0));
    (p.next().unwrap_or(0), p.next().unwrap_or(0), p.next().unwrap_or(0))
}

/// The sha256 (hex) of the `module.wasm` file the slot serves now (`<home>/modules/<id>/<version>/`), or null when the compiled-in
/// version serves. Desktop and phone report it the same way, so one module on both is a comparison of two strings.
fn served_sha256(paths: &Paths, slot: &Slot) -> Value {
    use sha2::{Digest, Sha256};
    let id = slot.prefix().trim_end_matches('.');
    let file = paths.modules_dir().join(id).join(slot.version()).join("module.wasm");
    match std::fs::read(file) {
        Ok(b) => Value::String(Sha256::digest(&b).iter().map(|x| format!("{x:02x}")).collect()),
        Err(_) => Value::Null,
    }
}

/// The installed `(id, version, dir)`, oldest first.
pub fn installed(paths: &Paths) -> Vec<(String, String, PathBuf)> {
    let mut out = Vec::new();
    let Ok(ids) = std::fs::read_dir(paths.modules_dir()) else { return out };
    for id in ids.flatten().filter(|e| e.path().is_dir() && !e.file_name().to_string_lossy().starts_with('.')) {
        let Ok(vs) = std::fs::read_dir(id.path()) else { continue };
        for v in vs.flatten().filter(|e| e.path().is_dir() && !e.file_name().to_string_lossy().starts_with('.')) {
            out.push((id.file_name().to_string_lossy().into(), v.file_name().to_string_lossy().into(), v.path()));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0).then(ver(&a.1).cmp(&ver(&b.1))));
    out
}

#[cfg(feature = "wasm")]
fn make(v: &Verified, slot: &Slot) -> Result<Arc<dyn Module>, String> {
    // MOD-HOSTCALL-1: its host calls run as `module:<id>` with the permissions its signed manifest declares (and the OS granted).
    // UR-6: and as the person this instance serves.
    let who = slot.host().map(|bus| crate::hostcall::HostAccess { bus, id: v.manifest.id.clone(), prefix: v.manifest.prefix.clone(), declared: v.manifest.permissions.clone(), user: slot.user() });
    let module: Arc<dyn Module> = Arc::new(crate::modules::wasm::WasmModuleImpl::with_host(&v.manifest.version, &v.bytes, slot.settings(), who.clone())?);
    // MOD-SYNC-2: the slot's owner may wrap every version it serves (settings passed in, fallback, canary).
    Ok(slot.adapt(module, who.as_ref()))
}

#[cfg(not(feature = "wasm"))]
fn make(_v: &Verified, _slot: &Slot) -> Result<Arc<dyn Module>, String> {
    Err("this build has no wasm runtime (cargo feature `wasm`), so the compiled-in module keeps serving".into())
}

/// Verify `<home>/modules/<id>/<version>` and swap it into the slot whose prefix its manifest names.
pub fn swap_installed(paths: &Paths, slots: &[Arc<Slot>], key: &str, id: &str, version: &str) -> Result<String, String> {
    if !battalion_app_api::manifest::valid_id(id) || version.contains(['/', '\\']) || version.contains("..") {
        return Err("the module id or version is not valid".into());
    }
    let dir = paths.modules_dir().join(id).join(version);
    let v = modloader::load_signed(paths, &dir, key)?;
    if v.manifest.id != id || v.manifest.version != version {
        return Err("module.json does not match its folder".into());
    }
    let slot = slots.iter().find(|s| s.prefix() == v.manifest.prefix).ok_or_else(|| format!("no slot serves '{}'", v.manifest.prefix))?;
    // MOD-PCNOTICES-2: a module whose host-call permissions are not all granted is refused here; the serving version stays.
    if !v.manifest.permissions.is_empty() {
        match slot.host() {
            Some(bus) => bus.check_declared(&v.manifest.id, &v.manifest.permissions)?,
            None => return Err("the module declares permissions but this slot has no module bus".into()),
        }
    }
    // UR-6: a module that keeps a person's state apart cannot be served by a slot that has one instance for everyone.
    if v.manifest.state_scope == crate::modules::manifest::StateScope::User && !slot.is_per_user() {
        return Err(format!("'{id}' declares stateScope user but the '{}' slot serves one instance for everyone", v.manifest.prefix));
    }
    // UR-6: the swap reaches every instance of the slot (built first, switched together; one refusal leaves all as they were).
    let v = Arc::new(v);
    slot.swap_with(Arc::new(move |s: &Slot| make(&v, s))).map_err(|e| e.to_string())?;
    Ok(slot.version())
}

/// At start: for each installed module id, the highest version that verifies and swaps in. A refusal is logged and the
/// compiled-in (or older) version keeps serving. Returns `(id, version, result)` for each try.
pub fn boot(paths: &Paths, slots: &[Arc<Slot>], key: &str) -> Vec<(String, String, Result<String, String>)> {
    let all = installed(paths);
    let mut out = Vec::new();
    let mut ids: Vec<&String> = all.iter().map(|a| &a.0).collect();
    ids.dedup();
    for id in ids {
        // newest first: the first that loads wins
        for (_, version, _) in all.iter().filter(|a| &a.0 == id).rev() {
            let r = swap_installed(paths, slots, key, id, version);
            if let Err(e) = &r {
                crate::oslog::line(format!("modules: {id} {version}: {e}"));
            }
            let ok = r.is_ok();
            out.push((id.clone(), version.clone(), r));
            if ok {
                break;
            }
        }
    }
    out
}

/// All three files of a module version are there: `module.json`, the entry it names, and that entry's `.minisig`.
fn complete(dir: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(dir.join("module.json")) else { return false };
    let Ok(m) = crate::modules::manifest::ModuleManifest::parse(&text) else { return false };
    dir.join(&m.entry).is_file() && dir.join(format!("{}.minisig", m.entry)).is_file()
}

/// The folder has its manifest and entry file but no `.minisig`: a module that was never signed.
fn unsigned(dir: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(dir.join("module.json")) else { return false };
    let Ok(m) = crate::modules::manifest::ModuleManifest::parse(&text) else { return false };
    dir.join(&m.entry).is_file() && !dir.join(format!("{}.minisig", m.entry)).is_file()
}

/// One look at `<home>/modules`: every version not tried before that is newer than what its slot serves is verified and
/// swapped in. A refusal is logged once. Returns what was tried.
pub fn scan(paths: &Paths, slots: &[Arc<Slot>], key: &str, tried: &mut std::collections::BTreeSet<(String, String)>) -> Vec<(String, String, Result<String, String>)> {
    let mut out = Vec::new();
    for (id, version, dir) in installed(paths) {
        if tried.contains(&(id.clone(), version.clone())) {
            continue;
        }
        let Some(slot) = slots.iter().find(|s| s.prefix() == format!("{id}.")) else { continue };
        if ver(&version) <= ver(&slot.version()) {
            continue;
        }
        // a half-written folder (an installer still copying) is not tried yet: it is looked at again next period
        if !complete(&dir) {
            if !tried.contains(&(id.clone(), format!("unsigned:{version}"))) && unsigned(&dir) {
                tried.insert((id.clone(), format!("unsigned:{version}")));
                crate::oslog::line(format!("modules: {id} {version}: not loaded: not signed"));
            }
            continue;
        }
        tried.insert((id.clone(), version.clone()));
        let r = swap_installed(paths, slots, key, &id, &version);
        crate::oslog::line(format!("modules: {id} {version}: {}", r.as_ref().map(|s| format!("serving {s}")).unwrap_or_else(|e| format!("not loaded ({e})"))));
        out.push((id, version, r));
    }
    out
}

/// The watcher: a thread that calls [`scan`] every `every_ms` (os.json `modules.watchMs`). A new version dropped into
/// `<home>/modules` is live in the running OS within one period; the slot's own rollback guards it.
pub fn watch(paths: Paths, slots: Vec<Arc<Slot>>, key: String, every_ms: u64) {
    if every_ms == 0 || key.is_empty() {
        return;
    }
    let _ = std::thread::Builder::new().name("bos-modules".into()).spawn(move || {
        let mut tried = std::collections::BTreeSet::new();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(every_ms));
            scan(&paths, &slots, &key, &mut tried);
        }
    });
}

/// TEST HOMES ONLY: a headless way to call the OS's module calls. A test (or `adb shell run-as` on a debuggable phone build)
/// writes `<home>/test-probe/<rid>.json` = `{"cmd":"notices.post","args":{...}}`; within `probeMs` the OS makes the call as the
/// OS itself, writes `<rid>.out.json` = `{"ok":<value>}` or `{"error":{"code","message"}}` and removes the request. Off unless
/// os.json `modules.probeMs` > 0, and never in the default home (the person's own).
pub fn probe(paths: Paths, caps: Vec<Arc<dyn crate::caps::Capability>>, every_ms: u64) {
    if every_ms == 0 || !modloader::is_test_home(&paths) {
        return;
    }
    let _ = std::thread::Builder::new().name("bos-probe".into()).spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_millis(every_ms));
        probe_once(&paths, &caps);
    });
}

/// Answer every pending request of `<home>/test-probe/` once. Returns how many were answered.
pub fn probe_once(paths: &Paths, caps: &[Arc<dyn crate::caps::Capability>]) -> usize {
    let dir = paths.test_probe_dir();
    let Ok(rd) = std::fs::read_dir(&dir) else { return 0 };
    let me = Caller { id: "os".into(), permissions: vec![PERMISSION.into()], user: crate::paths::UserId::owner() };
    let mut n = 0;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(rid) = name.strip_suffix(".json").filter(|r| !r.ends_with(".out") && !r.is_empty() && r.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')) else { continue };
        let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
        let Ok(req) = serde_json::from_str::<Value>(&text) else { continue }; // half-written: looked at again next period
        let cmd = req.get("cmd").and_then(Value::as_str).unwrap_or("");
        let args = req.get("args").cloned().unwrap_or(json!({}));
        let out = match caps.iter().find(|c| cmd.starts_with(c.prefix())) {
            None => json!({"error": {"code": "unknown", "message": format!("no capability serves '{cmd}'")}}),
            Some(c) => match c.call(&me, cmd, &args) {
                Ok(v) => json!({ "ok": v }),
                Err(er) => json!({"error": {"code": er.code, "message": er.message}}),
            },
        };
        let tmp = dir.join(format!("{rid}.out.tmp"));
        if std::fs::write(&tmp, out.to_string()).is_ok() && std::fs::rename(&tmp, dir.join(format!("{rid}.out.json"))).is_ok() {
            let _ = std::fs::remove_file(e.path());
            n += 1;
        }
    }
    n
}

/// The files of one module version, as they come from the bundle or the feed.
pub struct ModuleFiles {
    pub manifest_json: String,
    pub wasm: Vec<u8>,
    pub minisig: String,
    pub pq: Option<String>,
}

/// OS-MODULES-1 step 5: put one module version under `<home>/modules/<id>/<version>` ONLY if it verifies under the OS key.
/// The files are staged in `<home>/modules-staging` (outside the folder the watcher reads), checked with `load_signed`,
/// then moved in whole, so the watcher never sees a half-written or unsigned folder. An already installed version is left.
pub fn install_module(paths: &Paths, key: &str, f: &ModuleFiles) -> Result<(String, String), String> {
    let m = crate::modules::manifest::ModuleManifest::parse(&f.manifest_json)?;
    if !battalion_app_api::manifest::valid_id(&m.id) || m.version.contains(['/', '\\']) || m.version.contains("..") || m.entry.contains(['/', '\\']) || m.entry.contains("..") {
        return Err("the module id, version or entry is not valid".into());
    }
    let dest = paths.modules_dir().join(&m.id).join(&m.version);
    if dest.exists() {
        return Ok((m.id, m.version));
    }
    let stage = paths.modules_staging_dir().join(format!("{}-{}-{}", m.id, m.version, std::process::id()));
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
    let r = (|| {
        std::fs::write(stage.join("module.json"), &f.manifest_json).map_err(|e| e.to_string())?;
        std::fs::write(stage.join(&m.entry), &f.wasm).map_err(|e| e.to_string())?;
        std::fs::write(stage.join(format!("{}.minisig", m.entry)), &f.minisig).map_err(|e| e.to_string())?;
        if let Some(pq) = &f.pq {
            std::fs::write(stage.join(format!("{}.pq", m.entry)), pq).map_err(|e| e.to_string())?;
        }
        modloader::load_signed(paths, &stage, key)?;
        std::fs::create_dir_all(dest.parent().unwrap()).map_err(|e| e.to_string())?;
        std::fs::rename(&stage, &dest).map_err(|e| e.to_string())
    })();
    if r.is_err() {
        let _ = std::fs::remove_dir_all(&stage);
    }
    r.map(|_| (m.id, m.version))
}

/// First start: lay down the modules the OS carries (`<bundle>/<id>/<version>/{module.json,module.wasm,module.wasm.minisig}`)
/// that are not installed yet. A folder that does not verify is skipped with its reason.
pub fn lay_down_bundled(paths: &Paths, key: &str, bundle: &std::path::Path) -> Vec<(String, Result<(String, String), String>)> {
    lay_down_bundled_with(paths, key, bundle, &crate::hostcall::HostBus::new(paths))
}

/// [`lay_down_bundled`] with the OS's own bus. The grant policy (MOD-PCNOTICES-2): a module laid down from the bundle (so it is
/// carried by this OS) that verified under the OS key is granted the non-privileged permissions its signed `module.json` declares,
/// at lay-down, recorded with the source `bundled`. Only when it is newly installed: a version already there keeps the grants
/// as they are now (a revoke stays revoked). A module installed any other way (`install_from_index`, a dropped folder) gets none.
pub fn lay_down_bundled_with(paths: &Paths, key: &str, bundle: &std::path::Path, bus: &crate::hostcall::HostBus) -> Vec<(String, Result<(String, String), String>)> {
    let mut out = Vec::new();
    let Ok(ids) = std::fs::read_dir(bundle) else { return out };
    for id in ids.flatten().filter(|e| e.path().is_dir() && !e.file_name().to_string_lossy().starts_with('.')) {
        let Ok(vs) = std::fs::read_dir(id.path()) else { continue };
        for v in vs.flatten().filter(|e| e.path().is_dir() && !e.file_name().to_string_lossy().starts_with('.')) {
            let d = v.path();
            let label = format!("{}/{}", id.file_name().to_string_lossy(), v.file_name().to_string_lossy());
            let r = (|| {
                let manifest_json = std::fs::read_to_string(d.join("module.json")).map_err(|e| format!("module.json: {e}"))?;
                let m = crate::modules::manifest::ModuleManifest::parse(&manifest_json)?;
                Ok(ModuleFiles {
                    wasm: std::fs::read(d.join(&m.entry)).map_err(|e| format!("{}: {e}", m.entry))?,
                    minisig: std::fs::read_to_string(d.join(format!("{}.minisig", m.entry))).map_err(|_| "the module is not signed (no .minisig)".to_string())?,
                    pq: std::fs::read_to_string(d.join(format!("{}.pq", m.entry))).ok(),
                    manifest_json,
                })
                .and_then(|f| {
                    let fresh = !paths.modules_dir().join(&m.id).join(&m.version).exists();
                    let done = install_module(paths, key, &f)?;
                    if fresh && !m.permissions.is_empty() {
                        bus.grant_bundled(&m.id, &m.permissions).map_err(|e| format!("installed, but the grants were not saved: {}", e.message))?;
                    }
                    Ok(done)
                })
            })();
            out.push((label, r));
        }
    }
    out
}

/// The OS feed's module list: `{"modules":[{"manifest": "<module.json text>", "wasm": "<url>", "sig": "<url>", "pq": "<url>"?}]}`.
/// `fetch` gets each url (the Packages module's HTTP; injected so this has no network of its own). Each entry goes through
/// [`install_module`]; one bad entry never stops the rest. The running OS's watcher then swaps what was installed.
pub fn install_from_index(paths: &Paths, key: &str, index_json: &str, fetch: &dyn Fn(&str) -> Result<Vec<u8>, String>) -> Vec<Result<(String, String), String>> {
    let Ok(v) = serde_json::from_str::<Value>(index_json) else { return vec![Err("the module list is not JSON".into())] };
    let text = |b: Vec<u8>| String::from_utf8(b).map_err(|_| "not text".to_string());
    v["modules"].as_array().cloned().unwrap_or_default().iter().map(|e| {
        let url = |k: &str| e.get(k).and_then(Value::as_str).map(String::from);
        let (Some(manifest_json), Some(w), Some(sg)) = (url("manifest"), url("wasm"), url("sig")) else { return Err("a module entry needs manifest, wasm and sig".to_string()) };
        let pq = match url("pq") {
            Some(u) => Some(text(fetch(&u)?)?),
            None => None,
        };
        install_module(paths, key, &ModuleFiles { manifest_json, wasm: fetch(&w)?, minisig: text(fetch(&sg)?)?, pq })
    }).collect()
}

/// The OS's own control of the module host: `modules.status`, `modules.swap {id, version}`, `modules.rollback {prefix}`, and with
/// the bus (MOD-HOSTCALL-1) `modules.grants`, `modules.grant {id, permissions}`, `modules.revoke {id, permissions?}`.
pub struct ModulesCap {
    paths: Paths,
    slots: Vec<Arc<Slot>>,
    key: String,
    bus: Option<Arc<crate::hostcall::HostBus>>,
}

impl ModulesCap {
    pub fn new(paths: Paths, slots: Vec<Arc<Slot>>, key: String) -> ModulesCap {
        ModulesCap { paths, slots, key, bus: None }
    }

    /// MOD-HOSTCALL-1: also grant and revoke the modules' host-call permissions on `bus`.
    pub fn with_bus(mut self, bus: Arc<crate::hostcall::HostBus>) -> ModulesCap {
        self.bus = Some(bus);
        self
    }
}

impl Capability for ModulesCap {
    fn prefix(&self) -> &'static str {
        "modules."
    }
    fn permission(&self) -> Option<&'static str> {
        Some(PERMISSION)
    }
    fn call(&self, _caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        let s = |k: &str| args.get(k).and_then(Value::as_str).map(String::from);
        match cmd {
            "modules.status" => Ok(json!({ "modules": self.slots.iter().map(|s| json!({ "prefix": s.prefix(), "version": s.version(), "previous": s.previous(), "sha256": served_sha256(&self.paths, s), "stateScope": s.scope_name(), "instances": s.instance_users() })).collect::<Vec<_>>() })),
            "modules.swap" => {
                let (Some(id), Some(version)) = (s("id"), s("version")) else { return Err(CapError::bad_args("id and version are required")) };
                swap_installed(&self.paths, &self.slots, &self.key, &id, &version).map(|v| json!({ "version": v })).map_err(|e| CapError::new("refused", e))
            }
            "modules.rollback" => {
                let prefix = s("prefix").ok_or_else(|| CapError::bad_args("prefix is required"))?;
                let slot = self.slots.iter().find(|x| x.prefix() == prefix).ok_or_else(|| CapError::new("unknown", "no such slot"))?;
                slot.rollback().map(|_| json!({ "version": slot.version() })).map_err(|e| CapError::new("refused", e.to_string()))
            }
            "modules.grants" | "modules.grant" | "modules.revoke" => {
                let bus = self.bus.as_ref().ok_or_else(|| CapError::new("unavailable", "this OS has no module bus"))?;
                if cmd == "modules.grants" {
                    return Ok(json!({ "grants": bus.all_grants(), "sources": bus.all_sources() }));
                }
                let id = s("id").ok_or_else(|| CapError::bad_args("id is required"))?;
                let perms: Vec<String> = match args.get("permissions") {
                    None | Some(Value::Null) => Vec::new(),
                    Some(Value::Array(a)) => a.iter().map(|p| p.as_str().map(String::from).ok_or_else(|| CapError::bad_args("permissions are strings"))).collect::<Result<_, _>>()?,
                    Some(_) => return Err(CapError::bad_args("permissions is a list")),
                };
                if cmd == "modules.grant" {
                    if perms.is_empty() {
                        return Err(CapError::bad_args("permissions is required"));
                    }
                    bus.grant(&id, &perms)
                } else {
                    bus.revoke(&id, &perms)
                }
                .map(|now| json!({ "id": id, "granted": now }))
            }
            _ => Err(CapError::new("unknown", format!("'{cmd}' is not a modules call"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::armory::devicekey::DeviceKey;

    fn json(version: &str) -> String {
        format!(r#"{{"id":"notices","version":"{version}","category":"notifications","prefix":"notices.","provides":[{{"api":"bos.notices","version":"1.0.0"}}],"runtime":"wasm","entry":"module.wasm"}}"#)
    }
    fn files(key: &DeviceKey, version: &str, tamper: bool) -> ModuleFiles {
        let wasm = b"\0asm\x01\0\0\0".to_vec();
        let minisig = key.sign(&wasm, "t");
        ModuleFiles { manifest_json: json(version), wasm: if tamper { b"\0asm\x01\0\0\0evil".to_vec() } else { wasm }, minisig, pq: None }
    }
    fn home(name: &str) -> (crate::test_dir::TestDir, Paths) {
        let root = crate::test_dir::TestDir::new(&format!("bos-modhost-{name}"));
        let paths = Paths::new(root.join("home"));
        paths.ensure().unwrap();
        (root, paths)
    }

    #[test]
    fn a_probe_request_is_answered_and_a_half_written_one_waits() {
        struct Echo;
        impl crate::caps::Capability for Echo {
            fn prefix(&self) -> &'static str { "echo." }
            fn permission(&self) -> Option<&'static str> { None }
            fn call(&self, _c: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
                if cmd == "echo.fail" { Err(CapError::new("refused", "no")) } else { Ok(json!({"cmd": cmd, "args": args})) }
            }
        }
        let (_r, paths) = home("probe");
        let caps: Vec<Arc<dyn crate::caps::Capability>> = vec![Arc::new(Echo)];
        let dir = paths.root().join("test-probe");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a1.json"), r#"{"cmd":"echo.say","args":{"x":1}}"#).unwrap();
        std::fs::write(dir.join("a2.json"), r#"{"cmd":"echo.fail"}"#).unwrap();
        std::fs::write(dir.join("a3.json"), r#"{"cmd":"echo.sa"#).unwrap(); // half written
        std::fs::write(dir.join("a4.json"), r#"{"cmd":"zzz.x"}"#).unwrap();
        assert_eq!(probe_once(&paths, &caps), 3);
        let out = |r: &str| serde_json::from_str::<Value>(&std::fs::read_to_string(dir.join(format!("{r}.out.json"))).unwrap()).unwrap();
        assert_eq!(out("a1")["ok"]["args"]["x"], 1);
        assert_eq!(out("a2")["error"]["code"], "refused");
        assert_eq!(out("a4")["error"]["code"], "unknown");
        assert!(!dir.join("a1.json").exists() && dir.join("a3.json").exists() && !dir.join("a3.out.json").exists());
    }

    #[test]
    fn a_half_written_folder_is_not_complete_and_is_ignored_while_staging() {
        let (_r, paths) = home("half");
        let dir = paths.root().join("modules/notices/1.9.0");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!complete(&dir), "empty folder");
        std::fs::write(dir.join("module.json"), json("1.9.0")).unwrap();
        assert!(!complete(&dir), "manifest only");
        std::fs::write(dir.join("module.wasm"), b"x").unwrap();
        assert!(!complete(&dir), "no signature yet");
        std::fs::write(dir.join("module.wasm.minisig"), b"x").unwrap();
        assert!(complete(&dir));
        std::fs::create_dir_all(paths.root().join("modules/notices/.stage-1")).unwrap();
        assert_eq!(installed(&paths).len(), 1, "a dot-folder is a staging folder, never a version");
    }

    #[test]
    fn a_signed_module_is_installed_once_and_a_bad_one_changes_nothing() {
        let (_r, paths) = home("install");
        let key = DeviceKey::generate().unwrap();
        let line = key.public_line();
        assert_eq!(install_module(&paths, &line, &files(&key, "1.2.0", false)).unwrap(), ("notices".into(), "1.2.0".into()));
        assert!(paths.root().join("modules/notices/1.2.0/module.wasm").exists());
        assert!(install_module(&paths, &line, &files(&key, "1.2.0", false)).is_ok(), "the same version again is a no-op");
        let e = install_module(&paths, &line, &files(&key, "1.3.0", true)).unwrap_err();
        assert!(e.contains("refused"), "{e}");
        assert!(!paths.root().join("modules/notices/1.3.0").exists(), "a refused module is not installed");
        assert!(std::fs::read_dir(paths.root().join("modules-staging")).map(|d| d.count()).unwrap_or(0) == 0, "no staging left behind");
        let other = DeviceKey::generate().unwrap();
        assert!(install_module(&paths, &other.public_line(), &files(&key, "1.4.0", false)).is_err(), "a module signed by another key is refused");
        assert_eq!(installed(&paths).len(), 1);
    }

    #[test]
    fn a_feed_with_a_newer_module_installs_it_and_a_bad_signature_is_refused() {
        let (_r, paths) = home("feed");
        let key = DeviceKey::generate().unwrap();
        let line = key.public_line();
        let good = files(&key, "1.2.5", false);
        let bad = files(&key, "1.2.6", true);
        let index = serde_json::json!({"modules": [
            {"manifest": good.manifest_json, "wasm": "u/good.wasm", "sig": "u/good.sig"},
            {"manifest": bad.manifest_json, "wasm": "u/bad.wasm", "sig": "u/bad.sig"},
            {"manifest": json("1.2.7")},
        ]}).to_string();
        let fetch = |u: &str| -> Result<Vec<u8>, String> {
            match u {
                "u/good.wasm" => Ok(good.wasm.clone()),
                "u/good.sig" => Ok(good.minisig.clone().into_bytes()),
                "u/bad.wasm" => Ok(bad.wasm.clone()),
                "u/bad.sig" => Ok(bad.minisig.clone().into_bytes()),
                _ => Err("404".into()),
            }
        };
        let r = install_from_index(&paths, &line, &index, &fetch);
        assert_eq!(r.len(), 3);
        assert!(r[0].is_ok() && r[1].is_err() && r[2].is_err(), "{r:?}");
        let on_disk: Vec<String> = installed(&paths).into_iter().map(|a| a.1).collect();
        assert_eq!(on_disk, vec!["1.2.5".to_string()], "only the verified version is on disk");
        assert!(install_from_index(&paths, &line, "nope", &fetch)[0].is_err());
    }

    #[test]
    fn the_bundle_is_laid_down_at_first_start_and_not_again() {
        let (r, paths) = home("bundle");
        let key = DeviceKey::generate().unwrap();
        let line = key.public_line();
        let b = files(&key, "1.1.0", false);
        let d = r.join("bundle/notices/1.1.0");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("module.json"), &b.manifest_json).unwrap();
        std::fs::write(d.join("module.wasm"), &b.wasm).unwrap();
        std::fs::write(d.join("module.wasm.minisig"), &b.minisig).unwrap();
        let out = lay_down_bundled(&paths, &line, &r.join("bundle"));
        assert!(out.iter().all(|o| o.1.is_ok()), "{out:?}");
        assert!(paths.root().join("modules/notices/1.1.0/module.json").exists());
        assert!(lay_down_bundled(&paths, &DeviceKey::generate().unwrap().public_line(), &r.join("bundle")).iter().all(|o| o.1.is_ok()), "already installed: left alone");
        let (_r2, paths2) = home("bundle2");
        assert!(lay_down_bundled(&paths2, &DeviceKey::generate().unwrap().public_line(), &r.join("bundle"))[0].1.is_err(), "a bundle the key does not verify is skipped");
        assert!(installed(&paths2).is_empty());
    }
}
