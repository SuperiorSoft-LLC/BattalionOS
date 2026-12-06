// SPDX-License-Identifier: MPL-2.0
//! BOS-30: the OS updates itself. Feed newer / same / older, a bad signature is refused before any app stops, a missing feed
//! is an error the caller keeps quiet about, and the apps that ran are started again from the resume list.

use battalion_host::armory::osupdate::{OsFeed, OsUpdate};
use battalion_host::armory::{Armory, ArmoryError, Settings};
use battalion_host::state::{AppState, Current};
use battalion_host::supervisor::{platform_key, Settings as SupSettings};
use battalion_host::{store, Paths};
use blake2::{Blake2b512, Digest};
use ed25519_dalek::{Signer, SigningKey};
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod common;

const KEY_ID: [u8; 8] = [9, 8, 7, 6, 5, 4, 3, 2];

fn b64(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(data)
}
fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}
/// The pubkey as `tauri.conf.json` holds it: base64 of the `.pub` file.
fn pubkey(sk: &SigningKey) -> String {
    let mut b = b"Ed".to_vec();
    b.extend_from_slice(&KEY_ID);
    b.extend_from_slice(sk.verifying_key().as_bytes());
    b64(format!("untrusted comment: test\n{}\n", b64(&b)).as_bytes())
}
/// The signature as `latest.json` holds it: base64 of the `.sig` file.
fn sign(sk: &SigningKey, data: &[u8]) -> String {
    let hash = Blake2b512::digest(data);
    let sig = sk.sign(&hash).to_bytes();
    let mut bin = b"ED".to_vec();
    bin.extend_from_slice(&KEY_ID);
    bin.extend_from_slice(&sig);
    let trusted = "t";
    let mut g = sig.to_vec();
    g.extend_from_slice(trusted.as_bytes());
    let global = sk.sign(&g).to_bytes();
    b64(format!("untrusted comment: test\n{}\ntrusted comment: {trusted}\n{}\n", b64(&bin), b64(&global)).as_bytes())
}
fn file_url(p: &Path) -> String {
    let s = p.display().to_string().replace('\\', "/");
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

struct World {
    root: PathBuf,
    paths: Paths,
}
impl World {
    fn new(name: &str) -> World {
        let root = std::env::temp_dir().join(format!("bos-osupd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::new(root.join("home"));
        paths.ensure().unwrap();
        World { root, paths }
    }
    fn armory(&self) -> Armory {
        let sup = common::sup(self.paths.clone(), SupSettings { kill_wait_ms: 5_000, auto_restart: false, ..Default::default() });
        Armory::with_parts(self.paths.clone(), sup, "1.0.0", Settings::default(), Arc::new(battalion_host::armory::DefaultFetcher { timeout_ms: 5000, allow_loopback_http: false }))
    }
    /// Publish an installer signed by key `signer` (the OS pins key 7), a feed that names version `ver`.
    fn publish(&self, ver: &str, signer: u8, tamper: bool) -> OsFeed {
        let mut msi = format!("pretend installer {ver}").into_bytes();
        let sig = sign(&key(signer), &msi);
        if tamper {
            msi.push(b'!');
        }
        let msi_path = self.root.join("BattalionOS.msi");
        std::fs::write(&msi_path, &msi).unwrap();
        let latest = serde_json::json!({
            "version": ver, "notes": "n", "pub_date": "2026-11-24T00:00:00Z",
            "platforms": { "windows-x86_64": { "signature": sig, "url": file_url(&msi_path) } }
        });
        let feed = self.root.join("latest.json");
        std::fs::write(&feed, latest.to_string()).unwrap();
        OsFeed { url: file_url(&feed), pubkey: pubkey(&key(7)), platform: "windows-x86_64".into() }
    }
    /// A demo app, installed and running.
    fn running_app(&self, id: &str, sup: &battalion_host::Supervisor) {
        let vdir = self.paths.version_dir(id, "1.0.0").unwrap();
        common::lay_demo(&vdir);
        let manifest = serde_json::json!({
            "manifest": 1, "id": id, "name": id, "version": "1.0.0", "contract": { "min": 1, "max": 1 },
            "process": { platform_key(): { "library": common::LIB_IN_PACKAGE, "args": [], "readyTimeoutMs": 5000, "stopTimeoutMs": 3000 } }
        });
        std::fs::write(vdir.join("app.json"), manifest.to_string()).unwrap();
        let cur = Current { version: "1.0.0".into(), previous: None, state: AppState::Stopped, public_key: String::new() };
        store::write_json(&self.paths.current_json(id).unwrap(), &cur).unwrap();
        sup.start(id).unwrap();
    }
}

#[test]
fn a_newer_feed_is_offered_a_same_or_older_one_is_not() {
    let w = World::new("versions");
    let a = w.armory();
    let feed = w.publish("0.2.0", 7, false);
    let u = a.os_check(&feed, "0.1.0").unwrap().expect("newer is offered");
    assert_eq!(u.version, "0.2.0");
    assert_eq!(a.os_check(&feed, "0.2.0").unwrap(), None, "same");
    assert_eq!(a.os_check(&feed, "0.3.0").unwrap(), None, "older");
    assert_eq!(a.os_check(&feed, "0.1.9").unwrap().map(|u| u.version), Some("0.2.0".into()), "compared as numbers");
}

#[test]
fn a_rolled_back_version_is_not_offered_again_until_a_newer_one_appears() {
    use battalion_host::armory::osupdate::{os_skip_version, os_skipped_versions, OS_SKIP_KEEP};
    let w = World::new("skip");
    let a = w.armory();
    let feed = w.publish("0.2.0", 7, false);
    assert!(a.os_check(&feed, "0.1.0").unwrap().is_some());
    // BOS-P0-2: the helper rolled 0.2.0 back; the old version's next poll must not install it again.
    os_skip_version(&w.paths, "0.2.0").unwrap();
    assert_eq!(a.os_check(&feed, "0.1.0").unwrap(), None, "skipped");
    let feed = w.publish("0.2.1", 7, false);
    assert_eq!(a.os_check(&feed, "0.1.0").unwrap().map(|u| u.version), Some("0.2.1".into()), "a newer version is offered");
    // A "v" prefix is the same version, a repeat is kept once, and the list keeps only the newest entries.
    os_skip_version(&w.paths, "v0.2.0").unwrap();
    assert_eq!(os_skipped_versions(&w.paths), ["0.2.0"]);
    for i in 0..OS_SKIP_KEEP + 3 {
        os_skip_version(&w.paths, &format!("0.3.{i}")).unwrap();
    }
    let l = os_skipped_versions(&w.paths);
    assert_eq!(l.len(), OS_SKIP_KEEP);
    assert_eq!(l.last().map(String::as_str), Some(format!("0.3.{}", OS_SKIP_KEEP + 2).as_str()));
    // A torn file never stops a check.
    std::fs::write(w.paths.root().join("os-update-skip.json"), "{not json").unwrap();
    assert!(a.os_check(&feed, "0.1.0").unwrap().is_some());
}

#[test]
fn a_missing_feed_is_an_error_the_caller_keeps_quiet_about() {
    let w = World::new("missing");
    let a = w.armory();
    let feed = OsFeed { url: file_url(&w.root.join("nope.json")), pubkey: pubkey(&key(7)), platform: "windows-x86_64".into() };
    assert!(matches!(a.os_check(&feed, "0.1.0"), Err(ArmoryError::Fetch { .. })));
    std::fs::write(w.root.join("bad.json"), "<html>404</html>").unwrap();
    let feed = OsFeed { url: file_url(&w.root.join("bad.json")), ..feed };
    assert!(matches!(a.os_check(&feed, "0.1.0"), Err(ArmoryError::Feed(_))));
}

#[test]
fn a_good_signature_stages_the_installer_then_stops_the_apps_and_resume_starts_them_again() {
    let w = World::new("good");
    let a = w.armory();
    w.running_app("alpha", &a.supervisor());
    let feed = w.publish("0.2.0", 7, false);
    let upd = a.os_check(&feed, "0.1.0").unwrap().unwrap();
    let (msi, stopped) = a.os_prepare(&feed, &upd, &mut |_, _| {}).unwrap();
    assert!(msi.is_file());
    assert_eq!(stopped, vec!["alpha".to_string()]);
    assert!(a.supervisor().status("alpha").unwrap().pid.is_none(), "stopped");
    assert!(a.os_resume_pending());
    // The next start (the new OS, or the old one after a cancelled installer) starts them again, once.
    let a2 = w.armory();
    assert!(a2.os_resume_apps().is_empty());
    assert!(a2.supervisor().status("alpha").unwrap().pid.is_some(), "running again");
    assert!(!a2.os_resume_pending());
    assert!(a2.os_resume_apps().is_empty(), "the list is used once");
    a2.exit_os();
}

#[test]
fn a_bad_signature_is_refused_before_any_app_stops_and_leaves_no_file() {
    let w = World::new("bad");
    let a = w.armory();
    w.running_app("alpha", &a.supervisor());
    let pid = a.supervisor().status("alpha").unwrap().pid.unwrap();
    for (what, feed) in [("tampered installer", w.publish("0.2.0", 7, true)), ("wrong signer", w.publish("0.2.0", 8, false))] {
        let upd = a.os_check(&feed, "0.1.0").unwrap().unwrap();
        let e = a.os_prepare(&feed, &upd, &mut |_, _| {}).unwrap_err();
        assert!(matches!(e, ArmoryError::BadSignature(_)), "{what}: {e}");
        assert_eq!(a.supervisor().status("alpha").unwrap().pid, Some(pid), "{what}: the app was not touched");
        assert!(!a.os_resume_pending(), "{what}");
        assert_eq!(std::fs::read_dir(w.paths.staging()).map(|d| d.count()).unwrap_or(0), 0, "{what}: no installer left");
    }
    // A key that is not a key at all is refused the same way.
    let mut feed = w.publish("0.2.0", 7, false);
    feed.pubkey = "not a key".into();
    let upd: OsUpdate = a.os_check(&feed, "0.1.0").unwrap().unwrap();
    assert!(a.os_prepare(&feed, &upd, &mut |_, _| {}).is_err());
    assert_eq!(a.supervisor().status("alpha").unwrap().pid, Some(pid));
    a.exit_os();
}

/// BOS-UPDATE-1: the download reports the size it knows from the start, so the bar shows a percent (0.1.0 only ever sent 0, so
/// the bar had nothing to show until the very end).
#[test]
fn the_download_reports_its_total_so_the_bar_has_a_percent() {
    let w = World::new("total");
    let a = w.armory();
    let feed = w.publish("0.2.0", 7, false);
    let upd = a.os_check(&feed, "0.1.0").unwrap().unwrap();
    let size = std::fs::metadata(w.root.join("BattalionOS.msi")).unwrap().len();
    let mut seen = Vec::new();
    a.os_stage(&feed, &upd, &mut |got, total| seen.push((got, total))).unwrap();
    assert!(!seen.is_empty());
    assert!(seen.iter().all(|(_, t)| *t == size), "every report names the full size: {seen:?}");
    a.exit_os();
}

// ---- BOS-NIGHTLY-CHANNEL-1: the prerelease channel ----------------------------------------------------------------------

impl World {
    /// A signed `latest.json` for `ver` at `<root>/<name>`, its installer beside it.
    fn latest_at(&self, name: &str, ver: &str, signer: u8) -> PathBuf {
        let msi = format!("pretend installer {ver}").into_bytes();
        let msi_path = self.root.join(format!("{name}.msi"));
        std::fs::write(&msi_path, &msi).unwrap();
        let latest = serde_json::json!({ "version": ver, "notes": name,
            "platforms": { "windows-x86_64": { "signature": sign(&key(signer), &msi), "url": file_url(&msi_path) } } });
        let p = self.root.join(name);
        std::fs::write(&p, latest.to_string()).unwrap();
        p
    }
    /// A release list in the GitHub API shape: (tag, prerelease, draft, latest.json path or none).
    fn releases(&self, rels: &[(&str, bool, bool, Option<&Path>)]) -> String {
        let list: Vec<_> = rels
            .iter()
            .map(|(tag, pre, draft, l)| {
                let assets: Vec<_> = l.iter().map(|p| serde_json::json!({ "name": "latest.json", "browser_download_url": file_url(p) })).collect();
                serde_json::json!({ "tag_name": tag, "prerelease": pre, "draft": draft, "assets": assets })
            })
            .collect();
        let p = self.root.join("releases.json");
        std::fs::write(&p, serde_json::Value::Array(list).to_string()).unwrap();
        file_url(&p)
    }
}

#[test]
fn the_prerelease_channel_offers_the_newest_prerelease() {
    let w = World::new("pre-pick");
    let a = w.armory();
    let feed = w.publish("0.2.4", 7, false);
    let (p5, p6, d7) = (w.latest_at("p5.json", "0.2.5", 7), w.latest_at("p6.json", "0.2.6-10", 7), w.latest_at("d7.json", "0.2.7", 7));
    let list = w.releases(&[
        ("v0.2.5", true, false, Some(&p5)),
        ("v0.2.6-10", true, false, Some(&p6)),
        ("v0.2.7", true, true, Some(&d7)),               // a draft is never offered
        ("bos-android-v0.9.0", true, false, Some(&d7)), // not a desktop tag
        ("v0.2.9", true, false, None),                  // no latest.json
    ]);
    let u = a.os_check_prerelease(&feed, &list, "0.2.4").unwrap().expect("a pre-release is offered");
    assert_eq!(u.version, "0.2.6-10");
    // Stable on the same OS ignores the pre-releases.
    assert_eq!(a.os_check(&feed, "0.2.4").unwrap(), None, "stable offers only the stable feed");
    // A stable release that passed the pre-release wins.
    let feed = w.publish("0.2.7", 7, false);
    assert_eq!(a.os_check_prerelease(&feed, &list, "0.2.4").unwrap().unwrap().version, "0.2.7");
    // The release list cannot be read: the stable feed still answers.
    let gone = file_url(&w.root.join("no-list.json"));
    assert_eq!(a.os_check_prerelease(&feed, &gone, "0.2.4").unwrap().unwrap().version, "0.2.7");
    a.exit_os();
}

#[test]
fn a_prerelease_with_a_bad_signature_is_refused() {
    let w = World::new("pre-bad");
    let a = w.armory();
    w.running_app("alpha", &a.supervisor());
    let pid = a.supervisor().status("alpha").unwrap().pid.unwrap();
    let feed = w.publish("0.2.4", 7, false);
    let p = w.latest_at("p5.json", "0.2.5", 8); // signed by a key the OS does not pin
    let list = w.releases(&[("v0.2.5", true, false, Some(&p))]);
    let upd = a.os_check_prerelease(&feed, &list, "0.2.4").unwrap().unwrap();
    assert!(matches!(a.os_prepare(&feed, &upd, &mut |_, _| {}).unwrap_err(), ArmoryError::BadSignature(_)));
    assert_eq!(a.supervisor().status("alpha").unwrap().pid, Some(pid), "the app was not touched");
    assert!(!a.os_resume_pending());
    a.exit_os();
}

#[test]
fn the_os_channel_is_stable_by_default_and_kept() {
    let w = World::new("pre-chan");
    let a = w.armory();
    assert_eq!(a.os_channel(), "stable");
    a.set_os_channel("prerelease").unwrap();
    assert_eq!(w.armory().os_channel(), "prerelease", "kept across starts");
    assert!(matches!(a.set_os_channel("nightly-evil"), Err(ArmoryError::NoChannel { .. })));
    a.set_os_channel("stable").unwrap();
    assert_eq!(a.os_channel(), "stable");
    a.exit_os();
}

// ---- PQ-SIG-1: the OS feed's dual signature. Keys are throwaways made here (the Ed25519 test key 7, a random ML-DSA key). --

impl World {
    /// `latest.json` for `ver` with the OS key's PQ key introduced (`publicKeyPq`, signed by key 7) and, when `pq` is set,
    /// the installer's `sigAlg` + `signaturePq` too.
    fn publish_pq(&self, ver: &str, pq_key: &ml_dsa::SigningKey<ml_dsa::MlDsa65>, pq: bool, intro: bool) -> OsFeed {
        use battalion_app_api::catalog::{KeyIntro, PQ_ALG, PQ_CONTEXT, SIG_ALG_HYBRID};
        let feed = self.publish(ver, 7, false);
        let msi = std::fs::read(self.root.join("BattalionOS.msi")).unwrap();
        let mut latest: serde_json::Value = serde_json::from_slice(&std::fs::read(self.root.join("latest.json")).unwrap()).unwrap();
        if pq {
            let digest = Blake2b512::digest(&msi);
            let sig = pq_key.expanded_key().sign_deterministic(&digest, PQ_CONTEXT).unwrap().encode();
            latest["platforms"]["windows-x86_64"]["sigAlg"] = SIG_ALG_HYBRID.into();
            latest["platforms"]["windows-x86_64"]["signaturePq"] = b64(sig.as_slice()).into();
        }
        if intro {
            // The record names the OS key by its base64 line and carries a minisign signature (text) by that key.
            let pk_pub = String::from_utf8(base64::Engine::decode(&base64::engine::general_purpose::STANDARD, pubkey(&key(7))).unwrap()).unwrap();
            let line = pk_pub.lines().nth(1).unwrap().to_string();
            let pq_pub = b64(pq_key.expanded_key().verifying_key().encode().as_slice());
            let msg = KeyIntro::message(PQ_ALG, &pq_pub, 1, &line);
            let sig_text = String::from_utf8(base64::Engine::decode(&base64::engine::general_purpose::STANDARD, sign(&key(7), &msg)).unwrap()).unwrap();
            latest["publicKeyPq"] = serde_json::to_value(KeyIntro { alg: PQ_ALG.into(), key: pq_pub, version: 1, signature: sig_text }).unwrap();
        }
        std::fs::write(self.root.join("latest.json"), latest.to_string()).unwrap();
        feed
    }
}

#[test]
fn an_os_update_signed_with_both_keys_pins_the_pq_key_and_a_later_ed25519_only_update_is_refused() {
    use battalion_host::armory::sig::pq_pin;
    let w = World::new("pq");
    let a = w.armory();
    let mut seed = [0u8; 32];
    getrandom::getrandom(&mut seed).unwrap();
    let pq = ml_dsa::SigningKey::<ml_dsa::MlDsa65>::from_seed(&seed.into());
    let os_key = String::from_utf8(base64::Engine::decode(&base64::engine::general_purpose::STANDARD, pubkey(&key(7))).unwrap()).unwrap();

    // Today's feed (Ed25519 only) still installs, and pins nothing.
    let feed = w.publish("0.2.0", 7, false);
    let upd = a.os_check(&feed, "0.1.0").unwrap().unwrap();
    a.os_stage(&feed, &upd, &mut |_, _| {}).unwrap();
    assert_eq!(pq_pin(&w.paths, &os_key).unwrap(), None);

    // Both signatures and the record: staged, and the OS key's PQ key is pinned.
    let feed = w.publish_pq("0.3.0", &pq, true, true);
    let upd = a.os_check(&feed, "0.1.0").unwrap().unwrap();
    assert!(upd.intro.is_some() && upd.signature_pq.is_some());
    a.os_stage(&feed, &upd, &mut |_, _| {}).unwrap();
    assert!(pq_pin(&w.paths, &os_key).unwrap().is_some(), "pinned");

    // From now on an update without the PQ signature (record or not) is refused before anything is stopped.
    for (ver, intro) in [("0.4.0", false), ("0.4.1", true)] {
        let feed = w.publish_pq(ver, &pq, false, intro);
        let upd = a.os_check(&feed, "0.1.0").unwrap().unwrap();
        match a.os_stage(&feed, &upd, &mut |_, _| {}) {
            Err(ArmoryError::BadSignature(m)) => assert!(m.contains("downgrade refused"), "{m}"),
            other => panic!("{ver}: expected a downgrade refusal, got {other:?}"),
        }
    }
    // A PQ signature by another ML-DSA key fails too; the pinned one still passes.
    getrandom::getrandom(&mut seed).unwrap();
    let stranger = ml_dsa::SigningKey::<ml_dsa::MlDsa65>::from_seed(&seed.into());
    let feed = w.publish_pq("0.5.0", &stranger, true, false);
    let upd = a.os_check(&feed, "0.1.0").unwrap().unwrap();
    assert!(a.os_stage(&feed, &upd, &mut |_, _| {}).is_err());
    let feed = w.publish_pq("0.5.1", &pq, true, false);
    let upd = a.os_check(&feed, "0.1.0").unwrap().unwrap();
    a.os_stage(&feed, &upd, &mut |_, _| {}).unwrap();
    a.exit_os();
    let _ = std::fs::remove_dir_all(&w.root);
}
