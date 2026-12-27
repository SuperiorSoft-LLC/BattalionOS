// SPDX-License-Identifier: MPL-2.0
//! OS-INBOX-1: after the per-person migration the OS reads `users/owner/inbox/`; an agent's tool writes `<home>/inbox/` and waits
//! for `<home>/inbox/<rid>.result.json`. The request is handed over while fresh, answered within one read, and the answer is
//! copied back where the writer waits. A stale request is left alone. Temp homes only.
use battalion_host::armory::personal::InboxEvent;
use battalion_host::armory::{Armory, Settings};
use battalion_host::supervisor::Settings as SupSettings;
use battalion_host::Paths;
use serde_json::json;
use std::sync::Arc;

mod common;

fn world(name: &str, s: Settings) -> (common::TestDir, Paths, Armory) {
    let root = common::TestDir::new(&format!("bos-legacy-inbox-{name}"));
    let paths = Paths::new(root.join("home"));
    paths.ensure().unwrap();
    // the migration's commit point: from now on the person's folder is users/owner
    std::fs::create_dir_all(paths.etc()).unwrap();
    std::fs::write(paths.users_json(), "{}").unwrap();
    assert_ne!(paths.inbox_dir(), paths.root().join("inbox"));
    let sup = common::sup(paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() });
    let a = Armory::with_parts(paths.clone(), sup, "1.0.0", s, Arc::new(battalion_host::armory::DefaultFetcher { timeout_ms: 5000, allow_loopback_http: false }));
    (root, paths, a)
}

fn ask(paths: &Paths, rid: &str) {
    let legacy = paths.root().join("inbox");
    std::fs::create_dir_all(&legacy).unwrap();
    std::fs::write(legacy.join(format!("{rid}.json")), json!({"schema":1,"op":"action","id":"services","action":"services_catalog","agent":"pm"}).to_string()).unwrap();
}

#[test]
fn a_request_in_the_home_inbox_is_answered_and_the_answer_is_copied_back() {
    let (_r, paths, a) = world("fresh", Settings::default());
    ask(&paths, "a1-1");
    let ev = a.process_inbox();
    assert!(matches!(ev.as_slice(), [InboxEvent::ActionAsked(_)]), "the request was read: {ev:?}");
    // the desktop then decides with the manifest; no such app = refused, written as the answer
    let InboxEvent::ActionAsked(req) = ev.into_iter().next().unwrap() else { unreachable!() };
    a.action_request(&req, Err("not installed".into()), None);
    a.process_inbox(); // the next read copies the answer back
    let back = paths.root().join("inbox").join("a1-1.result.json");
    let text = std::fs::read_to_string(&back).expect("the writer finds its answer where it waits");
    assert!(text.contains("refused"), "{text}");
}

#[test]
fn a_stale_request_is_left_alone() {
    let (_r, paths, a) = world("stale", Settings { legacy_inbox_max_age_ms: 0, ..Settings::default() });
    ask(&paths, "a1-2");
    assert!(a.process_inbox().is_empty());
    assert!(!paths.root().join("inbox").join("a1-2.result.json").exists());
}
