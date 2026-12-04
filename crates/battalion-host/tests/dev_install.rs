// SPDX-License-Identifier: MPL-2.0
//! DEV-INSTALL-1: a paired phone installs a test app straight from one of the PC's linked local repos (a checkout like
//! `Dev\local-repo`, signed by its own test key), before any release. End to end with no mock: the PC's real share server
//! (loopback, port 0) and the phone's Armory over the pinned TLS. Two switches, both off by default: the PC's "Share my local
//! repos with my phone" and the phone's "Developer installs". Then a republish on the PC is an update on the phone, and a
//! "New from your PC" notice. Temp homes and throwaway keys only.

use battalion_host::armory::pcrepo::{PcRepo, Settings as PcSettings};
use battalion_host::armory::{key_fingerprint, Armory, DefaultFetcher, Settings, UpdateOptions};
use battalion_host::state::Current;
use battalion_host::supervisor::{platform_key, Settings as SupSettings};
use battalion_host::Paths;
use ed25519_dalek::SigningKey;
use std::io::{Cursor, Write};
use std::sync::Arc;

mod common;
#[path = "support/pc_mock.rs"]
#[allow(dead_code)]
mod pc_mock;
use pc_mock::{pub_b64, publish};

fn side(root: &std::path::Path, name: &str) -> Paths {
    let paths = Paths::new(root.join(name));
    paths.ensure().unwrap();
    paths
}

fn armory(paths: &Paths) -> Armory {
    let sup = common::sup(paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() });
    Armory::with_parts(paths.clone(), sup, "1.0.0", Settings { http_timeout_ms: 10_000, ..Settings::default() }, Arc::new(DefaultFetcher { timeout_ms: 10_000, allow_loopback_http: false }))
}

