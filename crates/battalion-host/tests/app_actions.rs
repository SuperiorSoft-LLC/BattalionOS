// SPDX-License-Identifier: MPL-2.0
//! CAL-AGENT-1: app actions agents call. A write waits for the person and runs only after Allow; Decline means the app is never
//! asked; a read runs without asking; many items in one request are one approval; only the named app can answer, and only a
//! call handed to it; an unknown app or action is refused. All in temp dirs.

use battalion_app_api::Manifest;
use battalion_host::armory::personal::InboxEvent;
use battalion_host::armory::{Armory, Settings};
use battalion_host::supervisor::Settings as SupSettings;
use battalion_host::Paths;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;

mod common;

struct World {
    root: PathBuf,
    paths: Paths,
}

impl World {
    fn new(name: &str) -> World {
        let root = std::env::temp_dir().join(format!("bos-actions-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::new(root.join("home"));
        paths.ensure().unwrap();
        World { root, paths }
    }
    fn armory(&self) -> Armory {
        let sup = common::sup(self.paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() });
        Armory::with_parts(self.paths.clone(), sup, "1.0.0", Settings::default(), Arc::new(battalion_host::armory::DefaultFetcher { timeout_ms: 5000, allow_loopback_http: false }))
    }
    fn request(&self, rid: &str, body: serde_json::Value) {
        let inbox = battalion_host::armory::personal::inbox_dir(&self.paths);
        std::fs::create_dir_all(&inbox).unwrap();
        std::fs::write(inbox.join(format!("{rid}.json")), body.to_string()).unwrap();
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn manifest() -> Manifest {
    let m = json!({"manifest":1,"id":"notes","name":"Notes","version":"1.0.0","contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},
        "actions":{"items.add":{"title":"Add items","write":true},"items.list":{"title":"List items"}}});
    Manifest::parse(&m.to_string(), "windows-x86_64", 1).unwrap()
}

/// Read the inbox once and let the host decide with the app's manifest, as the OS does.
fn step(a: &Armory, m: Result<Manifest, String>) -> Vec<InboxEvent> {
    a.process_inbox()
        .into_iter()
        .map(|ev| match ev {
            InboxEvent::ActionAsked(req) => a.action_request(&req, m.clone(), None),
            other => other,
        })
        .collect()
}

fn add(w: &World, rid: &str, n: usize) {
    let items: Vec<_> = (0..n).map(|i| json!({"title": format!("item {i}")})).collect();
    w.request(rid, json!({"schema":1,"op":"action","id":"notes","action":"items.add","args":{"items":items},"agent":"Backend"}));
}

#[test]
fn a_write_waits_for_the_person_and_three_items_are_one_approval() {
    let w = World::new("allow");
    let a = w.armory();
    add(&w, "r1", 3);
    let ev = step(&a, Ok(manifest()));
    let [InboxEvent::ActionOffer(o)] = ev.as_slice() else { panic!("expected one prompt, got {ev:?}") };
    assert_eq!((o.id.as_str(), o.title.as_str(), o.agent.as_str(), o.write, o.handed), ("notes", "Add items", "Backend", true, false));
    assert_eq!(o.args["items"].as_array().unwrap().len(), 3, "the prompt shows the exact arguments");
    // Waiting: one prompt for the three items; the app has nothing to take; a second read does not prompt again.
    assert_eq!(a.action_pending().len(), 1);
    assert_eq!(a.inbox_result("r1").unwrap().state, "waiting");
    assert!(a.action_handed("notes").is_empty(), "nothing reaches the app before the person allows it");
    assert!(step(&a, Ok(manifest())).is_empty());
    // Allow: the call is handed to the app; it answers; the agent reads done with the app's result.
    let (r, handed) = a.action_answer("r1", true).unwrap();
    assert_eq!(r.state, "waiting");
    assert_eq!(handed.unwrap().rid, "r1");
    assert!(a.action_pending().is_empty());
    let calls = a.action_handed("notes");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].call().args["items"].as_array().unwrap().len(), 3);
    let done = a.action_done("notes", "r1", Ok(json!({"added": 3}))).unwrap();
    assert_eq!(done.state, "done");
    assert_eq!(a.inbox_result("r1").unwrap().result, Some(json!({"added": 3})));
    assert!(a.action_handed("notes").is_empty());
    assert!(a.action_answer("r1", true).is_err(), "an answered request cannot be allowed again");
}

#[test]
fn decline_means_the_app_is_never_asked() {
    let w = World::new("decline");
    let a = w.armory();
    add(&w, "r2", 3);
    step(&a, Ok(manifest()));
    let (r, handed) = a.action_answer("r2", false).unwrap();
    assert_eq!(r.state, "declined");
    assert!(handed.is_none());
    assert!(a.action_handed("notes").is_empty());
    assert!(a.action_done("notes", "r2", Ok(json!(1))).is_err(), "the app cannot answer a declined call");
    assert_eq!(a.inbox_result("r2").unwrap().state, "declined");
}

#[test]
fn a_read_runs_without_asking() {
    let w = World::new("read");
    let a = w.armory();
    w.request("r3", json!({"schema":1,"op":"action","id":"notes","action":"items.list","args":{"from":"2026-12-01"},"agent":"Backend"}));
    let ev = step(&a, Ok(manifest()));
    assert!(matches!(ev.as_slice(), [InboxEvent::ActionRun(o)] if o.rid == "r3" && o.handed), "{ev:?}");
    assert!(a.action_pending().is_empty(), "no prompt for a read");
    assert_eq!(a.action_handed("notes").len(), 1);
    assert_eq!(a.action_done("notes", "r3", Ok(json!([]))).unwrap().state, "done");
}

#[test]
fn only_the_named_app_answers_and_failures_reach_the_agent() {
    let w = World::new("owner");
    let a = w.armory();
    w.request("r4", json!({"schema":1,"op":"action","id":"notes","action":"items.list","agent":"Backend"}));
    step(&a, Ok(manifest()));
    assert!(a.action_done("other-app", "r4", Ok(json!(1))).is_err());
    let r = a.action_done("notes", "r4", Err("the store is locked".into())).unwrap();
    assert_eq!(r.state, "failed");
    assert!(r.message.contains("the store is locked"));
}

#[test]
fn unknown_apps_and_actions_are_refused() {
    let w = World::new("refuse");
    let a = w.armory();
    w.request("r5", json!({"schema":1,"op":"action","id":"notes","action":"items.burn","agent":"Backend"}));
    w.request("r6", json!({"schema":1,"op":"action","id":"ghost","action":"x","agent":"Backend"}));
    w.request("r7", json!({"schema":1,"op":"action","agent":"Backend"}));
    let ev = a.process_inbox();
    let mut states = Vec::new();
    for e in ev {
        let InboxEvent::ActionAsked(req) = e else { panic!("{e:?}") };
        let m = if req.id.as_deref() == Some("ghost") { Err("app 'ghost' is not installed".to_string()) } else { Ok(manifest()) };
        states.push(a.action_request(&req, m, None));
    }
    for rid in ["r5", "r6", "r7"] {
        assert_eq!(a.inbox_result(rid).unwrap().state, "refused", "{rid}");
    }
    assert!(a.inbox_result("r5").unwrap().message.contains("items.add, items.list"));
    assert!(a.action_pending().is_empty());
}

#[test]
fn the_manifest_checks_action_names_and_titles() {
    let parse = |actions: serde_json::Value| {
        let m = json!({"manifest":1,"id":"notes","name":"X","version":"1.0.0","contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},"actions":actions});
        Manifest::parse(&m.to_string(), "windows-x86_64", 1)
    };
    assert!(parse(json!({"events.add":{"title":"Add events","write":true}})).is_ok());
    assert!(parse(json!({"Events":{"title":"x"}})).is_err());
    assert!(parse(json!({"a.b":{"title":""}})).is_err());
}
