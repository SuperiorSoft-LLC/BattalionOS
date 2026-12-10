// SPDX-License-Identifier: MPL-2.0
//! PCREPO-4: the "Your PC" source against a mock PC on 127.0.0.1 (port 0, TLS with a fresh self-signed certificate). Pair from
//! the QR text -> list (only entries signed by the pinned PC key) -> install and update through the usual checks; a wrong pin,
//! a tampered package, an offline PC and a revoked device each fail plainly.

use battalion_host::armory::{Armory, ArmoryError, DefaultFetcher, Settings, UpdateOptions, PAIR_CODE_EXPIRED, PAIR_UNREACHABLE, PAIR_WRONG_PC};
use battalion_host::state::Current;
use battalion_host::supervisor::{platform_key, Settings as SupSettings};
use battalion_host::Paths;
use ed25519_dalek::SigningKey;
use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::sync::Arc;

mod common;
#[path = "support/pc_mock.rs"]
mod pc_mock;
use pc_mock::{pub_b64, publish, MockPc};

const CODE: &str = "ABCD-EFGH-JKMN-PQRS";

struct World {
    /// The scratch folder, removed when the world is dropped.
    _dir: common::TestDir,
    paths: Paths,
    repo: PathBuf,
    pc_key: SigningKey,
}

impl World {
    fn new(name: &str) -> World {
        let root = common::TestDir::new(&format!("bos-pcsource-{name}"));
        let paths = Paths::new(root.join("phone"));
        paths.ensure().unwrap();
        let repo = root.join("pc-my-apps");
        std::fs::create_dir_all(&repo).unwrap();
        World { _dir: root, paths, repo, pc_key: SigningKey::from_bytes(&[42; 32]) }
    }

    fn armory(&self) -> Armory {
        let sup = common::sup(self.paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() });
        let st = Settings { http_timeout_ms: 5000, ..Settings::default() };
        Armory::with_parts(self.paths.clone(), sup, "1.0.0", st, Arc::new(DefaultFetcher { timeout_ms: 5000, allow_loopback_http: false }))
    }

    fn pc(&self) -> MockPc {
        MockPc::start("127.0.0.1:0", self.repo.clone(), "Office PC", &pub_b64(&self.pc_key), CODE)
    }

    fn zip(id: &str, version: &str) -> Vec<u8> {
        let manifest = serde_json::json!({"manifest":1,"id":id,"name":"Hello","version":version,"contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},"state":{"schema":1}});
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        w.start_file("app.json", o).unwrap();
        w.write_all(manifest.to_string().as_bytes()).unwrap();
        w.start_file("ui/index.html", o).unwrap();
        w.write_all(format!("<h1>hello {version}</h1>").as_bytes()).unwrap();
        w.finish().unwrap().into_inner()
    }

    fn publish(&self, id: &str, version: &str) {
        publish(&self.repo, id, "Hello", version, &platform_key(), &Self::zip(id, version), &self.pc_key, &self.pc_key);
    }

    fn version(&self, id: &str) -> Option<String> {
        Current::load(&self.paths.current_json(id).unwrap()).unwrap().map(|c| c.version)
    }
}

#[test]
fn pair_list_install_and_update_from_your_pc() {
    let w = World::new("flow");
    w.publish("hello", "1.0.0");
    let pc = w.pc();
    let a = w.armory();
    let src = a.pc_pair(&pc.payload(&[pc.endpoint()]), "Pixel test").unwrap();
    assert_eq!(src.name, "Office PC");
    // the secret is not in os.json
    let os = std::fs::read_to_string(w.paths.os_json()).unwrap();
    let secret = pc.state.lock().unwrap().devices.get(&src.id).cloned().unwrap();
    assert!(os.contains("pcSources") && !os.contains(&secret), "{os}");

    let l = a.catalog().unwrap();
    let e = l.apps.iter().find(|e| e.app.id == "hello").expect("listed");
    assert_eq!(e.source, format!("pc:{}", src.id));
    assert!(e.app.channels["stable"].starts_with(&format!("pc://{}/v1/", src.id)));
    assert!(l.pc[0].status.online && !l.pc[0].stale);
    a.install("hello", "stable").unwrap();
    assert_eq!(w.version("hello").as_deref(), Some("1.0.0"));

    // autoUpdate is off by default: nothing updates by itself
    w.publish("hello", "1.1.0");
    assert!(a.pc_auto_updates().is_empty());
    assert!(a.check_update("hello", None).unwrap().newer);
    std::fs::write(w.paths.os_json(), {
        let mut v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(w.paths.os_json()).unwrap()).unwrap();
        v["pcRepo"] = serde_json::json!({"autoUpdate": true});
        v.to_string()
    })
    .unwrap();
    assert_eq!(a.pc_auto_updates(), vec!["hello".to_string()]);
    a.update("hello", &UpdateOptions::default()).unwrap();
    assert_eq!(w.version("hello").as_deref(), Some("1.1.0"));

    // unpair: the source and secret go, the app stays
    a.pc_unpair(&src.id).unwrap();
    assert!(a.pc_sources().is_empty());
    assert_eq!(w.version("hello").as_deref(), Some("1.1.0"));
}

