// SPDX-License-Identifier: MPL-2.0
//! OS-MODULES-1 step 5: the PC's notice queue as a module of the bus. The producers (`PcRepo::notify`, the approvals, the
//! collection watcher) and the server's fetch/ack no longer hold the queue; they call the `pcqueue.` slot, so the version
//! serving it can be swapped while notices flow. The queue's state is its own JSON, so a new version takes over what is
//! waiting. No behaviour change: [`NoticeBus`] has the signatures [`Queue`] had.

use super::notices::{NewNotice, Notice, Queue};
use crate::caps::{Caller, CapError};
use crate::modules::{Module, ModuleSettings, Slot};
use serde_json::{json, Value};
use std::io;
use std::sync::{Arc, Mutex};

pub const PREFIX: &str = "pcqueue.";
pub const VERSION: &str = "1.0.0";

/// The built-in version of the queue module (the notices-queue slot's first version).
pub struct QueueModule {
    q: Mutex<Queue>,
    version: String,
}

impl QueueModule {
    pub fn new(q: Queue, version: &str) -> QueueModule {
        QueueModule { q: Mutex::new(q), version: version.into() }
    }
    fn q(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.q.lock().unwrap_or_else(|p| p.into_inner())
    }
}

fn io_err(e: io::Error) -> CapError {
    CapError::new("io", e.to_string())
}

impl Module for QueueModule {
    fn version(&self) -> String {
        self.version.clone()
    }

    fn call(&self, _caller: &Caller, cmd: &str, a: &Value) -> Result<Value, CapError> {
        let s = |k: &str| a.get(k).and_then(Value::as_str).map(String::from);
        let u = |k: &str| a.get(k).and_then(Value::as_u64).unwrap_or(0);
        let strs = |k: &str| -> Vec<String> { a.get(k).and_then(Value::as_array).map(|v| v.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default() };
        let mut q = self.q();
        match cmd {
            "pcqueue.push" => {
                let n = NewNotice { kind: s("kind").unwrap_or_default(), title: s("title").unwrap_or_default(), text: s("text").unwrap_or_default(), tag: s("tag"), route: s("route") };
                let sent = q.push(&strs("devices"), &n, u("now"), u("cap") as usize, u("ttl")).map_err(io_err)?;
                Ok(json!({ "sent": sent }))
            }
            "pcqueue.pending" => Ok(json!({ "notices": q.pending(&s("device").unwrap_or_default(), u("now"), u("ttl")) })),
            "pcqueue.ack" => Ok(json!({ "acked": q.ack(&s("device").unwrap_or_default(), &strs("ids")).map_err(io_err)? })),
            "pcqueue.queued" => Ok(json!({ "queued": q.queued() })),
            "pcqueue.drop_device" => q.drop_device(&s("device").unwrap_or_default()).map(|_| json!({})).map_err(io_err),
            "pcqueue.clear" => q.clear().map(|_| json!({})).map_err(io_err),
            _ => Err(CapError::new("unknown", format!("'{cmd}' is not a pcqueue call"))),
        }
    }

    fn export_state(&self) -> Result<Vec<u8>, String> {
        Ok(self.q().export())
    }

    fn import_state(&self, state: &[u8]) -> Result<(), String> {
        if state.is_empty() {
            return Ok(());
        }
        self.q().import(state)
    }
}

/// What `Shared` holds: the slot, with the old queue's signatures.
pub struct NoticeBus {
    slot: Arc<Slot>,
    /// OS-MODULES-1 step 4(b): the OS notification store (`notices.`). Every notice a producer posts is also posted there,
    /// so the store holds what the OS shows, whichever version serves it. `None` until the host attaches it.
    mirror: Mutex<Option<Arc<Slot>>>,
}

impl NoticeBus {
    pub fn new(q: Queue) -> NoticeBus {
        let slot = Slot::new(PREFIX, None, Arc::new(QueueModule::new(q, VERSION)), ModuleSettings::default()).expect("the queue module starts");
        NoticeBus { slot, mirror: Mutex::new(None) }
    }

