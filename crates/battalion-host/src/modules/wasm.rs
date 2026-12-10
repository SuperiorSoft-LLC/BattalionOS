// SPDX-License-Identifier: MPL-2.0
//! OS-MODULES-1 step 3: a module as a core-wasm file (wasmtime), behind the same [`Module`] trait as a compiled-in one, so a
//! swap can bring NEW code and the same file runs on every platform.
//!
//! The guest ABI (docs/os-modules.md section 4), six exports, JSON in and out, no host imports:
//! - `memory`; `alloc(len: i32) -> i32` hands the host a buffer.
//! - `call(ptr: i32, len: i32) -> i64`: the request `{"cmd","args","caller"}` is at ptr; the answer is `(ptr << 32) | len` of
//!   `{"ok": value}` or `{"err": {"code","message"}}`.
//! - optional: `health() -> i32` (0 = healthy), `export_state() -> i64` (packed like `call`), `import_state(ptr, len) -> i32`
//!   (0 = accepted).
//! One instance serves one call at a time (a mutex); a call has a fuel budget and the memory a cap (os.json `modules`). A trap
//! is an `internal` error, which the slot counts toward its rollback.

use super::{Module, ModuleSettings};
use crate::caps::{Caller, CapError};
use serde_json::{json, Value};
use std::sync::Mutex;
use wasmtime::{Config, Engine, Instance, Memory, Module as WasmModule, Store, StoreLimits, StoreLimitsBuilder, TypedFunc};

struct Guest {
    store: Store<StoreLimits>,
    memory: Memory,
    alloc: TypedFunc<i32, i32>,
    call: TypedFunc<(i32, i32), i64>,
    health: Option<TypedFunc<(), i32>>,
    export_state: Option<TypedFunc<(), i64>>,
    import_state: Option<TypedFunc<(i32, i32), i32>>,
}

pub struct WasmModuleImpl {
    version: String,
    fuel: u64,
    guest: Mutex<Guest>,
}

fn engine() -> Result<Engine, String> {
    let mut c = Config::new();
    c.consume_fuel(true);
    Engine::new(&c).map_err(|e| e.to_string())
}

impl WasmModuleImpl {
    /// Compile and instantiate `bytes` (a `.wasm`; the caller verified its signature).
    pub fn new(version: &str, bytes: &[u8], settings: &ModuleSettings) -> Result<WasmModuleImpl, String> {
        let engine = engine()?;
        let module = WasmModule::new(&engine, bytes).map_err(|e| format!("not a wasm module: {e}"))?;
        let limits = StoreLimitsBuilder::new().memory_size(settings.wasm_memory_mb.saturating_mul(1024 * 1024)).trap_on_grow_failure(true).build();
        let mut store = Store::new(&engine, limits);
        store.limiter(|l| l);
        store.set_fuel(settings.wasm_fuel).map_err(|e| e.to_string())?;
        let linker = wasmtime::Linker::new(&engine);
        let inst: Instance = linker.instantiate(&mut store, &module).map_err(|e| format!("does not instantiate (it must import nothing): {e}"))?;
        let memory = inst.get_memory(&mut store, "memory").ok_or("no `memory` export")?;
        let alloc = inst.get_typed_func::<i32, i32>(&mut store, "alloc").map_err(|e| format!("`alloc`: {e}"))?;
        let call = inst.get_typed_func::<(i32, i32), i64>(&mut store, "call").map_err(|e| format!("`call`: {e}"))?;
        let health = inst.get_typed_func::<(), i32>(&mut store, "health").ok();
        let export_state = inst.get_typed_func::<(), i64>(&mut store, "export_state").ok();
        let import_state = inst.get_typed_func::<(i32, i32), i32>(&mut store, "import_state").ok();
        Ok(WasmModuleImpl { version: version.into(), fuel: settings.wasm_fuel, guest: Mutex::new(Guest { store, memory, alloc, call, health, export_state, import_state }) })
    }
}

