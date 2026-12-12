// SPDX-License-Identifier: MPL-2.0
//! MOD-PCNOTICES-2: the phone's side of the PC notices as core wasm (ABI: docs/os-modules.md section 4). JSON in, JSON out.
//! It has ONE way out, the host import `battalion.host_call`, and uses it for ONE thing: `pclink.call` on a paired PC (the device
//! bearer and the pinned TLS stay in the host). It needs the permission `pclink` in its signed module.json AND a grant.
//!
//! Calls: `pcnotices.fetch {pcs: [{id, name}]}` (the paired PCs, passed by the host like openwith's manifests), `pcnotices.ack
//! {pc, ids}`, `pcnotices.pending` (what was fetched and not acked yet). State = that pending list, so a swap keeps it.
use serde_json::{json, Value};
use std::cell::RefCell;

#[link(wasm_import_module = "battalion")]
extern "C" {
    fn host_call(ptr: i32, len: i32) -> i64;
}

#[derive(Default)]
struct St {
    /// `[pc, notice id]` fetched and not acked yet.
    pending: Vec<(String, String)>,
    input: Vec<u8>,
    out: Vec<u8>,
}

thread_local! { static ST: RefCell<St> = RefCell::new(St::default()); }

fn pack(v: Value) -> i64 {
    ST.with(|s| {
        let mut s = s.borrow_mut();
        s.out = serde_json::to_vec(&v).unwrap_or_default();
        ((s.out.as_ptr() as u64) << 32 | s.out.len() as u64) as i64
    })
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

/// One host call. The state is NOT borrowed across it (the host answers through `alloc`).
fn host(cmd: &str, args: Value) -> Result<Value, (String, String)> {
    let req = serde_json::to_vec(&json!({ "cmd": cmd, "args": args })).unwrap_or_default();
    let r = unsafe { host_call(req.as_ptr() as i32, req.len() as i32) };
    let (p, n) = ((r >> 32) as u32 as usize, (r & 0xffff_ffff) as usize);
    let bytes = unsafe { std::slice::from_raw_parts(p as *const u8, n) }.to_vec();
    let v: Value = serde_json::from_slice(&bytes).map_err(|e| ("internal".to_string(), e.to_string()))?;
    match v.get("err") {
        Some(e) => Err((e["code"].as_str().unwrap_or("internal").to_string(), e["message"].as_str().unwrap_or("").to_string())),
        None => Ok(v["ok"].clone()),
    }
}

fn err(code: &str, message: &str) -> Value {
    json!({ "err": { "code": code, "message": message } })
}

fn fetch(args: &Value) -> Value {
    let Some(pcs) = args.get("pcs").and_then(Value::as_array) else { return err("bad_args", "pcs is required (the paired PCs)") };
    let mut notices = Vec::new();
    let mut seen: Vec<(String, Vec<String>)> = Vec::new();
    for pc in pcs {
        let (Some(id), name) = (pc.get("id").and_then(Value::as_str), pc.get("name").and_then(Value::as_str).unwrap_or("")) else { continue };
        match host("pclink.call", json!({ "pc": id, "method": "GET", "path": "v1/notices" })) {
            Ok(a) if a["status"] == 200 => {
                let mut ids = Vec::new();
                for n in a["body"]["notices"].as_array().cloned().unwrap_or_default() {
                    let Some(mut o) = n.as_object().cloned() else { continue };
                    if let Some(nid) = o.get("id").and_then(Value::as_str) {
                        ids.push(nid.to_string());
                    }
                    o.insert("pc".into(), json!(id));
                    o.insert("pcName".into(), json!(name));
                    notices.push(Value::Object(o));
                }
                seen.push((id.to_string(), ids));
            }
            // A PC that refuses, is offline or was unpaired is skipped (its notices come again on the next fetch)...
            Ok(_) => {}
            // ...but a missing permission is a fault of this module's install, never "no notices".
            Err((code, m)) if code == "permission" => return err("permission", &m),
            Err(_) => {}
        }
    }
    ST.with(|s| {
        let mut s = s.borrow_mut();
        for (pc, ids) in seen {
            s.pending.retain(|(p, _)| *p != pc);
            s.pending.extend(ids.into_iter().map(|i| (pc.clone(), i)));
        }
    });
    json!({ "ok": { "notices": notices } })
}

fn ack(args: &Value) -> Value {
    let Some(pc) = args.get("pc").and_then(Value::as_str) else { return err("bad_args", "pc is required") };
    let ids: Vec<String> = args.get("ids").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
    if ids.is_empty() {
        return json!({ "ok": { "acked": 0 } });
    }
    let acked = match host("pclink.call", json!({ "pc": pc, "method": "POST", "path": "v1/notices/ack", "body": { "ids": ids } })) {
        Ok(a) if a["status"] == 200 => a["body"]["acked"].as_u64().unwrap_or(0),
        Err((code, m)) if code == "permission" => return err("permission", &m),
        _ => 0,
    };
    if acked > 0 {
        ST.with(|s| s.borrow_mut().pending.retain(|(p, i)| !(p == pc && ids.contains(i))));
    }
    json!({ "ok": { "acked": acked } })
}

fn pending() -> Value {
    ST.with(|s| {
        let s = s.borrow();
        let list: Vec<Value> = s.pending.iter().map(|(pc, id)| json!({ "pc": pc, "id": id })).collect();
        #[cfg(feature = "v2")]
        let v = json!({ "pending": list, "count": list.len() });
        #[cfg(not(feature = "v2"))]
        let v = json!({ "pending": list });
        json!({ "ok": v })
    })
}

#[no_mangle]
pub extern "C" fn call(_ptr: i32, len: i32) -> i64 {
    #[cfg(feature = "bad")]
    {
        let _ = len;
        core::arch::wasm32::unreachable();
    }
    #[cfg(not(feature = "bad"))]
    {
        // The request is copied out first: the host calls below re-enter `alloc`.
        let req: Value = ST.with(|s| {
            let s = s.borrow();
            serde_json::from_slice(&s.input[..(len as usize).min(s.input.len())]).unwrap_or_default()
        });
        let args = req["args"].clone();
        let answer = match req["cmd"].as_str().unwrap_or("") {
            "pcnotices.fetch" => fetch(&args),
            "pcnotices.ack" => ack(&args),
            "pcnotices.pending" => pending(),
            other => err("unknown", &format!("'{other}' is not a pcnotices call")),
        };
        pack(answer)
    }
}

#[no_mangle]
pub extern "C" fn export_state() -> i64 {
    let v = ST.with(|s| json!({ "v": 1, "pending": s.borrow().pending.iter().map(|(pc, id)| json!({ "pc": pc, "id": id })).collect::<Vec<_>>() }));
    pack(v)
}

#[no_mangle]
pub extern "C" fn import_state(_ptr: i32, len: i32) -> i32 {
    ST.with(|s| {
        let mut s = s.borrow_mut();
        let Ok(v) = serde_json::from_slice::<Value>(&s.input[..(len as usize).min(s.input.len())]) else { return 1 };
        if v["v"] != 1 {
            return 2;
        }
        s.pending = v["pending"].as_array().cloned().unwrap_or_default().iter().filter_map(|e| Some((e["pc"].as_str()?.to_string(), e["id"].as_str()?.to_string()))).collect();
        0
    })
}
