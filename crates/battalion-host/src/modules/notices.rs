// SPDX-License-Identifier: MPL-2.0
//! OS-MODULES-1, first module: the Notifications API (`notices.post`, `notices.list`, `notices.ack`). One queue, one owner.
//! State = the queue as JSON, so a new version takes over what the old one holds.

use super::Module;
use crate::caps::{Caller, CapError};
use serde_json::{json, Value};
use std::sync::Mutex;

pub const PREFIX: &str = "notices.";

pub struct Notices {
    version: String,
    items: Mutex<(u64, Vec<Value>)>,
}

impl Notices {
    pub fn new(version: &str) -> Notices {
        Notices { version: version.into(), items: Mutex::new((0, Vec::new())) }
    }
}

impl Module for Notices {
    fn version(&self) -> String {
        self.version.clone()
    }

    fn call(&self, _caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        let mut g = self.items.lock().unwrap_or_else(|p| p.into_inner());
        match cmd {
            "notices.post" => {
                let title = args.get("title").and_then(Value::as_str).filter(|t| !t.trim().is_empty()).ok_or_else(|| CapError::bad_args("title is required"))?;
                g.0 += 1;
                let id = g.0;
                g.1.push(json!({ "id": id, "title": title, "body": args.get("body").cloned().unwrap_or(Value::Null) }));
                Ok(json!({ "id": id }))
            }
            "notices.list" => Ok(json!({ "notices": g.1.clone(), "seq": g.0 })),
            "notices.ack" => {
                let id = args.get("id").and_then(Value::as_u64).ok_or_else(|| CapError::bad_args("id is required"))?;
                let before = g.1.len();
                g.1.retain(|n| n["id"] != id);
                Ok(json!({ "removed": before - g.1.len() }))
            }
            _ => Err(CapError::new("unknown", format!("'{cmd}' is not a notices call"))),
        }
    }

    fn export_state(&self) -> Result<Vec<u8>, String> {
        let g = self.items.lock().unwrap_or_else(|p| p.into_inner());
        serde_json::to_vec(&json!({ "v": 1, "next": g.0, "items": g.1 })).map_err(|e| e.to_string())
    }

    fn import_state(&self, state: &[u8]) -> Result<(), String> {
        if state.is_empty() {
            return Ok(());
        }
        let v: Value = serde_json::from_slice(state).map_err(|e| e.to_string())?;
        if v["v"] != 1 {
            return Err(format!("state version {} is not understood", v["v"]));
        }
        let items = v["items"].as_array().cloned().ok_or("items missing")?;
        *self.items.lock().unwrap_or_else(|p| p.into_inner()) = (v["next"].as_u64().unwrap_or(0), items);
        Ok(())
    }
}
