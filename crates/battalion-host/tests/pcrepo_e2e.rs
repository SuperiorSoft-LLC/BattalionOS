// SPDX-License-Identifier: MPL-2.0
//! PCREPO-7: the PC half and the phone half together, with no mock. The PC approves a personal app (page-only, with a
//! multi-MB file that does not compress), which lands in its "My apps"; the REAL share server (`armory::pcrepo`, loopback,
//! port 0) serves it; the phone's "Your PC" source pairs from the QR text, lists, installs and updates over the pinned TLS;
//! a revoke on the PC shows on the phone as "no longer paired". Temp homes only.

use battalion_host::armory::personal::InboxEvent;
use battalion_host::armory::pcrepo::{PcRepo, Settings as PcSettings};
use battalion_host::armory::{Armory, DefaultFetcher, Settings, UpdateOptions, DEFAULT_REPO};
use battalion_host::state::Current;
use battalion_host::supervisor::Settings as SupSettings;
use battalion_host::Paths;
use std::path::PathBuf;
use std::sync::Arc;

mod common;

const BLOB_BYTES: usize = 3 << 20;

struct Side {
    paths: Paths,
}

impl Side {
    fn new(root: &std::path::Path, name: &str) -> Side {
        let paths = Paths::new(root.join(name));
        paths.ensure().unwrap();
        Side { paths }
    }
    fn armory(&self) -> Armory {
        let sup = common::sup(self.paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() });
        let st = Settings { http_timeout_ms: 10_000, ..Settings::default() };
        Armory::with_parts(self.paths.clone(), sup, "1.0.0", st, Arc::new(DefaultFetcher { timeout_ms: 10_000, allow_loopback_http: false }))
    }
    fn version(&self, id: &str) -> Option<String> {
        Current::load(&self.paths.current_json(id).unwrap()).unwrap().map(|c| c.version)
    }
}

