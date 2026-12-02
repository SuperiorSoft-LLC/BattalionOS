// SPDX-License-Identifier: MPL-2.0
//! PUSH-1: notices from the PC to the paired phone, end to end with no mock. The PC's real share server (loopback, port 0)
//! queues a notice per paired phone; the phone half (what the Android background job calls over JNI) fetches it over the
//! pinned TLS, then acks it; a second phone keeps its own copy; the switch off, a revoke and "My apps" changes behave.
//! Temp homes only.

use battalion_host::armory::devicekey::DeviceKey;
use battalion_host::armory::pcrepo::notices::{NewNotice, KIND_APP, KIND_NEW_APP, KIND_TEST};
use battalion_host::armory::pcrepo::{PcRepo, Settings as PcSettings, NOTICES_OFF, NO_PHONE};
use battalion_host::armory::pcsource::{ack_pc_notices, fetch_pc_notices};
use battalion_host::armory::{Armory, DefaultFetcher, Settings};
use battalion_host::supervisor::Settings as SupSettings;
use battalion_host::Paths;
use std::sync::Arc;

mod common;

fn side(root: &std::path::Path, name: &str) -> Paths {
    let paths = Paths::new(root.join(name));
    paths.ensure().unwrap();
    paths
}

fn armory(paths: &Paths) -> Armory {
    let sup = common::sup(paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() });
    Armory::with_parts(paths.clone(), sup, "1.0.0", Settings { http_timeout_ms: 10_000, ..Settings::default() }, Arc::new(DefaultFetcher { timeout_ms: 10_000, allow_loopback_http: false }))
}

/// "My apps" on the PC, with `apps` (id, name, stable version) signed for this PC's device key.
fn my_apps(pc: &Paths, apps: &[(&str, &str, &str)]) {
    let key = DeviceKey::load_or_create(pc).unwrap().public_line();
    let repo = pc.root().join("local-repos").join("my-apps");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("repo.json"), r#"{"schema":1,"name":"My apps"}"#).unwrap();
    let mut list = Vec::new();
    for (id, name, version) in apps {
        let dir = repo.join("apps").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("stable.json"), serde_json::json!({"version": version, "contract": 1, "platforms": {}}).to_string()).unwrap();
        list.push(serde_json::json!({"id": id, "name": name, "publicKey": key, "contract": {"min": 1, "max": 1}, "channels": {"stable": format!("apps/{id}/stable.json")}}));
    }
    std::fs::write(repo.join("catalog.json"), serde_json::json!({"schema": 2, "apps": list}).to_string()).unwrap();
}

fn note(title: &str) -> NewNotice {
    NewNotice { kind: KIND_APP.into(), title: title.into(), text: "body".into(), tag: None, route: Some("app:notes".into()) }
}

#[test]
fn a_pc_notice_reaches_each_paired_phone_once_and_is_acked() {
    let root = std::env::temp_dir().join(format!("bos-push1-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (pc, phone, phone2) = (side(&root, "pc"), side(&root, "phone"), side(&root, "phone2"));
    // A long scan interval: the test drives the "My apps" look itself.
    let share = PcRepo::with_settings(pc.clone(), PcSettings { port: 0, notice_scan_ms: 3_600_000, ..PcSettings::default() });
    assert!(share.status().notices, "on by default");
    assert_eq!(share.send_test().unwrap_err().to_string(), "turn on Share My apps with my phone first");
    share.set_sharing(true, false).unwrap();
    assert_eq!(share.send_test().unwrap_err().to_string(), NO_PHONE);
    assert_eq!(share.notify(&note("nobody")).unwrap(), 0, "no phone: nothing queued");

    let src = armory(&phone).pc_pair(&share.pair().unwrap().payload, "Pixel").unwrap();
    let src2 = armory(&phone2).pc_pair(&share.pair().unwrap().payload, "Tablet").unwrap();
    assert!(fetch_pc_notices(&phone).is_empty());

    // The test button and an app notice: each phone gets its own copy, over the pinned TLS.
    assert_eq!(share.send_test().unwrap(), 2);
    assert_eq!(share.notify(&note("Reminder 7:30")).unwrap(), 2);
    let got = fetch_pc_notices(&phone);
    assert_eq!(got.iter().map(|n| n.notice.kind.as_str()).collect::<Vec<_>>(), [KIND_TEST, KIND_APP]);
    assert!(got[0].notice.title.starts_with("Test from "), "{:?}", got[0]);
    assert_eq!((got[1].notice.title.as_str(), got[1].notice.route.as_deref(), got[1].pc.as_str()), ("Reminder 7:30", Some("app:notes"), src.id.as_str()));
    assert_eq!(share.status().queued_notices, 4);

    // Fetching again without an ack gives the same notices (nothing is lost between the fetch and the screen).
    assert_eq!(fetch_pc_notices(&phone), got);
    let ids: Vec<String> = got.iter().map(|n| n.notice.id.clone()).collect();
    assert_eq!(ack_pc_notices(&phone, &src.id, &ids), 2);
    assert!(fetch_pc_notices(&phone).is_empty(), "acked");
    assert_eq!(fetch_pc_notices(&phone2).len(), 2, "the other phone keeps its own copy");

    // The switch off: nothing is queued and the test says why.
    share.set_notices(false).unwrap();
    assert_eq!(share.notify(&note("off")).unwrap(), 0);
    assert_eq!(share.send_test().unwrap_err().to_string(), NOTICES_OFF);
    share.set_notices(true).unwrap();
    assert!(share.share().enabled, "the notices switch leaves sharing as it was");

    // "My apps": the first look only records; a new app and a new version each queue one notice.
    my_apps(&pc, &[("notes", "Notes", "1.0.0")]);
    assert_eq!(share.scan_my_apps().unwrap(), 0);
    my_apps(&pc, &[("notes", "Notes", "1.1.0"), ("todo", "Todo", "0.1.0")]);
    assert_eq!(share.scan_my_apps().unwrap(), 4, "two notices for two phones");
    assert_eq!(share.scan_my_apps().unwrap(), 0, "no change, no notice");
    let fresh = fetch_pc_notices(&phone);
    assert!(fresh.iter().all(|n| n.notice.kind == KIND_NEW_APP), "{fresh:?}");
    assert_eq!(fresh.iter().map(|n| (n.notice.title.as_str(), n.notice.route.as_deref())).collect::<Vec<_>>(), [("Notes 1.1.0 on your PC", Some("pc:notes")), ("New from your PC: Todo", Some("pc:todo"))]);

    // Revoked: its notices go, and the phone can no longer fetch or ack.
    assert!(share.revoke(&src2.id).unwrap());
    assert!(fetch_pc_notices(&phone2).is_empty());
    assert_eq!(ack_pc_notices(&phone2, &src2.id, &["x".to_string()]), 0);
    assert_eq!(share.status().queued_notices, 2, "only the first phone's two");
    share.stop();
    let _ = std::fs::remove_dir_all(&root);
}
