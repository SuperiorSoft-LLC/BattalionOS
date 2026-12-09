// SPDX-License-Identifier: MPL-2.0
//! COLL-SYNC-2: declared collections through the Armory: the prompt names them, install writes a missing definition and
//! never replaces one, the registry follows install, update and remove, and removing the last app deletes nothing.

use battalion_host::armory::personal::InboxEvent;
use battalion_host::armory::{Armory, RemoveOptions, Settings};
use battalion_host::supervisor::Settings as SupSettings;
use battalion_host::Paths;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

mod common;

fn world() -> (PathBuf, Paths, Armory) {
    let root = std::env::temp_dir().join(format!("bos-collections-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = Paths::new(root.join("home"));
    paths.ensure().unwrap();
    // The OS files root of this test: never the person's own.
    std::fs::write(paths.os_json(), json!({"fs": {"root": root.join("files")}}).to_string()).unwrap();
    let sup = common::sup(paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() });
    let a = Armory::with_parts(paths.clone(), sup, "1.0.0", Settings::default(), Arc::new(battalion_host::armory::DefaultFetcher { timeout_ms: 5000, allow_loopback_http: false }));
    (root, paths, a)
}

fn ask(root: &std::path::Path, paths: &Paths, a: &Armory, rid: &str, id: &str, version: &str, collections: Value, definition: &str) -> Vec<String> {
    let dir = root.join("work").join(rid);
    std::fs::create_dir_all(dir.join("ui")).unwrap();
    std::fs::write(dir.join("ui/index.html"), "x").unwrap();
    std::fs::write(dir.join("def.json"), definition).unwrap();
    let m = json!({"manifest":1,"id":id,"name":id,"version":version,"contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},"state":{"schema":1},"collections":collections});
    std::fs::write(dir.join("app.json"), m.to_string()).unwrap();
    let inbox = battalion_host::armory::personal::inbox_dir(paths);
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join(format!("{rid}.json")), json!({"schema":1,"op":"personal","folder":dir.display().to_string(),"agent":"t"}).to_string()).unwrap();
    let uses = match a.process_inbox().into_iter().next() {
        Some(InboxEvent::Offer(o)) => {
            assert_eq!(o.approval_request(1).uses, o.uses);
            o.uses
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(a.personal_answer(rid, true).unwrap().state, "approved");
    uses
}

#[test]
fn install_update_and_remove_drive_the_registry_and_never_lose_a_definition() {
    let (root, paths, a) = world();
    let kept = root.join("files/Collections/things/collection.json");
    let one = json!({"things": {"title": "Things", "access": "readwrite", "sync": true, "definition": "def.json"}});
    let uses = ask(&root, &paths, &a, "r1", "one-me", "1.0.0", one.clone(), "{\"v\":1}");
    assert_eq!(uses, ["Things"]);
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "{\"v\":1}");
    ask(&root, &paths, &a, "r2", "two-me", "1.0.0", json!({"things": {"title": "Other name", "access": "read"}}), "{}");
    let reg = a.collections().unwrap();
    assert_eq!(reg["things"].title, "Things");
    assert_eq!(reg["things"].apps.keys().collect::<Vec<_>>(), ["one-me", "two-me"]);
    assert!(reg["things"].sync_wanted);
    // An update with another definition keeps the file that is there, and its new collection appears.
    let more = json!({"things": one["things"], "extra": {"title": "Extra", "access": "read", "definition": "def.json"}});
    ask(&root, &paths, &a, "r3", "one-me", "1.0.1", more, "{\"v\":2}");
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "{\"v\":1}");
    assert_eq!(std::fs::read_to_string(root.join("files/Collections/extra/collection.json")).unwrap(), "{\"v\":2}");
    assert_eq!(a.collections().unwrap().len(), 2);
    a.remove("one-me", &RemoveOptions::default()).unwrap();
    let reg = a.collections().unwrap();
    assert_eq!(reg.keys().collect::<Vec<_>>(), ["things"]);
    assert!(!reg["things"].sync_wanted);
    a.remove("two-me", &RemoveOptions::default()).unwrap();
    assert!(a.collections().unwrap().is_empty());
    assert!(kept.is_file(), "removing the last app deletes nothing");
    let _ = std::fs::remove_dir_all(&root);
}
