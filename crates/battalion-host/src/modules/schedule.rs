// SPDX-License-Identifier: MPL-2.0
//! MOD-SCHEDULE-1: `schedule.*` as a swappable module (`schedule.every`, `.cancel`, `.list`, and the host's `.due`, `.next`,
//! `.cancel_app`). The logic is `schedule_logic`, the same source the wasm module is built from; this is the compiled-in 1.0.0
//! around it. State = every registered wake. The OS's timer is NOT here: it stays in the host (`crate::schedule`).

use super::schedule_logic::Logic;
use super::Module;
use crate::caps::{Caller, CapError};
use serde_json::Value;
use std::sync::Mutex;

pub const PREFIX: &str = "schedule.";

pub struct Schedule {
    version: String,
    logic: Mutex<Logic>,
}

impl Schedule {
    pub fn new(version: &str) -> Schedule {
        Schedule { version: version.into(), logic: Mutex::new(Logic::default()) }
    }
}

impl Module for Schedule {
    fn version(&self) -> String {
        self.version.clone()
    }

    fn call(&self, caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        self.logic.lock().unwrap_or_else(|p| p.into_inner()).call(&caller.id, cmd, args).map_err(|(code, msg)| CapError::new(code, msg))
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
