// SPDX-License-Identifier: MPL-2.0
//! OS-MODULES-1: the Notifications module as core wasm (ABI: docs/plans/OS-MODULES-PLAN.md). JSON in, JSON out, no imports.
//! Calls: `notices.post {title, body?}`, `notices.list`, `notices.ack {id}`. State = the queue as JSON (`export_state` /
//! `import_state`), so a new version takes over what is waiting.
use serde_json::{json, Value};
use std::cell::RefCell;

struct St {
    next: u64,
    items: Vec<Value>,
    input: Vec<u8>,
    out: Vec<u8>,
}

thread_local! { static ST: RefCell<St> = const { RefCell::new(St { next: 0, items: Vec::new(), input: Vec::new(), out: Vec::new() }) }; }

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
        let answer = match cmd.as_str() {
            "notices.post" => match args.get("title").and_then(Value::as_str).filter(|t| !t.trim().is_empty()) {
                Some(title) => {
                    s.next += 1;
                    let id = s.next;
                    s.items.push(json!({ "id": id, "title": title, "body": args.get("body").cloned().unwrap_or(Value::Null) }));
                    // The queue is bounded: the caller may pass `limit` (default 500); the oldest go first.
                    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(500).max(1) as usize;
                    let over = s.items.len().saturating_sub(limit);
                    s.items.drain(..over);
                    json!({ "ok": { "id": id } })
                }
                None => json!({ "err": { "code": "bad_args", "message": "title is required" } }),
            },
            "notices.list" => {
                #[cfg(feature = "v2")]
                let v = json!({ "notices": s.items, "count": s.items.len(), "seq": s.next });
                #[cfg(not(feature = "v2"))]
                let v = json!({ "notices": s.items, "seq": s.next });
                json!({ "ok": v })
            }
            // RELEASE-PREP-0.2.22: a harmless, read-only version probe, so a live swap to 1.1.1 can be seen from outside.
            "notices.info" => json!({ "ok": { "id": "notices", "version": env!("CARGO_PKG_VERSION") } }),
            "notices.ack" => match args.get("id").and_then(Value::as_u64) {
                Some(id) => {
                    let before = s.items.len();
                    s.items.retain(|n| n["id"] != id);
                    json!({ "ok": { "removed": before - s.items.len() } })
                }
                None => json!({ "err": { "code": "bad_args", "message": "id is required" } }),
            },
            other => json!({ "err": { "code": "unknown", "message": format!("'{other}' is not a notices call") } }),
        };
        pack(&mut s, answer)
    })
}

#[no_mangle]
pub extern "C" fn export_state() -> i64 {
    ST.with(|s| {
        let mut s = s.borrow_mut();
        let v = json!({ "v": 1, "next": s.next, "items": s.items });
        pack(&mut s, v)
    })
}

#[no_mangle]
pub extern "C" fn import_state(_ptr: i32, len: i32) -> i32 {
    ST.with(|s| {
        let mut s = s.borrow_mut();
        let Ok(v) = serde_json::from_slice::<Value>(&s.input[..(len as usize).min(s.input.len())]) else { return 1 };
        if v["v"] != 1 {
            return 2;
        }
        s.next = v["next"].as_u64().unwrap_or(0);
        s.items = v["items"].as_array().cloned().unwrap_or_default();
        0
    })
}