    /// MOD-BASE-1: the queue kept by the slot (`Slot::persist` at `state`, normally `Paths::module_state("pcqueue")`), so it survives
    /// a restart and a swap hands it over. `q` was loaded from the old `notices.json` (the one-time read, used only while no state
    /// file exists yet); the old file is not written any more.
    pub fn persisted(q: Queue, state: std::path::PathBuf, settings: ModuleSettings) -> NoticeBus {
        let slot = Slot::new(PREFIX, None, Arc::new(QueueModule::new(q.without_file(), VERSION)), settings).expect("the queue module starts");
        slot.persist(state);
        NoticeBus { slot, mirror: Mutex::new(None) }
    }

    /// Attach the `notices.` slot; each notice pushed from now on is mirrored into it (best effort: a failing store never
    /// stops the phone queue).
    pub fn set_mirror(&self, slot: Arc<Slot>) {
        *self.mirror.lock().unwrap_or_else(|p| p.into_inner()) = Some(slot);
    }

    /// The slot, for the host to swap the version behind it.
    pub fn slot(&self) -> Arc<Slot> {
        self.slot.clone()
    }

    fn call(&self, cmd: &str, args: Value) -> io::Result<Value> {
        self.slot.call(&Caller { id: "os".into(), permissions: Vec::new(), user: crate::paths::UserId::owner() }, cmd, &args).map_err(|e| io::Error::other(e.to_string()))
    }

    pub fn push(&self, devices: &[String], n: &NewNotice, now: u64, cap: usize, ttl_ms: u64) -> io::Result<usize> {
        self.mirror_post(n, cap);
        let v = self.call("pcqueue.push", json!({ "devices": devices, "kind": n.kind, "title": n.title, "text": n.text, "tag": n.tag, "route": n.route, "now": now, "cap": cap, "ttl": ttl_ms }))?;
        Ok(v["sent"].as_u64().unwrap_or(0) as usize)
    }

    fn mirror_post(&self, n: &NewNotice, limit: usize) {
        let slot = self.mirror.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if let Some(slot) = slot {
            let _ = slot.call(&Caller { id: "os".into(), permissions: Vec::new(), user: crate::paths::UserId::owner() }, "notices.post", &json!({ "title": n.title, "body": n.text, "limit": limit.max(1) }));
        }
    }

    pub fn pending(&self, device: &str, now: u64, ttl_ms: u64) -> Vec<Notice> {
        self.call("pcqueue.pending", json!({ "device": device, "now": now, "ttl": ttl_ms })).ok().and_then(|v| serde_json::from_value(v["notices"].clone()).ok()).unwrap_or_default()
    }

    pub fn ack(&self, device: &str, ids: &[String]) -> io::Result<usize> {
        Ok(self.call("pcqueue.ack", json!({ "device": device, "ids": ids }))?["acked"].as_u64().unwrap_or(0) as usize)
    }

    pub fn queued(&self) -> usize {
        self.call("pcqueue.queued", json!({})).ok().and_then(|v| v["queued"].as_u64()).unwrap_or(0) as usize
    }

    pub fn drop_device(&self, device: &str) -> io::Result<()> {
        self.call("pcqueue.drop_device", json!({ "device": device })).map(|_| ())
    }

