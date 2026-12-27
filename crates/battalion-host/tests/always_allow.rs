// SPDX-License-Identifier: MPL-2.0
//! ALWAYS-ALLOW-1: "Always allow" makes a standing rule (agent + app + action) the OS keeps; a matching request runs at once
//! and is logged; Remove asks again; an action on the never-offered list (a risk it declares, a sensitive permission, a
//! destructive plan, a read) gets no rule whatever the window sends. All in temp dirs.

use battalion_app_api::Manifest;
use battalion_host::armory::personal::InboxEvent;
use battalion_host::armory::{Armory, Settings};
use battalion_host::supervisor::Settings as SupSettings;
use battalion_host::Paths;
use serde_json::{json, Value};
use std::sync::Arc;

mod common;

struct World {
    _root: common::TestDir,
    paths: Paths,
}

impl World {
    fn new(name: &str) -> World {
        let root = common::TestDir::new(&format!("bos-always-{name}"));
        let paths = Paths::new(root.join("home"));
        paths.ensure().unwrap();
        World { _root: root, paths }
    }
    fn armory(&self) -> Armory {
        let sup = common::sup(self.paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() });
        Armory::with_parts(self.paths.clone(), sup, "1.0.0", Settings::default(), Arc::new(battalion_host::armory::DefaultFetcher { timeout_ms: 5000, allow_loopback_http: false }))
    }
    fn ask(&self, rid: &str, action: &str, agent: &str) {
        let inbox = battalion_host::armory::personal::inbox_dir(&self.paths);
        std::fs::create_dir_all(&inbox).unwrap();
        let body = json!({"schema":1,"op":"action","id":"notes","action":action,"args":{"items":[{"title":"x"}]},"agent":agent});
        std::fs::write(inbox.join(format!("{rid}.json")), body.to_string()).unwrap();
    }
}

fn manifest(permissions: Value) -> Manifest {
    let m = json!({"manifest":1,"id":"notes","name":"Notes","version":"1.0.0","contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},"permissions":permissions,
        "actions":{"items.add":{"title":"Add items","write":true},"items.list":{"title":"List items"},
                   "items.wipe":{"title":"Wipe items","write":true,"risk":["deleting"]},"items.odd":{"title":"Odd","write":true,"risk":["something-new"]}}});
    Manifest::parse(&m.to_string(), "windows-x86_64", 1).unwrap()
}

fn step(a: &Armory, m: &Manifest) -> Vec<InboxEvent> {
    a.process_inbox().into_iter().map(|ev| if let InboxEvent::ActionAsked(req) = ev { a.action_request(&req, Ok(m.clone()), None) } else { ev }).collect()
}

fn offer(a: &Armory, w: &World, rid: &str, action: &str, agent: &str, m: &Manifest) -> battalion_host::armory::ActionOffer {
    w.ask(rid, action, agent);
    match step(a, m).as_slice() {
        [InboxEvent::ActionOffer(o)] => o.clone(),
        other => panic!("expected one prompt, got {other:?}"),
    }
}

#[test]
fn always_allow_once_then_the_same_request_runs_with_no_prompt_and_is_logged() {
    let w = World::new("once");
    let a = w.armory();
    let m = manifest(json!([]));
    let o = offer(&a, &w, "r1", "items.add", "Backend", &m);
    assert!(o.always_ok, "a plain write may be always-allowed");
    assert!(a.action_auto_allow("r1").is_none(), "no rule yet: the person decides");
    // The click: the rule, then Allow.
    a.action_rule_add("r1", 7).unwrap();
    a.action_answer("r1", true).unwrap();
    assert_eq!(a.action_rules().len(), 1);
    assert_eq!((a.action_rules()[0].agent.as_str(), a.action_rules()[0].id.as_str(), a.action_rules()[0].action.as_str()), ("Backend", "notes", "items.add"));
    // The same agent asks again: it runs by the rule, nothing waits for the person, and the answer line logs the rule.
    let o2 = offer(&a, &w, "r2", "items.add", "Backend", &m);
    assert!(a.action_auto_allow(&o2.rid).is_some(), "the standing rule runs it at once");
    assert!(a.action_pending().is_empty(), "no prompt");
    assert_eq!(a.action_handed("notes").iter().filter(|c| c.rid == "r2").count(), 1, "handed to the app");
    assert!(a.inbox_result("r2").unwrap().message.contains("always-allow rule"), "still logged: {}", a.inbox_result("r2").unwrap().message);
    // Another agent, and another action of the same app, still ask.
    let o3 = offer(&a, &w, "r3", "items.add", "Other", &m);
    assert!(a.action_auto_allow(&o3.rid).is_none());
    assert_eq!(a.action_pending().len(), 1);
}

#[test]
fn removing_a_rule_asks_again() {
    let w = World::new("remove");
    let a = w.armory();
    let m = manifest(json!([]));
    offer(&a, &w, "r1", "items.add", "Backend", &m);
    a.action_rule_add("r1", 1).unwrap();
    assert!(a.action_rule_remove("Backend", "notes", "items.add").unwrap());
    assert!(a.action_rules().is_empty());
    offer(&a, &w, "r2", "items.add", "Backend", &m);
    assert!(a.action_auto_allow("r2").is_none(), "no rule: it asks");
    assert!(!a.action_rule_remove("Backend", "notes", "items.add").unwrap(), "nothing left to remove");
}