/// A built page app with a file of `BLOB_BYTES` noise (stored as is in the package: it does not compress).
fn page_app(root: &std::path::Path, version: &str) -> PathBuf {
    let dir = root.join("agent-work").join(format!("big-{version}"));
    std::fs::create_dir_all(dir.join("ui")).unwrap();
    std::fs::write(dir.join("ui/index.html"), format!("<h1>big {version}</h1>")).unwrap();
    let mut x: u64 = 0x9e3779b97f4a7c15 ^ version.len() as u64;
    let blob: Vec<u8> = (0..BLOB_BYTES).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect();
    std::fs::write(dir.join("ui/blob.bin"), blob).unwrap();
    let m = serde_json::json!({"manifest":1,"id":"big","name":"Big","version":version,"contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},"state":{"schema":1}});
    std::fs::write(dir.join("app.json"), m.to_string()).unwrap();
    dir
}

fn approve(pc: &Side, a: &Armory, rid: &str, folder: &std::path::Path) {
    let inbox = battalion_host::armory::personal::inbox_dir(&pc.paths);
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join(format!("{rid}.json")), serde_json::json!({"schema":1,"op":"personal","folder":folder.display().to_string(),"agent":"test agent"}).to_string()).unwrap();
    assert!(matches!(a.process_inbox().into_iter().next(), Some(InboxEvent::Offer(_))));
    assert_eq!(a.personal_answer(rid, true).unwrap().state, "approved");
}

#[test]
fn a_multi_mb_personal_app_goes_from_the_pc_to_the_phone_over_the_real_server() {
    let root = std::env::temp_dir().join(format!("bos-pcrepo-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (pc, phone) = (Side::new(&root, "pc"), Side::new(&root, "phone"));
    let pc_armory = pc.armory();
    approve(&pc, &pc_armory, "r1", &page_app(&root, "1.0.0"));

    // A page-only personal app is listed for every default platform, so a phone (android-aarch64) can take it.
    let repo = pc_armory.local_repos().into_iter().find(|r| r.name == DEFAULT_REPO).unwrap();
    let feed: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(repo.dir.join("apps/big/stable.json")).unwrap()).unwrap();
    for p in ["windows-x86_64", "android-aarch64"] {
        assert!(feed["platforms"][p]["url"].is_string(), "{p} missing in {feed}");
    }
    let size = feed["platforms"]["android-aarch64"]["size"].as_u64().unwrap();
    assert!(size > BLOB_BYTES as u64, "the package must span many TLS records: {size}");

    let share = PcRepo::with_settings(pc.paths.clone(), PcSettings { port: 0, ..PcSettings::default() });
    let st = share.set_sharing(true, false).unwrap();
    assert!(st.error.is_none() && st.listening.as_deref().is_some_and(|a| a.starts_with("127.0.0.1:")), "{st:?}");
    let offer = share.pair().unwrap();

    // PCREPO-8: the QR is the short form; the old long form of the same offer is printed for comparison.
    let enc = |t: &str| t.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>();
    let long = format!("battalion://pair?v=1&name={}{}&cert={}&pub={}&code={}", enc(&offer.name), offer.endpoints.iter().map(|e| format!("&ep={}", enc(e))).collect::<String>(), offer.cert_pin, enc(&offer.publisher_key), offer.code);
    eprintln!("pair payload: long v1 {} chars, short v2 {} chars: {}", long.len(), offer.payload.len(), offer.payload);
    assert!(offer.payload.len() <= 150 && offer.payload.starts_with("battalion://pair?v=2&"), "{}", offer.payload);
    assert!(!offer.payload.contains(&offer.publisher_key) && !offer.payload.contains("name="), "{}", offer.payload);

    let a = phone.armory();
    // A short payload whose pin is not this PC's certificate: refused, the code not spent, nothing paired.
    let c = offer.payload.split("&c=").nth(1).unwrap().split('&').next().unwrap();
    let err = a.pc_pair(&offer.payload.replace(c, &"A".repeat(43)), "Pixel test").unwrap_err().to_string();
    assert!(err.contains(battalion_host::armory::PAIR_WRONG_PC), "{err}");
    assert!(share.devices().is_empty() && a.pc_sources().is_empty());
    let src = a.pc_pair(&offer.payload, "Pixel test").unwrap();
    assert_eq!(share.devices().len(), 1);
    // The publisher key and the name came from /v1/hello over the pinned TLS.
    assert_eq!((src.key.as_str(), src.name.as_str()), (offer.publisher_key.as_str(), offer.name.as_str()));
    let listed = a.catalog().unwrap();
    let e = listed.apps.iter().find(|e| e.app.id == "big").expect("listed from the PC");
    assert_eq!(e.source, format!("pc:{}", src.id));
    a.install("big", "stable").unwrap();
    assert_eq!(phone.version("big").as_deref(), Some("1.0.0"));

    // An update made on the PC reaches the phone (asked, autoUpdate is off).
    approve(&pc, &pc_armory, "r2", &page_app(&root, "1.1.0"));
    assert!(a.check_update("big", None).unwrap().newer);
    a.update("big", &UpdateOptions::default()).unwrap();
    assert_eq!(phone.version("big").as_deref(), Some("1.1.0"));

    // Revoked on the PC: the phone says it is no longer paired, and keeps the app.
    assert!(share.revoke(&src.id).unwrap());
    let _ = a.check_update("big", None);
    let after = a.catalog().unwrap();
    let pcs = after.pc.iter().find(|p| p.id == src.id).expect("the PC is still listed");
    assert!(pcs.status.unpaired, "{:?}", pcs.status);
    assert!(pcs.status.error.as_deref().unwrap_or("").contains("no longer paired"), "{:?}", pcs.status);
    assert_eq!(phone.version("big").as_deref(), Some("1.1.0"));
    share.stop();
    let _ = std::fs::remove_dir_all(&root);
}
