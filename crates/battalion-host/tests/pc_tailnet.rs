// SPDX-License-Identifier: MPL-2.0
//! PC-TAILNET-1, emulated on loopback with the REAL share server and the phone's "Your PC" source (temp homes, port 0, no
//! LAN mode, nothing else opened): the phone tries each endpoint in order and remembers the one that answered; it learns
//! the PC's current addresses from `/v1/hello` (an address the PC gained after pairing, standing in for an overlay such as
//! Tailscale), drops one the PC no longer has, and reaches the PC at the new address once the old one is gone.

use battalion_host::armory::pcrepo::{payload, PcRepo, Settings as PcSettings};
use battalion_host::armory::personal::InboxEvent;
use battalion_host::armory::{Armory, DefaultFetcher, Settings};
use battalion_host::supervisor::Settings as SupSettings;
use battalion_host::Paths;
use std::sync::Arc;

mod common;

fn armory(paths: &Paths) -> Armory {
    let sup = common::sup(paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() });
    Armory::with_parts(paths.clone(), sup, "1.0.0", Settings { http_timeout_ms: 10_000, ..Settings::default() }, Arc::new(DefaultFetcher { timeout_ms: 10_000, allow_loopback_http: false }))
}

/// A port nothing listens on (bound, then let go): a dial there is refused at once, like a home address seen from work.
fn dead_endpoint() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    format!("https://127.0.0.1:{}", l.local_addr().unwrap().port())
}

fn stored(paths: &Paths) -> (Vec<String>, Option<String>) {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(paths.os_json()).unwrap()).unwrap();
    let s = &v["armory"]["pcSources"][0];
    (s["endpoints"].as_array().unwrap().iter().map(|e| e.as_str().unwrap().to_string()).collect(), s["lastOk"].as_str().map(str::to_string))
}

fn set_endpoints(paths: &Paths, eps: &[String]) {
    let mut v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(paths.os_json()).unwrap()).unwrap();
    v["armory"]["pcSources"][0]["endpoints"] = serde_json::json!(eps);
    std::fs::write(paths.os_json(), v.to_string()).unwrap();
}

#[test]
fn the_phone_tries_each_address_learns_new_ones_and_remembers_what_answered() {
    let root = tempfile::tempdir().unwrap();
    let (pc, phone) = (Paths::new(root.path().join("pc")), Paths::new(root.path().join("phone")));
    pc.ensure().unwrap();
    phone.ensure().unwrap();
    // One small app in the PC's My apps, so its catalog has something to list.
    let pc_armory = armory(&pc);
    let app = root.path().join("app");
    std::fs::create_dir_all(app.join("ui")).unwrap();
    std::fs::write(app.join("ui/index.html"), "<h1>hi</h1>").unwrap();
    std::fs::write(app.join("app.json"), serde_json::json!({"manifest":1,"id":"hi","name":"Hi","version":"1.0.0","contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},"state":{"schema":1}}).to_string()).unwrap();
    let inbox = battalion_host::armory::personal::inbox_dir(&pc);
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join("r1.json"), serde_json::json!({"schema":1,"op":"personal","folder":app.display().to_string(),"agent":"test"}).to_string()).unwrap();
    assert!(matches!(pc_armory.process_inbox().into_iter().next(), Some(InboxEvent::Offer(_))));
    pc_armory.personal_answer("r1", true).unwrap();

    let share = PcRepo::with_settings(pc.clone(), PcSettings { port: 0, ..PcSettings::default() });
    assert!(share.set_sharing(true, false).unwrap().error.is_none());
    let offer = share.pair().unwrap();
    let live = offer.endpoints[0].clone();
    let port = share.listening().unwrap().port();

    // 1. Paired from a code whose first address is gone: the next one is dialled, and remembered.
    let old_home = dead_endpoint();
    let qr = payload(&[old_home.clone(), live.clone()], &offer.cert_pin, &offer.code);
    let a = armory(&phone);
    a.pc_pair(&qr, "Pixel test").unwrap();
    assert_eq!(stored(&phone), (vec![old_home.clone(), live.clone()], Some(live.clone())));

    // 2. A fresh list asks /v1/hello: the PC's current addresses replace the stored ones (the gone one is dropped).
    assert!(a.catalog().unwrap().apps.iter().any(|e| e.app.id == "hi"));
    assert_eq!(stored(&phone), (vec![live.clone()], Some(live.clone())));

    // 3. The PC gains an address after pairing (here a name, as an overlay would add one): the phone learns it.
    share.stop();
    let share = PcRepo::with_settings(pc.clone(), PcSettings { port, advertise: vec!["localhost".into()], ..PcSettings::default() });
    assert!(share.start_if_enabled().error.is_none());
    let overlay = format!("https://localhost:{port}");
    assert!(a.catalog().unwrap().apps.iter().any(|e| e.app.id == "hi"));
    assert_eq!(stored(&phone).0, vec![overlay.clone(), live.clone()]);

    // 4. The phone is away: the address that worked before is gone. The new one answers, and is dialled first from now on.
    let away = dead_endpoint();
    set_endpoints(&phone, &[away.clone(), overlay.clone()]);
    let mut v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(phone.os_json()).unwrap()).unwrap();
    v["armory"]["pcSources"][0]["lastOk"] = serde_json::json!(away);
    std::fs::write(phone.os_json(), v.to_string()).unwrap();
    let listed = a.catalog().unwrap();
    assert!(listed.apps.iter().any(|e| e.app.id == "hi"), "{:?}", listed.source_errors);
    assert_eq!(stored(&phone).1.as_deref(), Some(overlay.as_str()));
    share.stop();
}
