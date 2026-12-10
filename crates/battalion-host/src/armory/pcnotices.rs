// SPDX-License-Identifier: MPL-2.0
//! OS-MODULES-1 step 1: the phone's side of the PC notices as a module of the bus (`pcnotices.fetch`, `pcnotices.ack`). The module
//! file holds only the adapter; the work stays in [`super::pcsource`]. Callers (the Android job, `notices_jni.rs`) go through
//! [`slot`], so the version behind `pcnotices.` can be swapped while the OS runs. No behaviour change: same fetch, same ack.

use super::pcsource::{ack_pc_notices, fetch_pc_notices};
use crate::caps::{Caller, CapError};
use crate::modules::{Module, ModuleSettings, Slot};
use crate::Paths;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, OnceLock};

pub const VERSION: &str = "1.0.0";

pub struct PcNoticesModule {
    paths: Paths,
}

impl PcNoticesModule {
    pub fn new(paths: Paths) -> PcNoticesModule {
        PcNoticesModule { paths }
    }
}

impl Module for PcNoticesModule {
    fn version(&self) -> String {
        VERSION.into()
    }

    fn call(&self, _caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        match cmd {
            "pcnotices.fetch" => Ok(json!({ "notices": serde_json::to_value(fetch_pc_notices(&self.paths)).map_err(|e| CapError::new("internal", e.to_string()))? })),
            "pcnotices.ack" => {
                let pc = args.get("pc").and_then(Value::as_str).ok_or_else(|| CapError::bad_args("pc is required"))?;
                let ids: Vec<String> = args.get("ids").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
                Ok(json!({ "acked": ack_pc_notices(&self.paths, pc, &ids) }))
            }
            _ => Err(CapError::new("unknown", format!("'{cmd}' is not a notices call"))),
        }
    }
}

static SLOT: OnceLock<Mutex<Option<(Paths, Arc<Slot>)>>> = OnceLock::new();

/// The one `notices.` slot of this process for OS home `paths` (built on first use; a different home gets a new one).
pub fn slot(paths: &Paths) -> Arc<Slot> {
    let cell = SLOT.get_or_init(|| Mutex::new(None));
    let mut g = cell.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((p, s)) = g.as_ref() {
        if p.root() == paths.root() {
            return s.clone();
        }
    }
    let s = Slot::new("pcnotices.", None, Arc::new(PcNoticesModule::new(paths.clone())), ModuleSettings::load(paths)).expect("the notices module starts");
    *g = Some((paths.clone(), s.clone()));
    s
}

/// The OS itself is the caller of its own module.
pub fn os_caller() -> Caller {
    Caller { id: "os".into(), permissions: Vec::new() }
}

/// Fetch through the bus: what `fetch_pc_notices` returns, as JSON (`[]` on any failure).
pub fn fetch_text(paths: &Paths) -> String {
    match slot(paths).call(&os_caller(), "pcnotices.fetch", &json!({})) {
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
        let dir = std::env::temp_dir().join(format!("bos-pcn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::new(dir.to_string_lossy().to_string());
        assert_eq!(fetch_text(&paths), "[]");
        assert_eq!(ack(&paths, "nope", &["1".into()]), 0);
        assert_eq!(slot(&paths).version(), VERSION);
    }
}
