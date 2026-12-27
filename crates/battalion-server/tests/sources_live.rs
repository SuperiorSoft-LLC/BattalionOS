// SPDX-License-Identifier: MPL-2.0
//! BOS-SRV-SOURCES-1: a running bos-server follows os.json `armory.sources` without a restart (SOURCES-LIVE-1 on the server).
//! Reproduced first on the integration head: the core alone (no runner) kept the old list after os.json changed.

#[path = "../../battalion-host/src/test_home.rs"]
mod test_home;

use battalion_host::Paths;
use std::time::{Duration, Instant};

#[test]
fn a_running_server_follows_an_os_json_source_edit_and_tells_the_shell() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("home"));
    paths.ensure().unwrap();
    std::fs::write(paths.os_json(), r#"{"armory":{"sources":["https://example.test/a.json"]}}"#).unwrap();
    test_home::pin_files_root(&paths.os_json(), &dir.path().join("owner-files"));
    let booted = battalion_server::start_core(paths.clone());
    battalion_server::start_sources(&booted.shell);
    let seq = booted.shell.events().since(0, Duration::ZERO).0;
    // The edit, written the way the operator's tools do (a temp file, then a rename).
    use base64::Engine;
    let key = base64::engine::general_purpose::STANDARD.encode([b"Ed".as_slice(), &[7u8; 8], &[9u8; 32]].concat());
    let cat = dir.path().join("bos-catalog.json");
    std::fs::write(&cat, serde_json::json!({"schema": 2, "apps": [{"id": "livetest", "name": "livetest", "publicKey": key, "contract": {"min": 1, "max": 1},
        "channels": {"stable": "file:///nonexistent/feed.json"}}]}).to_string()).unwrap();
    let s = cat.display().to_string().replace('\\', "/");
    let url = if s.starts_with('/') { format!("file://{s}") } else { format!("file:///{s}") };
    let tmp = paths.os_json().with_extension("json.tmp");
    // Only the sources change: the pinned Files root stays in the file.
    let mut doc: serde_json::Value = serde_json::from_slice(&std::fs::read(paths.os_json()).unwrap()).unwrap();
    doc["armory"]["sources"] = serde_json::json!(["https://example.test/a.json", url]);
    std::fs::write(&tmp, doc.to_string()).unwrap();
    std::fs::rename(&tmp, paths.os_json()).unwrap();
    let until = Instant::now() + Duration::from_secs(20);
    let followed = loop {
        let urls = booted.shell.core.armory.source_urls();
        if urls.iter().any(|u| u.contains("bos-catalog")) && booted.shell.core.armory.catalog().is_ok_and(|l| l.apps.iter().any(|a| a.app.id == "livetest")) {
            break true;
        }
        if Instant::now() > until {
            break false;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(followed, "the server did not follow os.json: {:?}", booted.shell.core.armory.source_urls());
    // The shell's clients hear one `os://sources-changed`.
    let told = loop {
        if booted.shell.events().since(seq, Duration::ZERO).1.iter().any(|e| e.kind == "os://sources-changed") {
            break true;
        }
        if Instant::now() > until {
            break false;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(told, "no os://sources-changed event");
}
