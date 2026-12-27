// SPDX-License-Identifier: MPL-2.0
//! MOD-SCHEDULE-1: the schedule module as core wasm (ABI: docs/os-modules.md section 4). JSON in, JSON out, no imports.
//! The logic is the host's `schedule_logic.rs`, included here so the compiled-in and the wasm module cannot drift apart.
use serde_json::{json, Value};
use std::cell::RefCell;

#[path = "../../../crates/battalion-host/src/modules/schedule_logic.rs"]
mod logic;

struct St {
    logic: logic::Logic,
    input: Vec<u8>,
    out: Vec<u8>,
}

thread_local! { static ST: RefCell<St> = RefCell::new(St { logic: logic::Logic::default(), input: Vec::new(), out: Vec::new() }); }

fn pack(st: &mut St, v: Value) -> i64 {
    st.out = serde_json::to_vec(&v).unwrap_or_default();
    ((st.out.as_ptr() as u64) << 32 | st.out.len() as u64) as i64
}

#[no_mangle]
pub extern "C" fn alloc(n: i32) -> i32 {
    ST.with(|s| {
        let mut s = s.borrow_mut();
        s.input = vec![0; n.max(0) as usize];
        s.input.as_ptr() as i32
    })
}

#[no_mangle]
pub extern "C" fn health() -> i32 {
    0
}

#[no_mangle]
pub extern "C" fn call(ptr: i32, len: i32) -> i64 {
    #[cfg(feature = "bad")]
    {
        let _ = (ptr, len);
        core::arch::wasm32::unreachable();
    }
    #[cfg(not(feature = "bad"))]
    ST.with(|s| {
        let mut s = s.borrow_mut();
        let _ = ptr;
        let req: Value = serde_json::from_slice(&s.input[..(len as usize).min(s.input.len())]).unwrap_or_default();
        let (cmd, args) = (req["cmd"].as_str().unwrap_or("").to_string(), req["args"].clone());
        let caller = req["caller"]["id"].as_str().unwrap_or("").to_string();
        #[allow(unused_mut)]
        let mut answer = match s.logic.call(&caller, &cmd, &args) {
            Ok(v) => json!({ "ok": v }),
            Err((code, message)) => json!({ "err": { "code": code, "message": message } }),
        };
        #[cfg(feature = "v2")]
        if cmd == "schedule.list" {
            if let Some(o) = answer.get_mut("ok").and_then(Value::as_object_mut) {
                o.insert("by".into(), json!("1.2.0"));
            }
        }
        pack(&mut s, answer)
    })
}

#[no_mangle]
pub extern "C" fn export_state() -> i64 {
    ST.with(|s| {
        let mut s = s.borrow_mut();
        let v = s.logic.export();
        pack(&mut s, v)
    })
}

#[no_mangle]
pub extern "C" fn import_state(_ptr: i32, len: i32) -> i32 {
    ST.with(|s| {
        let mut s = s.borrow_mut();
        let Ok(v) = serde_json::from_slice::<Value>(&s.input[..(len as usize).min(s.input.len())]) else { return 1 };
        match s.logic.import(&v) {
            Ok(()) => 0,
            Err(_) => 2,
        }
    })
}