#[test]
fn a_wrong_certificate_pin_is_refused_before_anything_is_sent() {
    let w = World::new("pin");
    let pc = w.pc();
    let wrong = pc.payload(&[pc.endpoint()]).replace(&pc.cert_pin, &"ab".repeat(32));
    let err = w.armory().pc_pair(&wrong, "Pixel").unwrap_err();
    assert!(matches!(err, ArmoryError::PcSource(ref m) if m == PAIR_WRONG_PC), "{err}");
    assert_eq!(pc.requests.load(std::sync::atomic::Ordering::SeqCst), 0, "a request reached the server");
    assert!(pc.state.lock().unwrap().code.is_some(), "the code was not spent");
    assert!(w.armory().pc_sources().is_empty());
}

#[test]
fn a_used_pair_code_is_refused() {
    let w = World::new("code");
    let pc = w.pc();
    let text = pc.payload(&[pc.endpoint()]);
    w.armory().pc_pair(&text, "Pixel").unwrap();
    let err = w.armory().pc_pair(&text, "Pixel").unwrap_err();
    // PCREPO-8: one plain sentence (was "refused the pairing ... works once").
    assert!(matches!(err, ArmoryError::PcSource(ref m) if m == PAIR_CODE_EXPIRED), "{err}");
}

#[test]
fn an_unreachable_pc_says_how_to_reach_it() {
    let w = World::new("unreachable");
    let pc = w.pc();
    let dead = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_ep = format!("https://{}", dead.local_addr().unwrap());
    drop(dead);
    let err = w.armory().pc_pair(&pc.payload(&[dead_ep]), "Pixel").unwrap_err();
    assert!(matches!(err, ArmoryError::PcSource(ref m) if m == PAIR_UNREACHABLE), "{err}");
    assert!(pc.state.lock().unwrap().code.is_some(), "the code was not spent");
}

#[test]
fn a_short_payload_pairs_and_pins_the_key_from_hello() {
    let w = World::new("short");
    w.publish("hello", "1.0.0");
    let pc = w.pc();
    let text = pc.short_payload(&[pc.addr.to_string()]);
    assert!(text.len() <= 150 && !text.contains("pub=") && !text.contains("name="), "{text}");
    let a = w.armory();
    let src = a.pc_pair(&text, "Pixel").unwrap();
    assert_eq!((src.name.as_str(), src.key.as_str()), ("Office PC", pub_b64(&w.pc_key).as_str()));
    assert_eq!(a.catalog().unwrap().apps.iter().filter(|e| e.app.id == "hello").count(), 1);
    // A short payload over the wrong certificate is refused before anything is sent.
    let other = w.pc();
    // The other PC's address and code, with this PC's pin: the other PC's certificate does not match.
    let err = a.pc_pair(&other.short_payload(&[other.addr.to_string()]).replace(&other_pin(&other), &other_pin(&pc)), "Pixel").unwrap_err();
    assert!(matches!(err, ArmoryError::PcSource(ref m) if m == PAIR_WRONG_PC), "{err}");
    assert_eq!(other.requests.load(std::sync::atomic::Ordering::SeqCst), 0, "a request reached the other PC");
}

/// The `c=` of a mock's short payload.
fn other_pin(pc: &MockPc) -> String {
    pc.short_payload(&[]).split("&c=").nth(1).unwrap().split('&').next().unwrap().to_string()
}

#[test]
fn an_entry_signed_by_another_key_is_hidden() {
    let w = World::new("foreign");
    let other = SigningKey::from_bytes(&[5; 32]);
    publish(&w.repo, "stranger", "Stranger", "1.0.0", &platform_key(), &World::zip("stranger", "1.0.0"), &other, &other);
    w.publish("hello", "1.0.0");
    let pc = w.pc();
    let a = w.armory();
    a.pc_pair(&pc.payload(&[pc.endpoint()]), "Pixel").unwrap();
    let l = a.catalog().unwrap();
    let ids: Vec<&str> = l.apps.iter().map(|e| e.app.id.as_str()).collect();
    assert_eq!(ids, vec!["hello"]);
    assert!(l.rejected.iter().any(|(id, why)| id == "stranger" && why.contains("not signed by Office PC")), "{:?}", l.rejected);
}