fn read(g: &mut Guest, packed: i64) -> Result<Vec<u8>, String> {
    let (ptr, len) = (((packed as u64) >> 32) as usize, (packed as u64 & 0xffff_ffff) as usize);
    let data = g.memory.data(&g.store);
    data.get(ptr..ptr.checked_add(len).ok_or("bad range")?).map(<[u8]>::to_vec).ok_or_else(|| "the answer is outside the module's memory".to_string())
}

fn put(g: &mut Guest, bytes: &[u8]) -> Result<i32, String> {
    let ptr = g.alloc.call(&mut g.store, bytes.len() as i32).map_err(|e| e.to_string())?;
    g.memory.write(&mut g.store, ptr as usize, bytes).map_err(|e| e.to_string())?;
    Ok(ptr)
}

impl Module for WasmModuleImpl {
    fn version(&self) -> String {
        self.version.clone()
    }

    fn call(&self, caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        let internal = |m: String| CapError::new("internal", m);
        let mut g = self.guest.lock().unwrap_or_else(|p| p.into_inner());
        g.store.set_fuel(self.fuel).map_err(|e| internal(e.to_string()))?;
        let req = serde_json::to_vec(&json!({ "cmd": cmd, "args": args, "caller": { "id": caller.id } })).map_err(|e| internal(e.to_string()))?;
        let ptr = put(&mut g, &req).map_err(internal)?;
        let call = g.call.clone();
        let packed = call.call(&mut g.store, (ptr, req.len() as i32)).map_err(|e| CapError::new("internal", format!("the module trapped: {e}")))?;
        let out = read(&mut g, packed).map_err(internal)?;
        let v: Value = serde_json::from_slice(&out).map_err(|e| internal(format!("the module's answer is not JSON: {e}")))?;
        if let Some(e) = v.get("err") {
            return Err(CapError::new(e["code"].as_str().unwrap_or("module"), e["message"].as_str().unwrap_or("the module refused")));
        }
        v.get("ok").cloned().ok_or_else(|| internal("the module's answer has neither ok nor err".into()))
    }

    fn health(&self) -> Result<(), String> {
        let mut g = self.guest.lock().unwrap_or_else(|p| p.into_inner());
        let Some(h) = g.health.clone() else { return Ok(()) };
        g.store.set_fuel(self.fuel).map_err(|e| e.to_string())?;
        match h.call(&mut g.store, ()) {
            Ok(0) => Ok(()),
            Ok(n) => Err(format!("health() answered {n}")),
            Err(e) => Err(format!("health() trapped: {e}")),
        }
    }

    fn export_state(&self) -> Result<Vec<u8>, String> {
        let mut g = self.guest.lock().unwrap_or_else(|p| p.into_inner());
        let Some(f) = g.export_state.clone() else { return Ok(Vec::new()) };
        g.store.set_fuel(self.fuel).map_err(|e| e.to_string())?;
        let packed = f.call(&mut g.store, ()).map_err(|e| e.to_string())?;
        read(&mut g, packed)
    }