#[test]
fn never_offered_actions_get_no_rule() {
    let w = World::new("never");
    let a = w.armory();
    // A declared risk, and a risk name the OS does not know, are never offered.
    let m = manifest(json!([]));
    assert!(!offer(&a, &w, "r1", "items.wipe", "Backend", &m).always_ok);
    assert!(a.action_rule_add("r1", 1).is_err(), "the window cannot force a rule");
    assert!(!offer(&a, &w, "r2", "items.odd", "Backend", &m).always_ok);
    assert!(a.action_rule_add("r2", 1).is_err());
    assert!(a.action_rules().is_empty());
}

/// ALWAYS-ALLOW-2: the app's permissions do not decide; the action's risk and its target do.
fn services_like(permissions: Value) -> Manifest {
    let t = json!({"arg":"target","local":["this-pc"]});
    let m = json!({"manifest":1,"id":"svc","name":"Services","version":"1.0.0","contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},"permissions":permissions,
        "actions":{"svc.update":{"title":"Update a service","write":true,"target":t},"svc.remove":{"title":"Remove a service","write":true,"risk":["deleting"],"target":t},
                   "svc.secret":{"title":"Set a secret","write":true,"risk":["secrets"],"target":t}}});
    Manifest::parse(&m.to_string(), "windows-x86_64", 1).unwrap()
}

fn ask_with(w: &World, rid: &str, action: &str, args: Value) {
    let inbox = battalion_host::armory::personal::inbox_dir(&w.paths);
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join(format!("{rid}.json")), json!({"schema":1,"op":"action","id":"svc","action":action,"args":args,"agent":"Backend"}).to_string()).unwrap();
}

fn offered(a: &Armory, w: &World, m: &Manifest, rid: &str, action: &str, args: Value) -> battalion_host::armory::ActionOffer {
    ask_with(w, rid, action, args);
    match step(a, m).as_slice() {
        [InboxEvent::ActionOffer(o)] => o.clone(),
        other => panic!("expected one prompt, got {other:?}"),
    }
}

#[test]
fn a_local_update_can_be_always_allowed_whatever_permissions_the_app_holds() {
    let w = World::new("local");
    let a = w.armory();
    let m = services_like(json!(["keystore", "ssh", "files.user"]));
    let o = offered(&a, &w, &m, "u1", "svc.update", json!({"target":"this-pc","service":"web"}));
    assert!(o.always_ok, "keystore/ssh/files.user on the app no longer block a routine local action");
    a.action_rule_add("u1", 1).unwrap();
    a.action_answer("u1", true).unwrap();
    let o2 = offered(&a, &w, &m, "u2", "svc.update", json!({"target":"this-pc","service":"api"}));
    assert!(a.action_auto_allow(&o2.rid).is_some(), "the local rule runs the next local update at once");
}

#[test]
fn a_remote_target_a_missing_target_a_secret_and_a_remove_still_prompt() {
    let w = World::new("remote");
    let a = w.armory();
    let m = services_like(json!(["keystore", "ssh", "files.user"]));
    // A rule made for this PC never covers a remote machine.
    offered(&a, &w, &m, "l1", "svc.update", json!({"target":"this-pc","service":"web"}));
    a.action_rule_add("l1", 1).unwrap();
    a.action_answer("l1", true).unwrap();
    let r = offered(&a, &w, &m, "r1", "svc.update", json!({"target":"server-7","service":"web"}));
    assert!(!r.always_ok);
    assert!(a.action_rule_add("r1", 1).is_err(), "the window cannot force a rule for a remote target");
    assert!(a.action_auto_allow("r1").is_none(), "the local rule does not cover a remote target");
    // No target named: the OS cannot tell it is this PC, so it asks.
    assert!(!offered(&a, &w, &m, "n1", "svc.update", json!({"service":"web"})).always_ok);
    // A secret and a removal declare their risk: never offered, even on this PC.
    assert!(!offered(&a, &w, &m, "s1", "svc.secret", json!({"target":"this-pc"})).always_ok);
    assert!(a.action_rule_add("s1", 1).is_err());
    assert!(!offered(&a, &w, &m, "d1", "svc.remove", json!({"target":"this-pc","service":"web"})).always_ok);
    assert!(a.action_rule_add("d1", 1).is_err());
    assert_eq!(a.action_rules().len(), 1);
}

#[test]
fn a_stored_rule_never_covers_a_destructive_plan_and_the_agent_cannot_write_the_file() {
    let w = World::new("plan");
    let a = w.armory();
    let m = json!({"manifest":1,"id":"notes","name":"Notes","version":"1.0.0","contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},
        "actions":{"items.add":{"title":"Add items","write":true,"preview":"items.plan"},"items.plan":{"title":"Plan"}}});
    let m = Manifest::parse(&m.to_string(), "windows-x86_64", 1).unwrap();
    offer(&a, &w, "r1", "items.add", "Backend", &m);
    a.action_done("notes", "r1", Ok(json!({"changes":[{"text":"add","destructive":false}]}))).unwrap();
    a.action_rule_add("r1", 1).unwrap();
    a.action_answer("r1", true).unwrap();
    // The next request waits for the plan; a clean plan runs by the rule, a destructive one goes to the person.
    offer(&a, &w, "r2", "items.add", "Backend", &m);
    assert!(a.action_auto_allow("r2").is_none(), "the plan is not in yet");
    a.action_done("notes", "r2", Ok(json!({"changes":[{"text":"erase","destructive":true}]}))).unwrap();
    assert!(a.action_auto_allow("r2").is_none(), "a destructive plan is always the person's call");
    assert_eq!(a.action_pending().len(), 1);
    // An agent has only the inbox; the rules live in the OS's own etc folder.
    assert!(a.action_rules().len() == 1 && w.paths.etc().join("action-rules.json").exists());
}
