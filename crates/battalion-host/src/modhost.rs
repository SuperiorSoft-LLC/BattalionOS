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
use std::path::PathBuf;
use std::sync::Arc;

pub const PERMISSION: &str = "os.modules";

/// `1.2.3` as a sortable tuple (a version that does not parse sorts first, so it never wins).
fn ver(v: &str) -> (u64, u64, u64) {
    let mut p = v.split('.').map(|x| x.parse::<u64>().unwrap_or(0));
    (p.next().unwrap_or(0), p.next().unwrap_or(0), p.next().unwrap_or(0))
}

/// The installed `(id, version, dir)`, oldest first.
pub fn installed(paths: &Paths) -> Vec<(String, String, PathBuf)> {
    let mut out = Vec::new();
    let Ok(ids) = std::fs::read_dir(paths.root().join("modules")) else { return out };
    for id in ids.flatten().filter(|e| e.path().is_dir()) {
        let Ok(vs) = std::fs::read_dir(id.path()) else { continue };
        for v in vs.flatten().filter(|e| e.path().is_dir()) {
            out.push((id.file_name().to_string_lossy().into(), v.file_name().to_string_lossy().into(), v.path()));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0).then(ver(&a.1).cmp(&ver(&b.1))));
    out
}

#[cfg(feature = "wasm")]
fn make(v: &Verified, slot: &Slot) -> Result<Arc<dyn Module>, String> {
    Ok(Arc::new(crate::modules::wasm::WasmModuleImpl::new(&v.manifest.version, &v.bytes, &slot.settings())?))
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
    let dir = paths.root().join("modules").join(id).join(version);
    let v = modloader::load_signed(paths, &dir, key)?;
    if v.manifest.id != id || v.manifest.version != version {
        return Err("module.json does not match its folder".into());
    }
    let slot = slots.iter().find(|s| s.prefix() == v.manifest.prefix).ok_or_else(|| format!("no slot serves '{}'", v.manifest.prefix))?;
    let module = make(&v, slot)?;
    slot.swap(module).map_err(|e| e.to_string())?;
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

/// One look at `<home>/modules`: every version not tried before that is newer than what its slot serves is verified and
/// swapped in. A refusal is logged once. Returns what was tried.
pub fn scan(paths: &Paths, slots: &[Arc<Slot>], key: &str, tried: &mut std::collections::BTreeSet<(String, String)>) -> Vec<(String, String, Result<String, String>)> {
    let mut out = Vec::new();
    for (id, version, _) in installed(paths) {
        if tried.contains(&(id.clone(), version.clone())) {
            continue;
        }
        let Some(slot) = slots.iter().find(|s| s.prefix() == format!("{id}.")) else { continue };
        if ver(&version) <= ver(&slot.version()) {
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

/// The OS's own control of the module host: `modules.status`, `modules.swap {id, version}`, `modules.rollback {prefix}`.
pub struct ModulesCap {
    paths: Paths,
    slots: Vec<Arc<Slot>>,
    key: String,
}

impl ModulesCap {
    pub fn new(paths: Paths, slots: Vec<Arc<Slot>>, key: String) -> ModulesCap {
        ModulesCap { paths, slots, key }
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
            "modules.status" => Ok(json!({ "modules": self.slots.iter().map(|s| json!({ "prefix": s.prefix(), "version": s.version(), "previous": s.previous() })).collect::<Vec<_>>() })),
            "modules.swap" => {
                let (Some(id), Some(version)) = (s("id"), s("version")) else { return Err(CapError::bad_args("id and version are required")) };
                swap_installed(&self.paths, &self.slots, &self.key, &id, &version).map(|v| json!({ "version": v })).map_err(|e| CapError::new("refused", e))
            }
            "modules.rollback" => {
                let prefix = s("prefix").ok_or_else(|| CapError::bad_args("prefix is required"))?;
                let slot = self.slots.iter().find(|x| x.prefix() == prefix).ok_or_else(|| CapError::new("unknown", "no such slot"))?;
                slot.rollback().map(|_| json!({ "version": slot.version() })).map_err(|e| CapError::new("refused", e.to_string()))
            }
            _ => Err(CapError::new("unknown", format!("'{cmd}' is not a modules call"))),
        }
    }
}
