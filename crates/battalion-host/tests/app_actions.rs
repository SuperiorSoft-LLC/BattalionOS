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
use std::sync::Arc;

mod common;

struct World {
    /// The scratch folder, removed when this is dropped (also on a panic).
    _root: common::TestDir,
    paths: Paths,
}

impl World {
    fn new(name: &str) -> World {
        let root = common::TestDir::new(&format!("bos-actions-{name}"));
        let paths = Paths::new(root.join("home"));
        paths.ensure().unwrap();
        World { _root: root, paths }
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

// ---- CM-UI2: a write that names a `preview` read: the app answers the plan first, the prompt shows it ----

fn planned_manifest() -> Manifest {
    let m = json!({"manifest":1,"id":"svc","name":"Services","version":"1.0.0","contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},
        "actions":{"svc_install":{"title":"Install a service","write":true,"preview":"svc_preview"},"svc_preview":{"title":"Plan a change"}}});
    Manifest::parse(&m.to_string(), "windows-x86_64", 1).unwrap()
}

fn install(w: &World, rid: &str) {
    w.request(rid, json!({"schema":1,"op":"action","id":"svc","action":"svc_install","args":{"service":"postgres"},"agent":"Backend"}));
}

#[test]
fn a_write_with_a_preview_asks_the_app_for_the_plan_before_the_person() {
    let w = World::new("preview");
    let a = w.armory();
    install(&w, "p1");
    let ev = step(&a, Ok(planned_manifest()));
    let [InboxEvent::ActionOffer(o)] = ev.as_slice() else { panic!("expected one prompt, got {ev:?}") };
    assert!(o.previewing(), "the plan is asked first");
    // The page is handed the preview read, with the same arguments and the write it plans; the write itself is not handed.
    let calls = a.action_handed("svc");
    assert_eq!(calls.len(), 1);
    let c = calls[0].call();
    assert_eq!((c.action.as_str(), c.preview_of.as_deref(), c.args.clone()), ("svc_preview", Some("svc_install"), json!({"service":"postgres"})));
    // The prompt is listed (it says the plan is coming); Allow waits for the plan; Decline already works (tested below).
    assert_eq!(a.action_pending().len(), 1);
    assert!(a.action_answer("p1", true).is_err(), "no Allow before the plan is in");
    // The page answers the plan: kept for the prompt; the agent still reads waiting.
    let plan = json!({"changes":[{"kind":"pull","text":"Pull postgres:17"}],"warnings":[],"memory":{"needMb":256,"freeMb":900,"fits":true}});
    assert_eq!(a.action_done("svc", "p1", Ok(plan.clone())).unwrap().state, "waiting");
    let pending = a.action_pending();
    assert_eq!(pending[0].preview, Some(plan));
    assert!(a.action_handed("svc").is_empty(), "nothing more for the page until the person allows");
    // Allow: the write itself is handed now, as a plain call.
    a.action_answer("p1", true).unwrap();
    let c = a.action_handed("svc")[0].call();
    assert_eq!((c.action.as_str(), c.preview_of), ("svc_install", None));
    assert_eq!(a.action_done("svc", "p1", Ok(json!({"ok": true}))).unwrap().state, "done");
}

#[test]
fn a_refused_plan_cannot_be_allowed_and_a_failed_plan_still_asks() {
    let w = World::new("refused");
    let a = w.armory();
    install(&w, "p2");
    install(&w, "p3");
    step(&a, Ok(planned_manifest()));
    a.action_done("svc", "p2", Ok(json!({"refused":"not enough memory"}))).unwrap();
    let e = a.action_answer("p2", true).unwrap_err().to_string();
    assert!(e.contains("not enough memory"), "{e}");
    assert_eq!(a.action_answer("p2", false).unwrap().0.state, "declined", "a refused plan is declined");
    // The app could not plan: the prompt says so (preview_error) and the person may still decide on the arguments.
    a.action_done("svc", "p3", Err("engine offline".into())).unwrap();
    assert_eq!(a.action_pending()[0].preview_error.as_deref(), Some("engine offline"));
    assert!(a.action_answer("p3", true).is_ok());
}

#[test]
fn a_plan_that_never_comes_can_be_given_up_and_allow_then_works() {
    let w = World::new("plan-gave-up");
    let a = w.armory();
    install(&w, "p5");
    step(&a, Ok(planned_manifest()));
    assert!(a.action_answer("p5", true).is_err(), "no Allow while the plan is asked");
    a.action_plan_gave_up("p5", "Services did not answer the plan in 20 seconds").unwrap();
    assert_eq!(a.action_pending()[0].preview_error.as_deref(), Some("Services did not answer the plan in 20 seconds"));
    assert!(a.action_answer("p5", true).is_ok(), "Allow works on the exact arguments");
    let c = a.action_handed("svc")[0].call();
    assert_eq!((c.action.as_str(), c.preview_of), ("svc_install", None));
    // Giving up after the plan is in (or the call was handed) changes nothing.
    a.action_plan_gave_up("p5", "late").unwrap();
    assert_eq!(a.action_handed("svc")[0].preview_error.as_deref(), Some("Services did not answer the plan in 20 seconds"));
}

#[test]
fn decline_while_the_plan_is_asked_ends_it() {
    let w = World::new("early-decline");
    let a = w.armory();
    install(&w, "p4");
    step(&a, Ok(planned_manifest()));
    assert_eq!(a.action_answer("p4", false).unwrap().0.state, "declined");
    assert!(a.action_handed("svc").is_empty(), "the preview call is withdrawn");
    assert!(a.action_done("svc", "p4", Ok(json!({}))).is_err());
}

#[test]
fn the_manifest_checks_previews() {
    let parse = |actions: serde_json::Value| {
        let m = json!({"manifest":1,"id":"svc","name":"X","version":"1.0.0","contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},"actions":actions});
        Manifest::parse(&m.to_string(), "windows-x86_64", 1)
    };
    assert!(parse(json!({"w":{"title":"W","write":true,"preview":"r"},"r":{"title":"R"}})).is_ok());
    assert!(parse(json!({"w":{"title":"W","write":true,"preview":"missing"}})).is_err(), "names an undeclared action");
    assert!(parse(json!({"w":{"title":"W","write":true,"preview":"v"},"v":{"title":"V","write":true}})).is_err(), "a preview never writes");
    assert!(parse(json!({"r":{"title":"R","preview":"q"},"q":{"title":"Q"}})).is_err(), "only a write has a preview");
}
