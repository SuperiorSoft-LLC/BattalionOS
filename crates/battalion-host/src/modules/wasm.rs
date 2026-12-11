// SPDX-License-Identifier: MPL-2.0
//! OS-MODULES-1 step 3: a module as a core-wasm file (wasmtime), behind the same [`Module`] trait as a compiled-in one, so a
//! swap can bring NEW code and the same file runs on every platform.
//!
//! The guest ABI (docs/os-modules.md section 4), six exports, JSON in and out, and since MOD-HOSTCALL-1 ONE optional import:
//! - `memory`; `alloc(len: i32) -> i32` hands the host a buffer.
//! - `call(ptr: i32, len: i32) -> i64`: the request `{"cmd","args","caller"}` is at ptr; the answer is `(ptr << 32) | len` of
//!   `{"ok": value}` or `{"err": {"code","message"}}`.
//! - optional: `health() -> i32` (0 = healthy), `export_state() -> i64` (packed like `call`), `import_state(ptr, len) -> i32`
//!   (0 = accepted).
//! - import `battalion.host_call(ptr: i32, len: i32) -> i64`: `{"cmd","args"}` at ptr; the answer (`{"ok"}` / `{"err"}`) is put
//!   in the guest's memory through its own `alloc` and returned packed like `call`. It goes through [`crate::caps::HostBus`]
//!   as `module:<id>` (declared AND granted permissions). Each one costs `modules.hostCallFuel`; past `modules.hostCallsPerCall`
//!   in one call it answers `too-many`. A module that imports nothing loads as before; any other import is refused.
//! One instance serves one call at a time (a mutex); a call has a fuel budget and the memory a cap (os.json `modules`). A trap
//! is an `internal` error, which the slot counts toward its rollback.

use super::{Module, ModuleSettings};
use crate::caps::{Caller, CapError, HostAccess, IMPORT_MODULE, IMPORT_NAME};
use serde_json::{json, Value};
use std::sync::Mutex;
use wasmtime::{Config, Engine, Instance, Memory, Module as WasmModule, Store, StoreLimits, StoreLimitsBuilder, TypedFunc};

/// What a host call needs, kept in the store.
struct HostState {
    limits: StoreLimits,
    host: Option<HostAccess>,
    /// Host calls made in the current call into the module.
    calls: u32,
    per_call: u32,
    fuel_cost: u64,
}

struct Guest {
    store: Store<HostState>,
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

fn answer(v: Result<Value, CapError>) -> Value {
    match v {
        Ok(v) => json!({ "ok": v }),
        Err(e) => json!({ "err": { "code": e.code, "message": e.message } }),
    }
}

/// The one host import. A trap only for the module's own faults (out of fuel, a request outside its memory, a broken `alloc`).
fn host_call(mut c: wasmtime::Caller<'_, HostState>, ptr: i32, len: i32) -> wasmtime::Result<i64> {
    let cost = c.data().fuel_cost;
    let fuel = c.get_fuel()?;
    if fuel < cost {
        c.set_fuel(0)?;
        return Err(wasmtime::Error::msg("all fuel used (host calls cost modules.hostCallFuel each)"));
    }
    c.set_fuel(fuel - cost)?;
    let memory = c.get_export("memory").and_then(|e| e.into_memory()).ok_or_else(|| wasmtime::Error::msg("no `memory` export"))?;
    let req = {
        let data = memory.data(&c);
        let (p, n) = (ptr as u32 as usize, len as u32 as usize);
        data.get(p..p.checked_add(n).ok_or_else(|| wasmtime::Error::msg("bad range"))?).map(<[u8]>::to_vec).ok_or_else(|| wasmtime::Error::msg("the host call request is outside the module's memory"))?
    };
    c.data_mut().calls += 1;
    let st = c.data();
    let out = if st.calls > st.per_call {
        Err(CapError::new("too-many", format!("more than modules.hostCallsPerCall ({}) host calls in one call", st.per_call)))
    } else {
        match (&st.host, serde_json::from_slice::<Value>(&req)) {
            (None, _) => Err(CapError::new("unavailable", "this module was loaded without the OS bus")),
            (_, Err(e)) => Err(CapError::bad_args(format!("the host call is not JSON: {e}"))),
            (Some(h), Ok(v)) => match v.get("cmd").and_then(Value::as_str) {
                None => Err(CapError::bad_args("the host call names no 'cmd'")),
                Some(cmd) => {
                    let h = h.clone();
                    h.bus.call(&h, cmd, v.get("args").unwrap_or(&Value::Null))
                }
            },
        }
    };
    let bytes = serde_json::to_vec(&answer(out))?;
    let alloc = c.get_export("alloc").and_then(|e| e.into_func()).ok_or_else(|| wasmtime::Error::msg("no `alloc` export"))?.typed::<i32, i32>(&c)?;
    let at = alloc.call(&mut c, bytes.len() as i32)?;
    memory.write(&mut c, at as u32 as usize, &bytes)?;
    Ok(((at as u32 as i64) << 32) | bytes.len() as i64)
}

impl WasmModuleImpl {
    /// Compile and instantiate `bytes` (a `.wasm`; the caller verified its signature). Without the bus its host calls answer
    /// `unavailable`.
    pub fn new(version: &str, bytes: &[u8], settings: &ModuleSettings) -> Result<WasmModuleImpl, String> {
        Self::with_host(version, bytes, settings, None)
    }

