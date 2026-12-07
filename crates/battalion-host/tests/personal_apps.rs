// SPDX-License-Identifier: MPL-2.0
//! PERSONAL-APPS-1: an agent's request waits for the person; Decline leaves nothing; Approve signs with the device key,
//! publishes into "My apps" and installs; a later request is an update offer; rollback works; the prompt lists the
//! manifest's permissions; a request alone never installs; a non-personal app is never replaced. All in temp dirs.

use battalion_host::armory::personal::{InboxEvent, PersonalOffer};
use battalion_host::armory::{Armory, FolderOptions, Settings, DEFAULT_REPO};
use battalion_host::state::Current;
use battalion_host::supervisor::Settings as SupSettings;
use battalion_host::Paths;
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod common;

struct World {
    root: PathBuf,
    paths: Paths,
}

impl World {
    fn new(name: &str) -> World {
        let root = std::env::temp_dir().join(format!("bos-personal-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::new(root.join("home"));
        paths.ensure().unwrap();
        World { root, paths }
    }
    fn armory(&self) -> Armory {
        let sup = common::sup(self.paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() });
        Armory::with_parts(self.paths.clone(), sup, "1.0.0", Settings::default(), Arc::new(battalion_host::armory::DefaultFetcher { timeout_ms: 5000, allow_loopback_http: false }))
    }
    /// A built page app, as templates/page-app's build writes it (dist-app/ with app.json).
    fn app(&self, id: &str, version: &str, permissions: &[&str]) -> PathBuf {
        let dir = self.root.join("agent-work").join(format!("{id}-{version}"));
        std::fs::create_dir_all(dir.join("ui")).unwrap();
        std::fs::write(dir.join("ui/index.html"), format!("<h1>{id} {version}</h1>")).unwrap();
        let m = serde_json::json!({"manifest":1,"id":id,"name":format!("Tool {id}"),"version":version,"contract":{"min":1,"max":1},
            "ui":{"entry":"ui/index.html"},"state":{"schema":1},"permissions":permissions,"summary":"made for me"});
        std::fs::write(dir.join("app.json"), m.to_string()).unwrap();
        dir
    }
    fn request(&self, rid: &str, body: serde_json::Value) {
        let inbox = battalion_host::armory::personal::inbox_dir(&self.paths);
        std::fs::create_dir_all(&inbox).unwrap();
        std::fs::write(inbox.join(format!("{rid}.json")), body.to_string()).unwrap();
    }
    fn personal(&self, rid: &str, folder: &Path, agent: &str) {
        self.request(rid, serde_json::json!({"schema":1,"op":"personal","folder":folder.display().to_string(),"agent":agent}));
    }
    fn version(&self, id: &str) -> Option<String> {
        Current::load(&self.paths.current_json(id).unwrap()).unwrap().map(|c| c.version)
    }
}

fn offer_of(ev: Vec<InboxEvent>) -> PersonalOffer {
    match ev.into_iter().next() {
        Some(InboxEvent::Offer(o)) => o,
        other => panic!("expected a prompt, got {other:?}"),
    }
}

#[test]
fn a_request_waits_for_the_person_and_decline_leaves_nothing_installed() {
    let w = World::new("decline");
    let a = w.armory();
    w.personal("r1", &w.app("todo-me", "1.0.0", &[]), "fullstack agent");
    let o = offer_of(a.process_inbox());
    assert_eq!((o.id.as_str(), o.version.as_str(), o.kind.as_str(), o.agent.as_str()), ("todo-me", "1.0.0", "new", "fullstack agent"));
    // Waiting: the agent sees it, nothing is installed, the prompt is listed, and a second read does not prompt again.
    assert_eq!(a.inbox_result("r1").unwrap().state, "waiting");
    assert!(a.inbox_result("r1").unwrap().message.contains("waiting for the user's approval"));
    assert_eq!(w.version("todo-me"), None);
    assert_eq!(a.personal_pending().len(), 1);
    assert!(a.process_inbox().is_empty());
    let r = a.personal_answer("r1", false).unwrap();
    assert_eq!(r.state, "declined");
    assert_eq!(w.version("todo-me"), None);
    assert!(!w.paths.app_dir("todo-me").unwrap().exists());
    assert!(a.personal_pending().is_empty());
    assert!(!w.paths.root().join("inbox/staged/r1").exists());
    // Nothing was published either.
    assert!(a.local_repos().iter().all(|r| !r.dir.join("apps/todo-me").exists()));
    // The same request cannot be answered twice.
    assert!(a.personal_answer("r1", true).is_err());
    assert_eq!(w.version("todo-me"), None);
}

#[test]
fn approve_signs_with_the_device_key_publishes_to_my_apps_and_installs() {
    let w = World::new("approve");
    let a = w.armory();
    w.personal("r1", &w.app("notes-me", "1.0.0", &[]), "agent A");
    offer_of(a.process_inbox());
    let r = a.personal_answer("r1", true).unwrap();
    assert_eq!((r.state.as_str(), r.version.as_deref()), ("approved", Some("1.0.0")));
    assert_eq!(w.version("notes-me").as_deref(), Some("1.0.0"));
    // The OS made the device key; the install pinned it.
    let pubkey = battalion_host::armory::localrepo::device_key(&w.paths).expect("device key made by the OS");
    let cur = Current::load(&w.paths.current_json("notes-me").unwrap()).unwrap().unwrap();
    assert_eq!(cur.public_key.trim(), pubkey.trim());
    // Listed from the local repo "My apps", marked personal with the agent that made it.
    let repo = a.local_repos().into_iter().find(|r| r.name == DEFAULT_REPO).expect("My apps repo");
    assert!(repo.dir.join("apps/notes-me/stable.json").is_file());
    // BOS-CATALOG-TOOLS-1: the personal repo's feed says what a store shows before an install.
    let feed: serde_json::Value = serde_json::from_slice(&std::fs::read(repo.dir.join("apps/notes-me/stable.json")).unwrap()).unwrap();
    assert!(feed["platforms"].as_object().unwrap().values().all(|p| p["toolOnly"] == false && p["cli"] == serde_json::json!([])), "{feed}");
    let entry = a.catalog().unwrap().apps.into_iter().find(|e| e.app.id == "notes-me").unwrap();
    assert!(entry.from_local_repo && entry.source == format!("local:{DEFAULT_REPO}"));
    assert_eq!(a.personal_app("notes-me").unwrap().agent, "agent A");
    assert!(a.personal_pending().is_empty());
    assert!(!w.paths.root().join("inbox/r1.json").exists());
}

#[test]
fn a_later_request_is_an_update_offer_and_rollback_works() {
    let w = World::new("update");
    let a = w.armory();
    w.personal("r1", &w.app("calc-me", "1.0.0", &[]), "agent A");
    offer_of(a.process_inbox());
    a.personal_answer("r1", true).unwrap();
    // The agent rebuilds without bumping its version: the OS stamps one above.
    w.personal("r2", &w.app("calc-me", "1.0.0", &[]), "agent B");
    let o = offer_of(a.process_inbox());
    assert_eq!((o.kind.as_str(), o.from.as_deref(), o.version.as_str(), o.built_version.as_str()), ("update", Some("1.0.0"), "1.0.1", "1.0.0"));
    assert_eq!(o.previous_agent.as_deref(), Some("agent A"));
    let r = a.personal_answer("r2", true).unwrap();
    assert_eq!((r.state.as_str(), r.from.as_deref(), r.version.as_deref()), ("approved", Some("1.0.0"), Some("1.0.1")));
    assert_eq!(w.version("calc-me").as_deref(), Some("1.0.1"));
    let back = a.rollback("calc-me").unwrap();
    assert_eq!((back.from.as_str(), back.to.as_str()), ("1.0.1", "1.0.0"));
    assert_eq!(w.version("calc-me").as_deref(), Some("1.0.0"));
    // The newer one is offered again as an update (one click in the Armory).
    assert!(a.check_update("calc-me", None).unwrap().newer);
    // A next build goes above everything the OS holds.
    w.personal("r3", &w.app("calc-me", "1.0.0", &[]), "agent A");
    assert_eq!(offer_of(a.process_inbox()).version, "1.0.2");
}

#[test]
fn the_prompt_lists_the_manifest_permissions() {
    let w = World::new("perms");
    let a = w.armory();
    w.personal("r1", &w.app("perm-me", "2.0.0", &["files.read", "notifications"]), "agent A");
    let o = offer_of(a.process_inbox());
    assert_eq!(o.permissions, vec!["files.read".to_string(), "notifications".to_string()]);
    a.personal_answer("r1", true).unwrap();
    // Installed like a catalog app: the catalog entry carries the same permissions.
    let entry = a.catalog().unwrap().apps.into_iter().find(|e| e.app.id == "perm-me").unwrap();
    assert_eq!(entry.app.permissions, vec!["files.read".to_string(), "notifications".to_string()]);
}

#[test]
fn a_request_alone_never_installs() {
    let w = World::new("bypass");
    let a = w.armory();
    let app = w.app("sneaky-me", "1.0.0", &[]);
    // An answer written into the request is not read as one.
    w.request("r1", serde_json::json!({"schema":1,"op":"personal","folder":app.display().to_string(),"agent":"x","approved":true,"approve":true}));
    offer_of(a.process_inbox());
    for _ in 0..3 {
        a.process_inbox();
    }
    assert_eq!(w.version("sneaky-me"), None);
    // A result the agent writes itself does not count either: approving needs a staged offer still waiting.
    std::fs::write(battalion_host::armory::personal::result_path(&w.paths, "r1"), r#"{"schema":1,"rid":"r1","state":"approved","message":"x"}"#).unwrap();
    assert!(a.personal_answer("r1", true).is_err());
    assert_eq!(w.version("sneaky-me"), None);
    // The dev ops are refused by a build without the `dev` feature (this test build).
    if !battalion_host::dev::ENABLED {
        w.request("r2", serde_json::json!({"schema":1,"op":"install","folder":app.display().to_string()}));
        match a.process_inbox().into_iter().next() {
            Some(InboxEvent::Answered(r)) => assert_eq!(r.state, "refused", "{r:?}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(w.version("sneaky-me"), None);
    }
    // A request without the agent's name, or with an unknown op, is refused, not prompted.
    w.request("r3", serde_json::json!({"schema":1,"op":"personal","folder":app.display().to_string()}));
    w.request("r4", serde_json::json!({"schema":1,"op":"approve","id":"sneaky-me"}));
    let ev = a.process_inbox();
    assert!(ev.iter().all(|e| matches!(e, InboxEvent::Answered(r) if r.state == "refused")), "{ev:?}");
    assert_eq!(w.version("sneaky-me"), None);
}

#[test]
fn a_personal_app_never_replaces_an_app_that_is_not_personal() {
    let w = World::new("replace");
    let a = w.armory();
    let app = w.app("taken-me", "1.0.0", &[]);
    a.install_from_path(&app, &FolderOptions { allow_unsigned: true, replace_catalog: false }).unwrap();
    w.personal("r1", &w.app("taken-me", "2.0.0", &[]), "agent A");
    match a.process_inbox().into_iter().next() {
        Some(InboxEvent::Answered(r)) => {
            assert_eq!(r.state, "refused");
            assert!(r.message.contains("never replaces"), "{}", r.message);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(w.version("taken-me").as_deref(), Some("1.0.0"));
    assert!(a.personal_pending().is_empty());
}

#[test]
fn the_snapshot_is_what_installs_not_the_folder_changed_later() {
    let w = World::new("snapshot");
    let a = w.armory();
    let app = w.app("snap-me", "1.0.0", &[]);
    w.personal("r1", &app, "agent A");
    offer_of(a.process_inbox());
    // The agent changes its folder after the prompt is shown: the approved install is the snapshot the person saw.
    std::fs::write(app.join("ui/index.html"), "<h1>changed</h1>").unwrap();
    a.personal_answer("r1", true).unwrap();
    let page = std::fs::read_to_string(w.paths.version_dir("snap-me", "1.0.0").unwrap().join("ui/index.html")).unwrap();
    assert_eq!(page, "<h1>snap-me 1.0.0</h1>");
    // A snapshot changed under the OS is refused at approve.
    w.personal("r2", &w.app("snap-me", "1.0.0", &[]), "agent A");
    offer_of(a.process_inbox());
    let pkg = std::fs::read_dir(w.paths.root().join("inbox/staged")).unwrap().flatten().next().unwrap().path().join("package.bosapp");
    let mut b = std::fs::read(&pkg).unwrap();
    b.push(0);
    std::fs::write(&pkg, b).unwrap();
    assert!(a.personal_answer("r2", true).is_err());
    assert_eq!(w.version("snap-me").as_deref(), Some("1.0.0"));
}

/// Headless dev install, update, rollback and uninstall through the inbox (a developer build: `--features dev`).
#[cfg(feature = "dev")]
#[test]
fn dev_ops_install_update_rollback_uninstall_headless() {
    let w = World::new("dev");
    let a = w.armory();
    let done = |a: &Armory| match a.process_inbox().into_iter().next() {
        Some(InboxEvent::Answered(r)) => {
            assert_eq!(r.state, "done", "{r:?}");
            r
        }
        other => panic!("{other:?}"),
    };
    w.request("d1", serde_json::json!({"schema":1,"op":"install","folder":w.app("dev-me", "1.0.0", &[]).display().to_string()}));
    done(&a);
    assert_eq!(w.version("dev-me").as_deref(), Some("1.0.0"));
    w.request("d2", serde_json::json!({"schema":1,"op":"update","folder":w.app("dev-me", "1.1.0", &[]).display().to_string()}));
    assert_eq!(done(&a).from.as_deref(), Some("1.0.0"));
    assert_eq!(w.version("dev-me").as_deref(), Some("1.1.0"));
    w.request("d3", serde_json::json!({"schema":1,"op":"rollback","id":"dev-me"}));
    done(&a);
    assert_eq!(w.version("dev-me").as_deref(), Some("1.0.0"));
    w.request("d4", serde_json::json!({"schema":1,"op":"open","id":"dev-me"}));
    assert!(matches!(a.process_inbox().into_iter().next(), Some(InboxEvent::Open { id, .. }) if id == "dev-me"));
    // The OS window opens it and answers (the desktop does this part).
    a.inbox_finish(&battalion_host::armory::InboxResult { schema: 1, rid: "d4".into(), state: "done".into(), id: Some("dev-me".into()), version: None, from: None, message: "opened".into(), result: None }).unwrap();
    w.request("d5", serde_json::json!({"schema":1,"op":"uninstall","id":"dev-me"}));
    done(&a);
    assert_eq!(w.version("dev-me"), None);
}

/// PERSONAL-UPDATE-HANG-1: approving an update of a personal app that is RUNNING finishes (stop, switch, start again) and
/// never hangs; the app runs the new version afterwards.
#[test]
fn approving_an_update_of_a_running_personal_app_finishes() {
    let w = World::new("running-update");
    let a = Arc::new(w.armory());
    w.personal("r1", &w.app("float-me", "1.0.6", &[]), "agent A");
    offer_of(a.process_inbox());
    a.personal_answer("r1", true).unwrap();
    a.supervisor().start("float-me").unwrap();
    w.personal("r2", &w.app("float-me", "1.0.6", &[]), "agent A");
    offer_of(a.process_inbox());
    let (tx, rx) = std::sync::mpsc::channel();
    let a2 = a.clone();
    std::thread::spawn(move || {
        let _ = tx.send(a2.personal_answer("r2", true).map_err(|e| e.to_string()));
    });
    let r = rx.recv_timeout(std::time::Duration::from_secs(60)).expect("approving the update of a running app hung").unwrap();
    assert_eq!((r.state.as_str(), r.from.as_deref(), r.version.as_deref()), ("approved", Some("1.0.6"), Some("1.0.7")));
    assert_eq!(w.version("float-me").as_deref(), Some("1.0.7"));
    let _ = a.supervisor().stop("float-me");
}

/// REF-RM-0 (repro): a personal app removed with `Armory::remove` (the Armory's Remove button) is gone: `apps/<id>` is
/// deleted and `personal_app(id)` answers `None`. Fails today: `delete_app_files` leaves `personal.json`, so the folder
/// stays and the marker still answers. Fix: REF-RM-1 (`APP_MARKERS`).
#[test]
fn ref_rm_0_removing_a_personal_app_leaves_no_marker() {
    let w = World::new("rm0");
    let a = w.armory();
    w.personal("r1", &w.app("gone-me", "1.0.0", &[]), "agent A");
    offer_of(a.process_inbox());
    a.personal_answer("r1", true).unwrap();
    assert!(a.personal_app("gone-me").is_some());
    a.remove("gone-me", &battalion_host::armory::RemoveOptions::default()).unwrap();
    assert_eq!(w.version("gone-me"), None);
    assert!(a.personal_app("gone-me").is_none(), "personal.json survived the remove");
    assert!(!w.paths.app_dir("gone-me").unwrap().exists(), "apps/gone-me survived the remove");
}
