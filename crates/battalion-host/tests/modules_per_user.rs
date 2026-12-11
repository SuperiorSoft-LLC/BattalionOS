// SPDX-License-Identifier: MPL-2.0
//! UR-6: modules per user. A user-scoped module runs one instance per person with its state under that person; a swap reaches
//! every instance; the user is on every host call (`syncfs` resolves that person's folder); a system module is unchanged.

use battalion_host::caps::{CapError, Caller, Capability, Dispatch, Events};
use battalion_host::hostcall::{HostAccess, HostBus, SyncfsCap};
use battalion_host::modules::manifest::{ModuleManifest, StateScope};
use battalion_host::modules::{notices_slot, Module, ModuleMaker, ModuleSettings, Slot, SwapError};
use battalion_host::{Paths, UserId};
use serde_json::{json, Value};
use std::sync::Arc;

mod common;

fn home(d: &common::TestDir) -> Paths {
    let p = Paths::new(d.join("home"));
    p.ensure().unwrap();
    p
}

fn who(id: &str) -> Caller {
    Caller { id: "app".into(), permissions: vec![], user: UserId::new(id).unwrap() }
}

fn post(slot: &Slot, uid: &str, title: &str) {
    slot.call(&who(uid), "notices.post", &json!({ "title": title })).unwrap();
}

fn titles(slot: &Slot, uid: &str) -> Vec<String> {
    let v = slot.call(&who(uid), "notices.list", &json!({})).unwrap();
    v["notices"].as_array().unwrap().iter().map(|n| n["title"].as_str().unwrap().to_string()).collect()
}

#[test]
fn notices_are_per_user_in_memory_and_on_disk() {
    let d = common::TestDir::new("ur6-notices");
    let p = home(&d);
    let slot = notices_slot(&p);
    assert_eq!(slot.scope_name(), "user");
    post(&slot, "owner", "owner's");
    post(&slot, "bob", "bob's");
    assert_eq!(titles(&slot, "owner"), ["owner's"]);
    assert_eq!(titles(&slot, "bob"), ["bob's"]);
    assert_eq!(titles(&slot, "carol"), Vec::<String>::new(), "a person who never posted sees nothing");
    assert_eq!(slot.instance_users(), ["bob", "carol"], "the owner is the slot itself");
    slot.flush();
    // The owner's state is where it always was; another person's is under that person.
    assert!(p.module_state("notices").is_file());
    assert!(p.root().join("users/bob/module-state/notices/state.bin").is_file());
    assert!(!p.root().join("users/owner").exists(), "nothing is written under users/owner for the owner's module state");
    drop(slot);
    // A restart finds each person's own list.
    let again = notices_slot(&p);
    assert_eq!(titles(&again, "owner"), ["owner's"]);
    assert_eq!(titles(&again, "bob"), ["bob's"]);
}

/// A notices module that says which version it is, so a test sees which instance serves what.
struct Tagged {
    version: String,
    inner: Arc<dyn Module>,
}
impl Module for Tagged {
    fn version(&self) -> String {
        self.version.clone()
    }
    fn call(&self, c: &Caller, cmd: &str, a: &Value) -> Result<Value, CapError> {
        if cmd == "notices.version" {
            return Ok(json!({ "version": self.version, "user": c.user.as_str() }));
        }
        self.inner.call(c, cmd, a)
    }
    fn export_state(&self) -> Result<Vec<u8>, String> {
        self.inner.export_state()
    }
    fn import_state(&self, s: &[u8]) -> Result<(), String> {
        self.inner.import_state(s)
    }
}

fn maker(version: &'static str, fail_for: Option<&'static str>) -> ModuleMaker {
    Arc::new(move |s: &Slot| {
        if fail_for.is_some_and(|u| s.user().as_str() == u) {
            return Err(format!("no {version} for {}", s.user()));
        }
        Ok(Arc::new(Tagged { version: version.into(), inner: Arc::new(battalion_host::modules::notices::Notices::new(version)) }) as Arc<dyn Module>)
    })
}

fn served(slot: &Slot, uid: &str) -> String {
    slot.call(&who(uid), "notices.version", &json!({})).unwrap()["version"].as_str().unwrap().to_string()
}

#[test]
fn a_swap_replaces_every_instance_and_keeps_each_persons_state() {
    let d = common::TestDir::new("ur6-swap");
    let p = home(&d);
    let slot = notices_slot(&p);
    post(&slot, "owner", "o1");
    post(&slot, "bob", "b1");
    post(&slot, "carol", "c1");
    slot.swap_with(maker("2.0.0", None)).unwrap();
    assert_eq!(slot.version(), "2.0.0");
    for u in ["owner", "bob", "carol"] {
        assert_eq!(served(&slot, u), "2.0.0", "{u}");
    }
    assert_eq!(titles(&slot, "bob"), ["b1"], "state handed over per instance");
    assert_eq!(titles(&slot, "owner"), ["o1"]);
    // An instance that starts after the swap starts on the new version.
    assert_eq!(served(&slot, "dave"), "2.0.0");
    // A rollback goes back everywhere.
    slot.rollback().unwrap();
    assert_eq!(slot.version(), "1.0.0");
    assert_eq!(titles(&slot, "carol"), ["c1"]);
}