    fn import_state(&self, state: &[u8]) -> Result<(), String> {
        let mut g = self.guest.lock().unwrap_or_else(|p| p.into_inner());
        let Some(f) = g.import_state.clone() else { return Ok(()) };
        if state.is_empty() {
            return Ok(());
        }
        g.store.set_fuel(self.fuel).map_err(|e| e.to_string())?;
        let ptr = put(&mut g, state)?;
        match f.call(&mut g.store, (ptr, state.len() as i32)) {
            Ok(0) => Ok(()),
            Ok(n) => Err(format!("import_state() answered {n}")),
            Err(e) => Err(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Slot, SwapError};
    use super::*;
    use std::sync::Arc;

    /// A guest whose `call` answers a fixed JSON; `body` is the WAT of an extra `health` / loop. Data at 1024, bump heap at 8192.
    fn guest(answer: &str, extra: &str) -> Vec<u8> {
        let escaped = answer.replace('\\', "\\\\").replace('"', "\\\"");
        let packed: i64 = (1024i64 << 32) | answer.len() as i64;
        wat::parse_str(format!(
            r#"(module (memory (export "memory") 1)
  (data (i32.const 1024) "{escaped}")
  (global $b (mut i32) (i32.const 8192))
  (func (export "alloc") (param $n i32) (result i32) (local $p i32) global.get $b local.set $p global.get $b local.get $n i32.add global.set $b local.get $p)
  (func (export "call") (param i32 i32) (result i64) {extra} i64.const {packed}))"#
        ))
        .unwrap()
    }
    fn caller() -> Caller {
        Caller { id: "t".into(), permissions: vec![] }
    }

    #[test]
    fn a_wasm_module_answers_and_a_swap_brings_new_code() {
        let st = ModuleSettings::default();
        let v1 = WasmModuleImpl::new("1.0.0", &guest(r#"{"ok":"v1"}"#, ""), &st).unwrap();
        let slot = Slot::new("x.", None, Arc::new(v1), st.clone()).unwrap();
        assert_eq!(slot.call(&caller(), "x.a", &json!({})).unwrap(), json!("v1"));
        slot.swap(Arc::new(WasmModuleImpl::new("1.1.0", &guest(r#"{"ok":"v2"}"#, ""), &st).unwrap())).unwrap();
        assert_eq!(slot.call(&caller(), "x.a", &json!({})).unwrap(), json!("v2"));
        assert_eq!(slot.version(), "1.1.0");
    }

    #[test]
    fn a_module_error_answer_is_a_cap_error() {
        let st = ModuleSettings::default();
        let m = WasmModuleImpl::new("1.0.0", &guest(r#"{"err":{"code":"nope","message":"no"}}"#, ""), &st).unwrap();
        let e = m.call(&caller(), "x.a", &json!({})).unwrap_err();
        assert_eq!((e.code.as_str(), e.message.as_str()), ("nope", "no"));
    }

    #[test]
    fn an_endless_loop_runs_out_of_fuel_and_a_bad_module_rolls_back() {
        let st = ModuleSettings { wasm_fuel: 1_000_000, max_errors: 2, ..ModuleSettings::default() };
        let slot = Slot::new("x.", None, Arc::new(WasmModuleImpl::new("1.0.0", &guest(r#"{"ok":"v1"}"#, ""), &st).unwrap()), st.clone()).unwrap();
        let hang = WasmModuleImpl::new("2.0.0", &guest(r#"{"ok":"v2"}"#, "(loop $l br $l)"), &st).unwrap();
        slot.swap(Arc::new(hang)).unwrap();
        for _ in 0..2 {
            let e = slot.call(&caller(), "x.a", &json!({})).unwrap_err();
            assert_eq!(e.code, "internal");
        }
        assert_eq!(slot.version(), "1.0.0");
        assert_eq!(slot.swap(Arc::new(WasmModuleImpl::new("2.0.0", &guest(r#"{"ok":"v2"}"#, ""), &st).unwrap())), Err(SwapError::BadVersion("2.0.0".into())));
    }

    #[test]
    fn a_module_that_imports_something_is_refused_and_garbage_is_not_wasm() {
        let st = ModuleSettings::default();
        let imp = wat::parse_str(r#"(module (import "env" "x" (func)))"#).unwrap();
        assert!(WasmModuleImpl::new("1.0.0", &imp, &st).err().unwrap().contains("import nothing"));
        assert!(WasmModuleImpl::new("1.0.0", b"hello", &st).err().unwrap().contains("not a wasm module"));
    }

    /// The proof the artifact is one file everywhere: the same module bytes hash the same on every platform this test runs on.
    #[test]
    fn the_module_bytes_are_the_same_on_every_platform() {
        use sha2::{Digest, Sha256};
        let h: String = Sha256::digest(guest(r#"{"ok":"v1"}"#, "")).iter().map(|b| format!("{b:02x}")).collect();
        println!("MODULE-SHA256 {h}");
        assert_eq!(h, "9bbdd7a3b53147f16a73109c5fe2f3795e079a332c14849a9e0588006153277c");
    }
}