    /// MOD-HOSTCALL-1: the same, with the bus its host calls go through as `who`.
    pub fn with_host(version: &str, bytes: &[u8], settings: &ModuleSettings, who: Option<HostAccess>) -> Result<WasmModuleImpl, String> {
        let engine = engine()?;
        let module = WasmModule::new(&engine, bytes).map_err(|e| format!("not a wasm module: {e}"))?;
        let limits = StoreLimitsBuilder::new().memory_size(settings.wasm_memory_mb.saturating_mul(1024 * 1024)).trap_on_grow_failure(true).build();
        let mut store = Store::new(&engine, HostState { limits, host: who, calls: 0, per_call: settings.host_calls_per_call, fuel_cost: settings.host_call_fuel });
        store.limiter(|s| &mut s.limits);
        store.set_fuel(settings.wasm_fuel).map_err(|e| e.to_string())?;
        let mut linker = wasmtime::Linker::new(&engine);
        linker.func_wrap(IMPORT_MODULE, IMPORT_NAME, host_call).map_err(|e| e.to_string())?;
        let inst: Instance = linker.instantiate(&mut store, &module).map_err(|e| format!("does not instantiate (it must import nothing but `battalion.host_call`): {e}"))?;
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
        g.store.data_mut().calls = 0;
        let req = serde_json::to_vec(&json!({ "cmd": cmd, "args": args, "caller": { "id": caller.id } })).map_err(|e| internal(e.to_string()))?;
        let ptr = put(&mut g, &req).map_err(internal)?;
        let call = g.call.clone();
        let packed = call.call(&mut g.store, (ptr, req.len() as i32)).map_err(|e| CapError::new("internal", format!("the module trapped: {e:#}")))?;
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
        g.store.data_mut().calls = 0;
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
        g.store.data_mut().calls = 0;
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
        g.store.data_mut().calls = 0;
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
        Caller { id: "t".into(), permissions: vec![], user: crate::paths::UserId::owner() }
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

    // ---- MOD-HOSTCALL-1 ----

    use crate::caps::{Capability, Dispatch, Events};
    use crate::caps::HostBus;

    /// A guest whose `call` makes `times` host calls with the fixed request `req` and answers the last answer; `times` 0 =
    /// call forever (a spammer).
    fn caller_guest(req: &str, times: u32) -> Vec<u8> {
        let escaped = req.replace('\\', "\\\\").replace('"', "\\\"");
        let body = if times == 0 {
            format!("(loop $l i32.const 1024 i32.const {} call $hc drop br $l) i64.const 0", req.len())
        } else {
            format!("(local $r i64) (local $i i32) (loop $l i32.const 1024 i32.const {n} call $hc local.set $r local.get $i i32.const 1 i32.add local.tee $i i32.const {times} i32.lt_u br_if $l) local.get $r", n = req.len())
        };
        wat::parse_str(format!(
            r#"(module (import "battalion" "host_call" (func $hc (param i32 i32) (result i64)))
  (memory (export "memory") 1)
  (data (i32.const 1024) "{escaped}")
  (global $b (mut i32) (i32.const 8192))
  (func (export "alloc") (param $n i32) (result i32) (local $p i32) global.get $b local.set $p global.get $b local.get $n i32.add global.set $b local.get $p)
  (func (export "call") (param i32 i32) (result i64) {body}))"#
        ))
        .unwrap()
    }

