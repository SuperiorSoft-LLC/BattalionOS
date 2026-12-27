// SPDX-License-Identifier: MPL-2.0
//! OS-MODULES-1 step 1: the phone's side of the PC notices as a module of the bus (`pcnotices.fetch`, `pcnotices.ack`). The module
//! file holds only the adapter; the work stays in [`super::pcsource`]. Callers (the Android job, `notices_jni.rs`) go through
//! [`slot`], so the version behind `pcnotices.` can be swapped while the OS runs. No behaviour change: same fetch, same ack.

use super::pcsource::{ack_pc_notices, fetch_pc_notices, pc_sources};
use crate::caps::{Caller, CapError};
use crate::modules::{Module, ModuleSettings, Slot};
use crate::Paths;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

pub const VERSION: &str = "1.0.0";
pub const PREFIX: &str = "pcnotices.";
/// Held by the OS shell only (no app manifest can name `os.*`): an app never reads the PC's notices through the bus.
pub const PERMISSION: &str = "os.pcnotices";

/// The compiled-in 1.0.0. State = the notices fetched and not acked yet (`pcnotices.pending`), in the same JSON the wasm module
/// keeps, so a swap either way hands them over. The queue itself stays on the PC (`pcqueue.`), whichever version serves.
pub struct PcNoticesModule {
    paths: Paths,
    pending: Mutex<Vec<(String, String)>>,
}

impl PcNoticesModule {
    pub fn new(paths: Paths) -> PcNoticesModule {
        PcNoticesModule { paths, pending: Mutex::new(Vec::new()) }
    }
}

impl Module for PcNoticesModule {
    fn version(&self) -> String {
        VERSION.into()
    }

    fn call(&self, _caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        match cmd {
            "pcnotices.fetch" => {
                let got = fetch_pc_notices(&self.paths);
                {
                    let mut p = self.pending.lock().unwrap_or_else(|p| p.into_inner());
                    for pc in got.iter().map(|n| n.pc.clone()).collect::<std::collections::BTreeSet<_>>() {
                        p.retain(|(x, _)| *x != pc);
                        p.extend(got.iter().filter(|n| n.pc == pc).map(|n| (pc.clone(), n.notice.id.clone())));
                    }
                }
                Ok(json!({ "notices": serde_json::to_value(got).map_err(|e| CapError::new("internal", e.to_string()))? }))
            }
            "pcnotices.ack" => {
                let pc = args.get("pc").and_then(Value::as_str).ok_or_else(|| CapError::bad_args("pc is required"))?;
                let ids: Vec<String> = args.get("ids").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
                let acked = ack_pc_notices(&self.paths, pc, &ids);
                if acked > 0 {
                    self.pending.lock().unwrap_or_else(|p| p.into_inner()).retain(|(p, i)| !(p == pc && ids.contains(i)));
                }
                Ok(json!({ "acked": acked }))
            }
            "pcnotices.pending" => Ok(json!({ "pending": pending_json(&self.pending.lock().unwrap_or_else(|p| p.into_inner())) })),
            _ => Err(CapError::new("unknown", format!("'{cmd}' is not a pcnotices call"))),
        }
    }

    fn export_state(&self) -> Result<Vec<u8>, String> {
        serde_json::to_vec(&json!({ "v": 1, "pending": pending_json(&self.pending.lock().unwrap_or_else(|p| p.into_inner())) })).map_err(|e| e.to_string())
    }

    fn import_state(&self, state: &[u8]) -> Result<(), String> {
        if state.is_empty() {
            return Ok(());
        }
        let v: Value = serde_json::from_slice(state).map_err(|e| e.to_string())?;
        if v["v"] != 1 {
            return Err(format!("state version {} is not understood", v["v"]));
        }
        let list = v["pending"].as_array().cloned().unwrap_or_default().iter().filter_map(|e| Some((e["pc"].as_str()?.to_string(), e["id"].as_str()?.to_string()))).collect();
        *self.pending.lock().unwrap_or_else(|p| p.into_inner()) = list;
        Ok(())
    }
}

fn pending_json(p: &[(String, String)]) -> Vec<Value> {
    p.iter().map(|(pc, id)| json!({ "pc": pc, "id": id })).collect()
}

fn slots() -> &'static Mutex<HashMap<PathBuf, Arc<Slot>>> {
    static S: OnceLock<Mutex<HashMap<PathBuf, Arc<Slot>>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The one `pcnotices.` slot of this OS home (built on first use, one per home per process, so every caller reaches the same
/// version): the compiled-in 1.0.0 until a signed module file replaces it. Its state is kept in `module-state/pcnotices`.
pub fn slot(paths: &Paths) -> Arc<Slot> {
    let key = std::fs::canonicalize(paths.root()).unwrap_or_else(|_| paths.root().to_path_buf());
    let mut g = slots().lock().unwrap_or_else(|p| p.into_inner());
    if let Some(s) = g.get(&key) {
        return s.clone();
    }
    let s = Slot::new(PREFIX, Some(PERMISSION), Arc::new(PcNoticesModule::new(paths.clone())), ModuleSettings::load(paths)).expect("the pcnotices module starts");
    s.persist(paths.module_state(PREFIX.trim_end_matches('.')));
    g.insert(key, s.clone());
    s
}

/// The OS itself is the caller of its own module.
pub fn os_caller() -> Caller {
    Caller { id: "os".into(), permissions: vec![PERMISSION.into()], user: crate::paths::UserId::owner() }
}

/// The paired PCs as the module needs them (`id`, `name` only: no certificate, endpoint or key leaves the host).
fn pcs(paths: &Paths) -> Value {
    Value::Array(pc_sources(paths).into_iter().map(|s| json!({ "id": s.id, "name": s.name })).collect())
}

/// Fetch through the bus: what `fetch_pc_notices` returns, as JSON (`[]` on any failure).
pub fn fetch_text(paths: &Paths) -> String {
    match slot(paths).call(&os_caller(), "pcnotices.fetch", &json!({ "pcs": pcs(paths) })) {
        Ok(v) => v["notices"].to_string(),
        Err(_) => "[]".into(),
    }
}

/// Ack through the bus: how many the PC removed.
pub fn ack(paths: &Paths, pc: &str, ids: &[String]) -> usize {
    slot(paths).call(&os_caller(), "pcnotices.ack", &json!({ "pc": pc, "ids": ids })).ok().and_then(|v| v["acked"].as_u64()).unwrap_or(0) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_no_paired_pc_fetch_is_empty_and_ack_is_zero_through_the_bus() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().to_path_buf());
        assert_eq!(fetch_text(&paths), "[]");
        assert_eq!(ack(&paths, "nope", &["1".into()]), 0);
        assert_eq!(slot(&paths).version(), VERSION);
    }
}