    pub fn clear(&self) -> io::Result<()> {
        self.call("pcqueue.clear", json!({})).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bus() -> (tempfile::TempDir, NoticeBus) {
        let d = tempfile::tempdir().unwrap();
        let b = NoticeBus::new(Queue::load(d.path()));
        (d, b)
    }
    fn n(t: &str) -> NewNotice {
        NewNotice { kind: "test".into(), title: t.into(), ..Default::default() }
    }

    #[test]
    fn push_fetch_ack_go_through_the_slot() {
        let (_d, b) = bus();
        assert_eq!(b.push(&["d1".into(), "d2".into()], &n("hi"), 1000, 10, 60_000).unwrap(), 2);
        assert_eq!(b.queued(), 2);
        let p = b.pending("d1", 1001, 60_000);
        assert_eq!(p.len(), 1);
        assert_eq!(b.ack("d1", &[p[0].id.clone()]).unwrap(), 1);
        assert_eq!(b.pending("d1", 1002, 60_000).len(), 0);
        assert_eq!(b.pending("d2", 1002, 60_000).len(), 1);
        assert!(b.push(&["d1".into()], &n(""), 1, 10, 1000).is_err(), "an empty title is refused as before");
    }

    #[test]
    fn a_producer_posts_the_slot_swaps_and_the_consumer_still_reads_it() {
        use crate::modules::notices::{Notices, PREFIX};
        let (_d, b) = bus();
        let store = Slot::new(PREFIX, None, Arc::new(Notices::new("1.0.0")), ModuleSettings::default()).unwrap();
        b.set_mirror(store.clone());
        let os = Caller { id: "os".into(), permissions: Vec::new(), user: crate::paths::UserId::owner() };
        b.push(&["d1".into()], &n("one"), 1000, 10, 60_000).unwrap();
        store.swap(Arc::new(Notices::new("1.0.1"))).unwrap();
        b.push(&["d1".into()], &n("two"), 1001, 10, 60_000).unwrap();
        let list = store.call(&os, "notices.list", &json!({})).unwrap();
        let titles: Vec<&str> = list["notices"].as_array().unwrap().iter().map(|x| x["title"].as_str().unwrap()).collect();
        assert!(titles.contains(&"two"), "a notice posted after the swap reaches the new version: {titles:?}");
        assert_eq!(b.pending("d1", 1002, 60_000).len(), 2, "the phone queue is unchanged");
    }

    #[test]
    fn the_queue_survives_a_restart_through_the_slot_state_and_reads_the_old_file_once() {
        let d = tempfile::tempdir().unwrap();
        let state = d.path().join("module-state/pcqueue/state.bin");
        let old = d.path().join("pc-repo");
        // an old notices.json written by the pre-slot queue
        Queue::load(&old).push(&["d1".into()], &n("legacy"), 1000, 10, 60_000).unwrap();
        // first start with the slot: the old file is read once
        let b = NoticeBus::persisted(Queue::load(&old), state.clone(), ModuleSettings::default());
        assert_eq!(b.pending("d1", 1001, 60_000).len(), 1, "the old queue file was read");
        b.push(&["d1".into()], &n("new"), 1002, 10, 60_000).unwrap();
        b.slot().flush();
        assert!(state.exists(), "the slot wrote its state");
        drop(b);
        // the old file is no longer written: change it, and the restart still uses the slot state
        std::fs::remove_file(old.join("notices.json")).unwrap();
        let b2 = NoticeBus::persisted(Queue::load(&old), state.clone(), ModuleSettings::default());
        let titles: Vec<String> = b2.pending("d1", 1003, 60_000).into_iter().map(|x| x.title).collect();
        assert_eq!(titles, ["legacy", "new"], "survived the simulated restart");
        assert!(!old.join("notices.json").exists(), "notices.json is not written any more");
        let p = b2.pending("d1", 1004, 60_000);
        b2.ack("d1", &[p[0].id.clone()]).unwrap();
        drop(b2);
        let b3 = NoticeBus::persisted(Queue::load(&old), state, ModuleSettings::default());
        assert_eq!(b3.queued(), 1, "an ack is kept across a restart too");
    }

    #[test]
    fn a_swap_keeps_what_is_waiting_and_a_bad_version_rolls_back() {
        let (d, b) = bus();
        b.push(&["d1".into()], &n("one"), 1000, 10, 60_000).unwrap();
        b.slot().swap(Arc::new(QueueModule::new(Queue::load(&d.path().join("other")), "1.0.1"))).unwrap();
        assert_eq!(b.slot().version(), "1.0.1");
        assert_eq!(b.pending("d1", 1001, 60_000).len(), 1, "the state moved to the new version");
        b.push(&["d1".into()], &n("two"), 1002, 10, 60_000).unwrap();
        b.slot().rollback().unwrap();
        assert_eq!(b.slot().version(), "1.0.0");
        assert_eq!(b.queued(), 2);
    }
}