    struct Cap(&'static str, Option<&'static str>, u64);
    impl Capability for Cap {
        fn prefix(&self) -> &'static str {
            self.0
        }
        fn permission(&self) -> Option<&'static str> {
            self.1
        }
        fn call(&self, caller: &Caller, cmd: &str, _a: &Value) -> Result<Value, CapError> {
            std::thread::sleep(std::time::Duration::from_millis(self.2));
            Ok(json!({ "cmd": cmd, "by": caller.id }))
        }
    }

    fn wired(name: &str, st: &ModuleSettings, declared: &[&str]) -> (crate::test_dir::TestDir, Arc<HostBus>, Arc<Dispatch>, HostAccess) {
        let dir = crate::test_dir::TestDir::new(name);
        let bus = HostBus::with_settings(&crate::Paths::new(dir.path()), st.clone());
        let d = Arc::new(Dispatch::new(vec![Arc::new(Cap("syncfs.", Some("syncfs"), 0)), Arc::new(Cap("slow.", None, 600))], Events::new(4)));
        bus.bind(&d);
        let who = HostAccess { bus: bus.clone(), id: "sync".into(), prefix: "sync.".into(), declared: declared.iter().map(|s| s.to_string()).collect(), user: crate::paths::UserId::owner() };
        (dir, bus, d, who)
    }

    #[test]
    fn a_granted_host_call_works_and_an_ungranted_one_is_refused() {
        let st = ModuleSettings::default();
        let (_dir, bus, _d, who) = wired("wasm-hc-grant", &st, &["syncfs"]);
        let m = WasmModuleImpl::with_host("1.0.0", &caller_guest(r#"{"cmd":"syncfs.read","args":{}}"#, 1), &st, Some(who)).unwrap();
        let e = m.call(&caller(), "sync.round", &json!({})).unwrap_err();
        assert_eq!(e.code, "permission");
        assert!(e.message.contains("not granted"), "{e}");
        bus.grant("sync", &["syncfs".into()]).unwrap();
        assert_eq!(m.call(&caller(), "sync.round", &json!({})).unwrap(), json!({ "cmd": "syncfs.read", "by": "module:sync" }));
        // its own prefix and a forbidden one, from inside the module
        let (_d2, _b2, _x2, who2) = wired("wasm-hc-own", &st, &[]);
        let own = WasmModuleImpl::with_host("1.0.0", &caller_guest(r#"{"cmd":"sync.round","args":{}}"#, 1), &st, Some(who2.clone())).unwrap();
        assert!(own.call(&caller(), "sync.x", &json!({})).unwrap_err().message.contains("own prefix"));
        let ks = WasmModuleImpl::with_host("1.0.0", &caller_guest(r#"{"cmd":"keystore.get","args":{}}"#, 1), &st, Some(who2)).unwrap();
        assert_eq!(ks.call(&caller(), "sync.x", &json!({})).unwrap_err().code, "permission");
    }

    #[test]
    fn a_host_call_that_hangs_times_out_and_the_module_answers() {
        let st = ModuleSettings { host_call_ms: 100, ..ModuleSettings::default() };
        let (_dir, _bus, _d, who) = wired("wasm-hc-timeout", &st, &[]);
        let m = WasmModuleImpl::with_host("1.0.0", &caller_guest(r#"{"cmd":"slow.x","args":{}}"#, 1), &st, Some(who)).unwrap();
        let t = std::time::Instant::now();
        assert_eq!(m.call(&caller(), "sync.round", &json!({})).unwrap_err().code, "timeout");
        assert!(t.elapsed() < std::time::Duration::from_millis(500), "the module was not held for the whole hang");
    }

    #[test]
    fn a_module_that_spams_host_calls_runs_out_of_fuel_and_one_past_the_cap_is_refused() {
        let st = ModuleSettings { wasm_fuel: 10_000_000, host_call_fuel: 1_000_000, ..ModuleSettings::default() };
        let (_dir, _bus, _d, who) = wired("wasm-hc-spam", &st, &[]);
        let spam = WasmModuleImpl::with_host("1.0.0", &caller_guest(r#"{"cmd":"x.y","args":{}}"#, 0), &st, Some(who.clone())).unwrap();
        let t = std::time::Instant::now();
        let e = spam.call(&caller(), "sync.round", &json!({})).unwrap_err();
        assert_eq!(e.code, "internal");
        assert!(e.message.contains("fuel"), "{e}");
        assert!(t.elapsed() < std::time::Duration::from_secs(5));
        // fuel is refilled per call, so the next call runs (and runs out) again rather than hanging
        assert_eq!(spam.call(&caller(), "sync.round", &json!({})).unwrap_err().code, "internal");
        let capped = ModuleSettings { host_calls_per_call: 3, ..ModuleSettings::default() };
        let four = WasmModuleImpl::with_host("1.0.0", &caller_guest(r#"{"cmd":"x.y","args":{}}"#, 4), &capped, Some(who)).unwrap();
        assert_eq!(four.call(&caller(), "sync.round", &json!({})).unwrap_err().code, "too-many");
        assert_eq!(four.call(&caller(), "sync.round", &json!({})).unwrap_err().code, "too-many", "counted per call, from zero");
    }

    #[test]
    fn a_spamming_version_rolls_back_to_the_one_before() {
        let st = ModuleSettings { wasm_fuel: 10_000_000, host_call_fuel: 1_000_000, max_errors: 2, ..ModuleSettings::default() };
        let (_dir, _bus, _d, who) = wired("wasm-hc-rollback", &st, &[]);
        let slot = Slot::new("sync.", None, Arc::new(WasmModuleImpl::new("1.0.0", &guest(r#"{"ok":"v1"}"#, ""), &st).unwrap()), st.clone()).unwrap();
        slot.swap(Arc::new(WasmModuleImpl::with_host("2.0.0", &caller_guest(r#"{"cmd":"x.y","args":{}}"#, 0), &st, Some(who)).unwrap())).unwrap();
        for _ in 0..2 {
            assert_eq!(slot.call(&caller(), "sync.a", &json!({})).unwrap_err().code, "internal");
        }
        assert_eq!(slot.version(), "1.0.0");
        assert_eq!(slot.call(&caller(), "sync.a", &json!({})).unwrap(), json!("v1"));
    }

    #[test]
    fn a_module_without_imports_still_loads_and_one_without_the_bus_gets_unavailable() {
        let st = ModuleSettings::default();
        let (_dir, _bus, _d, who) = wired("wasm-hc-old", &st, &[]);
        assert_eq!(WasmModuleImpl::with_host("1.0.0", &guest(r#"{"ok":"old"}"#, ""), &st, Some(who)).unwrap().call(&caller(), "x.a", &json!({})).unwrap(), json!("old"));
        let alone = WasmModuleImpl::new("1.0.0", &caller_guest(r#"{"cmd":"x.y","args":{}}"#, 1), &st).unwrap();
        assert_eq!(alone.call(&caller(), "x.a", &json!({})).unwrap_err().code, "unavailable");
        let other = wat::parse_str(r#"(module (import "battalion" "open_socket" (func)))"#).unwrap();
        assert!(WasmModuleImpl::new("1.0.0", &other, &st).err().unwrap().contains("import nothing but"));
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
