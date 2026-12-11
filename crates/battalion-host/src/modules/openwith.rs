// SPDX-License-Identifier: MPL-2.0
//! MOD-OPENWITH-1: "open with" as a swappable module (`openwith.decide`, `openwith.defaults`, `openwith.set`). The logic is
//! `openwith_logic`, the same source the wasm module is built from; this is the compiled-in 1.0.0 around it. State = the
//! remembered default app per extension.

use super::openwith_logic::Logic;
use super::Module;
use crate::caps::{Caller, CapError};
use serde_json::Value;
use std::sync::Mutex;

pub const PREFIX: &str = "openwith.";
/// Only the OS shell holds it (an app's manifest cannot claim an `os.` permission): an app asks the OS to open a file through
/// `os_open_with`, never the module, so no app can rewrite the defaults.
pub const PERMISSION: &str = "os.openwith";

pub struct OpenWith {
    version: String,
    logic: Mutex<Logic>,
}

impl OpenWith {
    pub fn new(version: &str) -> OpenWith {
        OpenWith { version: version.into(), logic: Mutex::new(Logic::default()) }
    }
}

impl Module for OpenWith {
    fn version(&self) -> String {
        self.version.clone()
    }

    fn call(&self, _caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        self.logic.lock().unwrap_or_else(|p| p.into_inner()).call(cmd, args).map_err(|(code, msg)| CapError::new(code, msg))
    }

    fn export_state(&self) -> Result<Vec<u8>, String> {
        serde_json::to_vec(&self.logic.lock().unwrap_or_else(|p| p.into_inner()).export()).map_err(|e| e.to_string())
    }

    fn import_state(&self, state: &[u8]) -> Result<(), String> {
        if state.is_empty() {
            return Ok(());
        }
        let v: Value = serde_json::from_slice(state).map_err(|e| e.to_string())?;
        self.logic.lock().unwrap_or_else(|p| p.into_inner()).import(&v)
    }
}