fn zip(id: &str, version: &str) -> Vec<u8> {
    let manifest = serde_json::json!({"manifest":1,"id":id,"name":"Calendar","version":version,"contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},"state":{"schema":1}});
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    w.start_file("app.json", o).unwrap();
    w.write_all(manifest.to_string().as_bytes()).unwrap();
    w.start_file("ui/index.html", o).unwrap();
    w.write_all(format!("<h1>calendar {version}</h1>").as_bytes()).unwrap();
    w.finish().unwrap().into_inner()
}

fn version(paths: &Paths, id: &str) -> Option<String> {
    Current::load(&paths.current_json(id).unwrap()).unwrap().map(|c| c.version)
}

fn listed(a: &Armory, id: &str) -> bool {
    a.catalog().unwrap().apps.iter().any(|e| e.app.id == id)
}

#[test]
fn a_paired_phone_installs_and_updates_a_test_app_from_the_pcs_linked_local_repo() {
    let root = std::env::temp_dir().join(format!("bos-devinstall-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (pc, phone) = (side(&root, "pc"), side(&root, "phone"));
    let platform = platform_key();

    // The PC: a checkout elsewhere holding a linkable catalog, signed by a test publisher key, linked in its Armory.
    let test_key = SigningKey::from_bytes(&[7; 32]);
    let checkout = root.join("dev-local-repo");
    publish(&checkout, "calendar", "Calendar", "0.3.0", &platform, &zip("calendar", "0.3.0"), &test_key, &test_key);
    armory(&pc).link_local_repo("Dev local repo", &checkout).unwrap();
    // An unlinked local repo whose entry is signed by a foreign key: never served (the PC's own Armory would not list it).
    let scratch = pc.root().join("local-repos").join("scratch");
    publish(&scratch, "stray", "Stray", "1.0.0", &platform, &zip("stray", "1.0.0"), &test_key, &test_key);
    std::fs::write(scratch.join("repo.json"), r#"{"schema":1,"name":"Scratch"}"#).unwrap();

    let share = PcRepo::with_settings(pc.clone(), PcSettings { port: 0, notice_scan_ms: 3_600_000, ..PcSettings::default() });
    assert!(!share.status().local_repos, "off by default");
    share.set_sharing(true, false).unwrap();
    let a = armory(&phone);
    assert!(!a.developer_installs(), "off by default");
    let src = a.pc_pair(&share.pair().unwrap().payload, "Pixel").unwrap();

    // The PC shares My apps only: the test app is not on the wire at all.
    assert!(!listed(&a, "calendar"));
    assert!(!a.catalog().unwrap().rejected.iter().any(|(id, _)| id == "calendar"), "not even offered");

    // The PC shares its local repos; the phone's Developer installs is still off: not listed, and the reason says what to do.
    let st = share.set_local_repos(true).unwrap();
    assert!(st.local_repos && st.enabled, "sharing itself is unchanged");
    let l = a.catalog().unwrap();
    assert!(!l.apps.iter().any(|e| e.app.id == "calendar"));
    let why = l.rejected.iter().find(|(id, _)| id == "calendar").map(|(_, w)| w.clone()).unwrap_or_default();
    assert!(why.contains("Developer installs"), "{why}");
    assert!(!l.apps.iter().any(|e| e.app.id == "stray") && !l.rejected.iter().any(|(id, _)| id == "stray"), "an unlinked repo's foreign key is never served");

    // Developer installs on: listed from the PC, under its repos folder, with the test key's fingerprint for the confirm.
    a.set_developer_installs(true).unwrap();
    assert!(a.developer_installs());
    let l = a.catalog().unwrap();
    let e = l.apps.iter().find(|e| e.app.id == "calendar").expect("listed");
    assert_eq!(e.source, format!("pc:{}", src.id));
    assert!(e.app.channels["stable"].starts_with(&format!("pc://{}/v1/repos/dev-local-repo/apps/calendar/", src.id)), "{:?}", e.app.channels);
    assert_eq!(a.pc_test_key(e), key_fingerprint(&pub_b64(&test_key)));
    assert!(a.pc_test_key(e).is_some());
    a.install("calendar", "stable").unwrap();
    assert_eq!(version(&phone, "calendar").as_deref(), Some("0.3.0"));

    // A republish on the PC: the phone sees the newer version on its next read, and gets a "New from your PC" notice.
    assert_eq!(share.scan_my_apps().unwrap(), 0, "the first look only records");
    publish(&checkout, "calendar", "Calendar", "0.3.1", &platform, &zip("calendar", "0.3.1"), &test_key, &test_key);
    assert_eq!(share.scan_my_apps().unwrap(), 1, "one notice for the paired phone");
    let notes = battalion_host::armory::pcsource::fetch_pc_notices(&phone);
    assert!(notes.iter().any(|n| n.notice.title.contains("Calendar") || n.notice.text.contains("0.3.1")), "{notes:?}");
    assert!(a.check_update("calendar", None).unwrap().newer);
    a.update("calendar", &UpdateOptions::default()).unwrap();
    assert_eq!(version(&phone, "calendar").as_deref(), Some("0.3.1"));

    // A package signed by another key than the one pinned at install is refused, however the PC lists it.
    let other = SigningKey::from_bytes(&[9; 32]);
    publish(&checkout, "calendar", "Calendar", "0.3.2", &platform, &zip("calendar", "0.3.2"), &other, &test_key);
    assert!(a.update("calendar", &UpdateOptions::default()).is_err());
    assert_eq!(version(&phone, "calendar").as_deref(), Some("0.3.1"));

    // Developer installs off again: the test app leaves the list; the installed copy stays.
    a.set_developer_installs(false).unwrap();
    assert!(!listed(&a, "calendar"));
    assert_eq!(version(&phone, "calendar").as_deref(), Some("0.3.1"));

    // The PC stops sharing its local repos: gone from the wire again.
    a.set_developer_installs(true).unwrap();
    share.set_local_repos(false).unwrap();
    assert!(!listed(&a, "calendar"));
    share.stop();
    let _ = std::fs::remove_dir_all(&root);
}