#[test]
fn a_tampered_package_is_refused() {
    let w = World::new("tamper");
    w.publish("hello", "1.0.0");
    let pkg = w.repo.join("apps/hello").join(format!("hello-1.0.0-{}.bosapp", platform_key()));
    let mut b = std::fs::read(&pkg).unwrap();
    let n = b.len() / 2;
    b[n] ^= 0xff;
    std::fs::write(&pkg, &b).unwrap();
    let pc = w.pc();
    let a = w.armory();
    a.pc_pair(&pc.payload(&[pc.endpoint()]), "Pixel").unwrap();
    let err = a.install("hello", "stable").unwrap_err();
    assert!(matches!(err, ArmoryError::ShaMismatch | ArmoryError::BadSignature(_)), "got {err:?}");
    assert!(w.version("hello").is_none());
}

#[test]
fn a_package_signed_by_another_key_is_refused_even_when_the_catalog_names_the_pc_key() {
    let w = World::new("foreign-sig");
    let other = SigningKey::from_bytes(&[5; 32]);
    publish(&w.repo, "hello", "Hello", "1.0.0", &platform_key(), &World::zip("hello", "1.0.0"), &other, &w.pc_key);
    let pc = w.pc();
    let a = w.armory();
    a.pc_pair(&pc.payload(&[pc.endpoint()]), "Pixel").unwrap();
    let err = a.install("hello", "stable").unwrap_err();
    assert!(matches!(err, ArmoryError::BadSignature(_)), "got {err:?}");
}

#[test]
fn an_offline_pc_shows_the_last_list_and_installed_apps_stay() {
    let w = World::new("offline");
    w.publish("hello", "1.0.0");
    w.publish("other", "1.0.0");
    let pc = w.pc();
    let a = w.armory();
    a.pc_pair(&pc.payload(&[pc.endpoint()]), "Pixel").unwrap();
    a.catalog().unwrap();
    a.install("hello", "stable").unwrap();
    pc.stop();
    drop(pc);
    std::thread::sleep(std::time::Duration::from_millis(100));
    let l = a.catalog().unwrap();
    assert_eq!(l.apps.len(), 2, "the last list is shown");
    assert!(l.pc[0].stale && !l.pc[0].status.online);
    assert!(l.pc[0].status.error.as_deref().unwrap().contains("Your PC (Office PC) is offline"), "{:?}", l.pc);
    assert!(l.pc[0].status.last_seen_ms.is_some());
    // an install that has not downloaded fails cleanly
    let err = a.install("other", "stable").unwrap_err().to_string();
    assert!(err.contains("is offline"), "{err}");
    assert!(w.version("other").is_none());
    assert_eq!(w.version("hello").as_deref(), Some("1.0.0"));
}

#[test]
fn a_revoked_phone_gets_a_clear_error_and_no_list() {
    let w = World::new("revoked");
    w.publish("hello", "1.0.0");
    let pc = w.pc();
    let a = w.armory();
    a.pc_pair(&pc.payload(&[pc.endpoint()]), "Pixel").unwrap();
    assert_eq!(a.catalog().unwrap().apps.len(), 1);
    pc.revoke_all();
    let l = a.catalog().unwrap();
    assert!(l.apps.is_empty(), "a revoked phone lists nothing");
    assert!(l.source_errors.iter().any(|(_, why)| why.contains("no longer paired with Office PC")), "{:?}", l.source_errors);
    assert!(l.pc[0].status.unpaired);
}

#[test]
fn the_next_endpoint_is_tried_when_the_first_does_not_answer() {
    let w = World::new("fallback");
    w.publish("hello", "1.0.0");
    let pc = w.pc();
    // a closed port first (nothing listens there), then the real one
    let dead = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_ep = format!("https://{}", dead.local_addr().unwrap());
    drop(dead);
    let a = w.armory();
    a.pc_pair(&pc.payload(&[dead_ep, pc.endpoint()]), "Pixel").unwrap();
    assert_eq!(a.catalog().unwrap().apps.len(), 1);
}