#[test]
fn a_swap_one_instance_refuses_changes_none() {
    let d = common::TestDir::new("ur6-swap-refused");
    let p = home(&d);
    let slot = notices_slot(&p);
    post(&slot, "owner", "o1");
    post(&slot, "bob", "b1");
    let e = slot.swap_with(maker("2.0.0", Some("bob"))).unwrap_err();
    assert!(matches!(e, SwapError::Init(_)), "{e}");
    assert_eq!(slot.version(), "1.0.0");
    assert_eq!(titles(&slot, "owner"), ["o1"]);
    assert_eq!(titles(&slot, "bob"), ["b1"]);
    assert!(slot.call(&who("bob"), "notices.version", &json!({})).is_err(), "bob still runs the compiled-in version, which has no such call");
}

#[test]
fn a_system_module_is_one_instance_for_everyone_as_before() {
    let d = common::TestDir::new("ur6-system");
    let p = home(&d);
    let slot = Slot::new("notices.", None, Arc::new(battalion_host::modules::notices::Notices::new("1.0.0")), ModuleSettings::default()).unwrap();
    slot.persist(p.module_state("notices"));
    assert_eq!(slot.scope_name(), "system");
    post(&slot, "owner", "shared");
    assert_eq!(titles(&slot, "bob"), ["shared"], "one list for the machine");
    assert!(slot.instance_users().is_empty());
    slot.swap_with(maker("2.0.0", None)).unwrap();
    assert_eq!(served(&slot, "bob"), "2.0.0");
    assert_eq!(titles(&slot, "bob"), ["shared"]);
    slot.flush();
    assert!(!p.root().join("users").exists());
}

#[test]
fn an_idle_instance_stops_and_its_state_comes_back() {
    let d = common::TestDir::new("ur6-idle");
    let p = home(&d);
    let slot = notices_slot(&p);
    let quick = ModuleSettings { user_idle_ms: 30, ..ModuleSettings::default() };
    let s = Slot::new("notices.", None, Arc::new(battalion_host::modules::notices::Notices::new("1.0.0")), quick).unwrap();
    drop(slot);
    s.per_user(&p, Arc::new(|_| Ok(Arc::new(battalion_host::modules::notices::Notices::new("1.0.0")) as Arc<dyn Module>)));
    post(&s, "bob", "kept");
    assert_eq!(s.instance_users(), ["bob"]);
    std::thread::sleep(std::time::Duration::from_millis(80));
    assert_eq!(titles(&s, "carol"), Vec::<String>::new());
    assert_eq!(s.instance_users(), ["carol"], "bob's idle instance was stopped");
    assert_eq!(titles(&s, "bob"), ["kept"], "and starts again from its saved state");
}

#[test]
fn the_manifest_says_which_scope() {
    let base = |extra: &str| format!(r#"{{"id":"notices","version":"1.0.0","category":"notifications","prefix":"notices.","runtime":"wasm","entry":"module.wasm"{extra}}}"#);
    assert_eq!(ModuleManifest::parse(&base("")).unwrap().state_scope, StateScope::System, "absent = system");
    assert_eq!(ModuleManifest::parse(&base(r#","stateScope":"user""#)).unwrap().state_scope, StateScope::User);
    assert_eq!(ModuleManifest::parse(&base(r#","stateScope":"system""#)).unwrap().state_scope, StateScope::System);
    assert!(ModuleManifest::parse(&base(r#","stateScope":"everyone""#)).is_err());
}

#[test]
fn the_user_is_on_every_host_call_and_syncfs_is_per_user() {
    let d = common::TestDir::new("ur6-hostcall");
    let p = home(&d);
    let bus = HostBus::new(&p);
    bus.grant("xmod", &["syncfs".to_string()]).unwrap();
    let dispatch = Arc::new(Dispatch::new(vec![Arc::new(SyncfsCap::new(p.clone())) as Arc<dyn Capability>], Events::new(4)));
    bus.bind(&dispatch);
    let access = |uid: &str| HostAccess { bus: bus.clone(), id: "xmod".into(), prefix: "xmod.".into(), declared: vec!["syncfs".into()], user: UserId::new(uid).unwrap() };
    assert_eq!(bus.caller(&access("bob")).user.as_str(), "bob");
    assert!(bus.caller(&access("owner")).user.is_owner());
    for u in ["owner", "bob"] {
        bus.call(&access(u), "syncfs.write", &json!({"root": "sync", "path": "a.txt", "text": u})).unwrap();
    }
    assert_eq!(std::fs::read_to_string(p.as_user(&UserId::new("bob").unwrap()).sync_dir().join("a.txt")).unwrap(), "bob");
    assert_eq!(std::fs::read_to_string(p.sync_dir().join("a.txt")).unwrap(), "owner");
    assert_ne!(p.sync_dir(), p.as_user(&UserId::new("bob").unwrap()).sync_dir());
}