#[test]
fn a_large_package_downloads_whole_over_the_pinned_tls() {
    let w = World::new("large");
    // ~1.5 MB that does not compress (stored), so the download spans many TLS records and read buffers.
    let manifest = serde_json::json!({"manifest":1,"id":"big","name":"Big","version":"1.0.0","contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},"state":{"schema":1}});
    let mut zw = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    zw.start_file("app.json", o).unwrap();
    zw.write_all(manifest.to_string().as_bytes()).unwrap();
    zw.start_file("ui/index.html", o).unwrap();
    zw.write_all(b"<h1>big</h1>").unwrap();
    zw.start_file("ui/blob.bin", o).unwrap();
    let mut x: u64 = 0x9e3779b97f4a7c15;
    let blob: Vec<u8> = (0..1_500_000).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect();
    zw.write_all(&blob).unwrap();
    let zip = zw.finish().unwrap().into_inner();
    publish(&w.repo, "big", "Big", "1.0.0", &platform_key(), &zip, &w.pc_key, &w.pc_key);
    let pc = w.pc();
    let a = w.armory();
    a.pc_pair(&pc.payload(&[pc.endpoint()]), "Pixel").unwrap();
    a.install("big", "stable").unwrap();
    assert_eq!(w.version("big").as_deref(), Some("1.0.0"));
}

// ---- COLL-SYNC-12 (QA FAIL-2): an app the phone installed from a folder, offered by a paired PC -------------------------------

/// The phone's state folder of installed app `id` (where its data lives); a marker file there proves an update kept the data.
fn data_marker(w: &World, id: &str) -> PathBuf {
    w.paths.data_dir(id).unwrap().join("kept.txt")
}

#[test]
fn coll_sync_12_a_folder_installed_app_updates_in_place_from_the_pc_that_offers_it() {
    let w = World::new("folder-upd");
    // The phone has hello 1.0.0 from a package file (channel "local"), signed by the PC's key (a build handed over by the PC).
    let dist = w._dir.join("handed").join("out");
    std::fs::create_dir_all(&dist).unwrap();
    let zip = World::zip("hello", "1.0.0");
    let pkg = dist.join(format!("hello-1.0.0-{}.bosapp", platform_key()));
    std::fs::write(&pkg, &zip).unwrap();
    std::fs::write(dist.join(format!("hello-1.0.0-{}.bosapp.minisig", platform_key())), pc_mock::sign(&w.pc_key, &zip)).unwrap();
    std::fs::write(dist.join("public.key"), format!("untrusted comment: pc\n{}\n", pub_b64(&w.pc_key))).unwrap();
    let a = w.armory();
    a.install_from_path(&pkg, &battalion_host::armory::FolderOptions { allow_unsigned: true, replace_catalog: true }).unwrap();
    assert_eq!(a.installed().unwrap()[0].channel.as_deref(), Some("local"));
    let marker = data_marker(&w, "hello");
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    std::fs::write(&marker, "mine").unwrap();
    // The paired PC offers 1.1.0 of it (stable).
    w.publish("hello", "1.1.0");
    let pc = w.pc();
    a.pc_pair(&pc.payload(&[pc.endpoint()]), "Pixel").unwrap();
    let l = a.catalog().unwrap();
    assert!(l.apps.iter().any(|e| e.app.id == "hello" && e.source.starts_with("pc:")), "listed from the PC: {:?}", l.rejected);
    // The person taps Update: it updates in place (QA: "app battalion-calendar has no channel local").
    a.update("hello", &UpdateOptions::default()).unwrap();
    assert_eq!(w.version("hello").as_deref(), Some("1.1.0"));
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "mine", "the app's data is kept");
    // From then on it follows the PC's channel (a later PC version is a plain update).
    assert_eq!(a.installed().unwrap()[0].channel.as_deref(), Some("stable"));
    assert!(a.local_install("hello").is_none(), "no longer marked Local");
    // Nothing updates a folder install by itself: the automatic check still leaves it alone until the person updates.
}

#[test]
fn coll_sync_12_a_pc_that_answers_lists_its_app_before_a_stale_pc_that_lists_the_same_id() {
    let w = World::new("two-pcs");
    // An older PC paired first (another key), listing hello; it then goes offline: the phone keeps its last list.
    let old_repo = w._dir.join("old-pc-my-apps");
    std::fs::create_dir_all(&old_repo).unwrap();
    let old_key = SigningKey::from_bytes(&[7; 32]);
    publish(&old_repo, "hello", "Hello", "1.0.0", &platform_key(), &World::zip("hello", "1.0.0"), &old_key, &old_key);
    let old = MockPc::start("127.0.0.1:0", old_repo, "Test PC", &pub_b64(&old_key), CODE);
    let a = w.armory();
    let first = a.pc_pair(&old.payload(&[old.endpoint()]), "Pixel").unwrap();
    // Each mock names its first phone `dev1`; a real PC's ids differ, so this one is renamed (os.json, secret, the mock).
    let os = std::fs::read_to_string(w.paths.os_json()).unwrap().replace(&format!("\"{}\"", first.id), "\"oldpc\"");
    std::fs::write(w.paths.os_json(), os).unwrap();
    let keys = w.paths.root().join("keys").join("pc-sources");
    std::fs::rename(keys.join(format!("{}.secret", first.id)), keys.join("oldpc.secret")).unwrap();
    {
        let mut st = old.state.lock().unwrap();
        let secret = st.devices.remove(&first.id).unwrap();
        st.devices.insert("oldpc".into(), secret);
    }
    let old_src = a.pc_sources().into_iter().find(|s| s.id == "oldpc").expect("renamed");
    assert!(a.catalog().unwrap().apps.iter().any(|e| e.source == "pc:oldpc"), "the old PC listed hello");
    old.stop();
    drop(old);
    std::thread::sleep(std::time::Duration::from_millis(100));
    // The PC the person uses now publishes hello too.
    w.publish("hello", "1.1.0");
    let pc = w.pc();
    let src = a.pc_pair(&pc.payload(&[pc.endpoint()]), "Pixel").unwrap();
    assert_ne!(old_src.id, src.id);
    let l = a.catalog().unwrap();
    let e = l.apps.iter().find(|e| e.app.id == "hello").expect("listed");
    assert_eq!(e.source, format!("pc:{}", src.id), "the PC that answered lists it, not the stale one");
    assert!(l.others.iter().any(|o| o.app.id == "hello" && o.source == format!("pc:{}", old_src.id)), "the stale PC's entry is kept as another source");
}

// ---- UPDATE-CHANNELS-2 (ticket 0a90a84e): update matrix cells (`scripts/update-matrix.*` runs every `matrix_` test). ----

/// A folder install shows "update available" when a source has a newer build under its pinned key (the badge the person taps;
/// the tap is COLL-SYNC-12's in-place update). Auto-update still leaves it alone.
#[test]
fn matrix_app_local_folder_install_shows_the_newer_build_a_source_offers() {
    let w = World::new("mx-folder");
    let dist = w._dir.join("handed").join("out");
    std::fs::create_dir_all(&dist).unwrap();
    let zip = World::zip("hello", "1.0.0");
    let pkg = dist.join(format!("hello-1.0.0-{}.bosapp", platform_key()));
    std::fs::write(&pkg, &zip).unwrap();
    std::fs::write(dist.join(format!("hello-1.0.0-{}.bosapp.minisig", platform_key())), pc_mock::sign(&w.pc_key, &zip)).unwrap();
    std::fs::write(dist.join("public.key"), format!("untrusted comment: pc\n{}\n", pub_b64(&w.pc_key))).unwrap();
    let a = w.armory();
    a.install_from_path(&pkg, &battalion_host::armory::FolderOptions { allow_unsigned: true, replace_catalog: true }).unwrap();
    assert_eq!(a.installed().unwrap()[0].available, None);
    w.publish("hello", "1.1.0");
    let pc = w.pc();
    a.pc_pair(&pc.payload(&[pc.endpoint()]), "Pixel").unwrap();
    let av = a.check_update("hello", None).unwrap();
    assert!(av.newer && av.available == "1.1.0", "the folder install is offered the source's build: {av:?}");
    let app = a.installed().unwrap().into_iter().find(|x| x.id == "hello").unwrap();
    assert_eq!(app.channel.as_deref(), Some("local"), "still a folder install until the person updates");
    assert_eq!(app.available.as_deref(), Some("1.1.0"), "the list shows the update badge");
    // pcRepo.autoUpdate on: a folder install is still never updated by itself.
    std::fs::write(w.paths.os_json(), {
        let mut v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(w.paths.os_json()).unwrap()).unwrap();
        v["pcRepo"] = serde_json::json!({"autoUpdate": true});
        v.to_string()
    })
    .unwrap();
    assert!(a.pc_auto_updates().is_empty(), "auto-update leaves a folder install alone");
}

/// The phone's `local` OS channel is offered while a PC is paired (the desktop's: while a local repo is added).
#[test]
fn matrix_phone_local_channel_is_offered_while_a_pc_is_paired() {
    let w = World::new("mx-phone-local");
    let a = w.armory();
    assert!(!a.os_channels().contains(&"local"));
    let pc = w.pc();
    let src = a.pc_pair(&pc.payload(&[pc.endpoint()]), "Pixel").unwrap();
    assert_eq!(a.os_channels(), ["stable", "prerelease", "nightly", "local"]);
    a.set_os_channel("local").unwrap();
    a.pc_unpair(&src.id).unwrap();
    a.os_channel_settle();
    assert_eq!(a.os_channel(), "stable", "the last PC gone: back to the channel before");
}
