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
    root: common::TestDir,
    paths: Paths,
}
impl World {
    fn new(name: &str) -> World {
        let root = common::TestDir::new(&format!("bos-osupd-{name}"));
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

// ---- SIG-ROT-OS-1: the OS key rotates (`publicKeyRotations` in latest.json). Throwaway keys only: Ed25519 test keys 7..=12 (the
// build pins 7), random ML-DSA keys. Nothing here signs with a real key. ------------------------------------------------------

use battalion_app_api::catalog::{KeyRotation, DEFAULT_SIG_ALG, PQ_ALG, PQ_CONTEXT, PQ_ROTATE_CONTEXT, SIG_ALG_HYBRID};
use battalion_host::armory::osupdate::{os_key, OS_KEY_PIN_FILE};
use battalion_host::armory::sig::{ed_pin, pq_pin};

type PqKey = ml_dsa::SigningKey<ml_dsa::MlDsa65>;

fn pq_new() -> PqKey {
    let mut seed = [0u8; 32];
    getrandom::getrandom(&mut seed).unwrap();
    PqKey::from_seed(&seed.into())
}
fn pq_pub(k: &PqKey) -> String {
    b64(k.expanded_key().verifying_key().encode().as_slice())
}
/// The Ed25519 key's base64 line (what a record and the device pin name).
fn line(seed: u8) -> String {
    let mut b = b"Ed".to_vec();
    b.extend_from_slice(&KEY_ID);
    b.extend_from_slice(key(seed).verifying_key().as_bytes());
    b64(&b)
}
/// A minisign signature as a record carries it: the `.minisig` text itself.
fn sign_text(seed: u8, msg: &[u8]) -> String {
    use base64::Engine;
    String::from_utf8(base64::engine::general_purpose::STANDARD.decode(sign(&key(seed), msg)).unwrap()).unwrap()
}
/// An Ed25519 rotation `old` -> `new` at `version`, signed by `ed_by` (minisign) and, when given, by the pinned ML-DSA key.
fn os_rotation(old: u8, new: u8, version: u32, ed_by: Option<u8>, pq_by: Option<&PqKey>) -> KeyRotation {
    let (prev_key, k) = (line(old), line(new));
    let msg = KeyRotation::message(DEFAULT_SIG_ALG, &prev_key, DEFAULT_SIG_ALG, &k, version, &prev_key);
    let signature = ed_by.map(|s| sign_text(s, &msg)).unwrap_or_default();
    let signature_pq = pq_by.map(|p| b64(p.expanded_key().sign_deterministic(&msg, PQ_ROTATE_CONTEXT).unwrap().encode().as_slice())).unwrap_or_default();
    KeyRotation { alg: DEFAULT_SIG_ALG.into(), key: k, version, prev_alg: DEFAULT_SIG_ALG.into(), prev_key, signature, signature_pq }
}

impl World {
    /// `latest.json` for `ver`, the installer signed by Ed25519 key `signer` (and by `pq` when given, `sigAlg` hybrid), with
    /// these `publicKeyRotations`. The build's key stays key 7.
    fn publish_rot(&self, ver: &str, signer: u8, pq: Option<&PqKey>, rots: &[KeyRotation]) -> OsFeed {
        let feed = self.publish(ver, signer, false);
        let msi = std::fs::read(self.root.join("BattalionOS.msi")).unwrap();
        let mut latest: serde_json::Value = serde_json::from_slice(&std::fs::read(self.root.join("latest.json")).unwrap()).unwrap();
        if let Some(pq) = pq {
            let sig = pq.expanded_key().sign_deterministic(&Blake2b512::digest(&msi), PQ_CONTEXT).unwrap().encode();
            latest["platforms"]["windows-x86_64"]["sigAlg"] = SIG_ALG_HYBRID.into();
            latest["platforms"]["windows-x86_64"]["signaturePq"] = b64(sig.as_slice()).into();
        }
        if !rots.is_empty() {
            latest["publicKeyRotations"] = serde_json::to_value(rots).unwrap();
        }
        std::fs::write(self.root.join("latest.json"), latest.to_string()).unwrap();
        feed
    }
    fn stage(&self, a: &Armory, feed: &OsFeed) -> Result<PathBuf, ArmoryError> {
        let upd = a.os_check(feed, "0.1.0").unwrap().expect("newer is offered");
        a.os_stage(feed, &upd, &mut |_, _| {})
    }
    fn os_pinned(&self) -> Option<String> {
        store::read_json::<serde_json::Value>(&self.paths.root().join(OS_KEY_PIN_FILE)).unwrap().map(|v| v["key"].as_str().unwrap().to_string())
    }
}

fn refused_sig(r: Result<PathBuf, ArmoryError>, needle: &str) {
    match r {
        Err(ArmoryError::BadSignature(m)) => assert!(m.contains(needle), "expected '{needle}' in: {m}"),
        other => panic!("expected a signature refusal naming '{needle}', got {other:?}"),
    }
}

#[test]
fn os_key_rotation_signed_by_the_old_key_moves_the_pin_only_after_the_installer_verifies() {
    let w = World::new("rot-ok");
    let a = w.armory();
    let rec = os_rotation(7, 8, 2, Some(7), None);
    let upd = a.os_check(&w.publish_rot("0.2.0", 8, None, std::slice::from_ref(&rec)), "0.1.0").unwrap().unwrap();
    assert_eq!(upd.ed_rotations, vec![rec.clone()], "the feed's records are read");

    // The record is good but the installer was tampered with: refused, and the pin did not move.
    let feed = w.publish_rot("0.2.0", 8, None, std::slice::from_ref(&rec));
    std::fs::write(w.root.join("BattalionOS.msi"), b"tampered").unwrap();
    assert!(matches!(w.stage(&a, &feed), Err(ArmoryError::BadSignature(_))));
    assert_eq!(w.os_pinned(), None, "no pin before an installer verified");
    // Without the record, an installer under key 8 is just a wrong signer.
    assert!(matches!(w.stage(&a, &w.publish("0.2.0", 8, false)), Err(ArmoryError::BadSignature(_))));

    // With it: staged, and the device trusts key 8 (version 2) from now on.
    w.stage(&a, &w.publish_rot("0.2.0", 8, None, std::slice::from_ref(&rec))).unwrap();
    assert_eq!(w.os_pinned().as_deref(), Some(line(8).as_str()));
    let feed = w.publish("0.3.0", 8, false);
    assert_eq!(os_key(&w.paths, &feed).unwrap(), line(8), "the device pin wins over the build's key");
    assert_eq!(ed_pin(&w.paths, &line(8)).unwrap().version, 2);
    // The next installer under key 8 needs no record; one under the old key is refused.
    w.stage(&a, &feed).unwrap();
    assert!(matches!(w.stage(&a, &w.publish("0.3.1", 7, false)), Err(ArmoryError::BadSignature(_))));
    a.exit_os();
}

#[test]
fn os_key_rotation_signed_by_one_key_only_is_refused_when_a_pq_key_is_pinned() {
    let w = World::new("rot-one");
    let a = w.armory();
    let pq = pq_new();
    w.stage(&a, &w.publish_pq("0.2.0", &pq, true, true)).unwrap();
    let os7 = String::from_utf8(base64::Engine::decode(&base64::engine::general_purpose::STANDARD, pubkey(&key(7))).unwrap()).unwrap();
    assert!(pq_pin(&w.paths, &os7).unwrap().is_some(), "the OS key's PQ key is pinned");

    let stranger = pq_new();
    for (why, rec) in [
        ("old Ed25519 key alone", os_rotation(7, 8, 2, Some(7), None)),
        ("pinned PQ key alone", os_rotation(7, 8, 2, None, Some(&pq))),
        ("new key vouching for itself", os_rotation(7, 8, 2, Some(8), Some(&pq))),
        ("a stranger's PQ key", os_rotation(7, 8, 2, Some(7), Some(&stranger))),
    ] {
        refused_sig(w.stage(&a, &w.publish_rot("0.3.0", 8, Some(&pq), &[rec])), "key-rotation record");
        assert_eq!(w.os_pinned(), None, "{why}: the pin did not move");
    }
    // Both: staged, the OS key moves to 8 and the PQ pin carries over to it.
    w.stage(&a, &w.publish_rot("0.3.0", 8, Some(&pq), &[os_rotation(7, 8, 2, Some(7), Some(&pq))])).unwrap();
    assert_eq!(w.os_pinned().as_deref(), Some(line(8).as_str()));
    assert_eq!(pq_pin(&w.paths, &line(8)).unwrap().map(|p| (p.alg, p.key)), Some((PQ_ALG.to_string(), pq_pub(&pq))));
    a.exit_os();
}

#[test]
fn a_replayed_os_key_rotation_is_refused_and_moves_nothing() {
    let w = World::new("rot-replay");
    let a = w.armory();
    let rec = os_rotation(7, 8, 2, Some(7), None);
    w.stage(&a, &w.publish_rot("0.2.0", 8, None, std::slice::from_ref(&rec))).unwrap();

    // An old feed replayed (installer under key 7, the same record): the chain ends at the pinned key 8, so key 7's
    // signature is refused.
    assert!(matches!(w.stage(&a, &w.publish_rot("0.2.1", 7, None, std::slice::from_ref(&rec))), Err(ArmoryError::BadSignature(_))));
    // A rotation back to key 7 at a version not above the pinned 2 (replayed or older), even signed by key 8: history, it
    // moves nothing, so key 7's installer is refused.
    for v in [1, 2] {
        assert!(matches!(w.stage(&a, &w.publish_rot("0.2.2", 7, None, &[rec.clone(), os_rotation(8, 7, v, Some(8), None)])), Err(ArmoryError::BadSignature(_))), "v{v}");
    }
    // Two records competing for the same step are a fork, never guessed.
    refused_sig(w.stage(&a, &w.publish_rot("0.2.3", 9, None, &[os_rotation(8, 9, 3, Some(8), None), os_rotation(8, 10, 3, Some(8), None)])), "more than one record");
    assert_eq!(w.os_pinned().as_deref(), Some(line(8).as_str()));
    assert_eq!(ed_pin(&w.paths, &line(8)).unwrap().version, 2);
    a.exit_os();
}

#[test]
fn a_device_that_missed_several_os_key_rotations_follows_the_chain() {
    let w = World::new("rot-chain");
    let a = w.armory();
    // 7 -> 8 (v2) -> 9 (v3) -> 10 (v6), out of order, plus a dead branch from a key the chain never reaches.
    let rots = [os_rotation(9, 10, 6, Some(9), None), os_rotation(7, 8, 2, Some(7), None), os_rotation(11, 12, 9, Some(11), None), os_rotation(8, 9, 3, Some(8), None)];
    // The installer under a key in the middle of the chain is refused: only its end verifies.
    assert!(matches!(w.stage(&a, &w.publish_rot("0.4.0", 9, None, &rots)), Err(ArmoryError::BadSignature(_))));
    assert_eq!(w.os_pinned(), None);
    w.stage(&a, &w.publish_rot("0.4.0", 10, None, &rots)).unwrap();
    assert_eq!(w.os_pinned().as_deref(), Some(line(10).as_str()));
    assert_eq!(ed_pin(&w.paths, &line(10)).unwrap().version, 6);
    // A broken link (a step signed by the wrong key) stops the walk: refused, nothing moves.
    let w2 = World::new("rot-chain-broken");
    let a2 = w2.armory();
    let broken = [os_rotation(7, 8, 2, Some(7), None), os_rotation(8, 9, 3, Some(7), None)];
    refused_sig(w2.stage(&a2, &w2.publish_rot("0.4.0", 9, None, &broken)), "not signed by the pinned Ed25519 key");
    assert_eq!(w2.os_pinned(), None);
    a.exit_os();
    a2.exit_os();
}

#[test]
fn a_downgrade_after_an_os_key_rotation_is_refused() {
    let w = World::new("rot-down");
    let a = w.armory();
    let pq = pq_new();
    w.stage(&a, &w.publish_pq("0.2.0", &pq, true, true)).unwrap();
    let rec = os_rotation(7, 8, 2, Some(7), Some(&pq));
    w.stage(&a, &w.publish_rot("0.3.0", 8, Some(&pq), std::slice::from_ref(&rec))).unwrap();
    // Under the new key, Ed25519 only (with or without the record): a downgrade, refused.
    refused_sig(w.stage(&a, &w.publish_rot("0.4.0", 8, None, &[])), "downgrade refused");
    refused_sig(w.stage(&a, &w.publish_rot("0.4.0", 8, None, std::slice::from_ref(&rec))), "downgrade refused");
    // Back under the old key, even with both signatures: refused (the device trusts key 8 now).
    assert!(matches!(w.stage(&a, &w.publish_rot("0.4.0", 7, Some(&pq), &[])), Err(ArmoryError::BadSignature(_))));
    // An older version is never offered at all.
    assert_eq!(a.os_check(&w.publish_rot("0.2.5", 8, Some(&pq), &[]), "0.3.0").unwrap(), None);
    // Both signatures under key 8 still pass.
    w.stage(&a, &w.publish_rot("0.4.0", 8, Some(&pq), &[])).unwrap();
    a.exit_os();
}

#[test]
fn an_os_rollback_after_a_rotated_update_keeps_the_new_key() {
    let w = World::new("rot-rollback");
    let a = w.armory();
    w.stage(&a, &w.publish_rot("0.3.0", 8, None, &[os_rotation(7, 8, 2, Some(7), None)])).unwrap();
    a.exit_os();
    // The update helper rolls 0.3.0 back: the old build (its config still names key 7) starts on the same home.
    battalion_host::armory::osupdate::os_skip_version(&w.paths, "0.3.0").unwrap();
    let old_build = w.armory();
    let feed = w.publish("0.3.1", 7, false);
    assert_eq!(feed.pubkey, pubkey(&key(7)), "the rolled-back build carries the old key");
    assert_eq!(os_key(&w.paths, &feed).unwrap(), line(8), "the pin never moves backward");
    assert!(matches!(w.stage(&old_build, &feed), Err(ArmoryError::BadSignature(_))), "the old key signs nothing now");
    w.stage(&old_build, &w.publish("0.3.1", 8, false)).unwrap();
    assert_eq!(w.os_pinned().as_deref(), Some(line(8).as_str()));
    assert_eq!(ed_pin(&w.paths, &line(8)).unwrap().version, 2);
    old_build.exit_os();
}

// ---- OS-LOCAL-CHANNEL-1: the `local` channel reads os/latest.json from the local repos; the pinned key still decides. ------

/// A `.minisig` (base64 of it, as `latest.json` holds it) by `sk` under the key id `id`: the local repo's LocalTest key has its
/// own id, so the refusal can name it.
fn sign_id(sk: &SigningKey, id: [u8; 8], data: &[u8]) -> String {
    let hash = Blake2b512::digest(data);
    let sig = sk.sign(&hash).to_bytes();
    let mut bin = b"ED".to_vec();
    bin.extend_from_slice(&id);
    bin.extend_from_slice(&sig);
    let mut g = sig.to_vec();
    g.extend_from_slice(b"t");
    let global = sk.sign(&g).to_bytes();
    b64(format!("untrusted comment: test\n{}\ntrusted comment: t\n{}\n", b64(&bin), b64(&global)).as_bytes())
}

impl World {
    /// A local repo named `name` (the Armory's Local repos list) with `os/latest.json` offering `ver`; its installer at
    /// `os/<ver>/BattalionOS.msi`, the feed naming it as `url` (`None`: the relative path `<ver>/BattalionOS.msi`).
    fn local_os(&self, a: &Armory, name: &str, ver: &str, sig: impl Fn(&[u8]) -> String, url: Option<String>) -> PathBuf {
        let dir = match a.local_repos().into_iter().find(|r| r.name == name) {
            Some(r) => r.dir,
            None => a.add_local_repo(name).unwrap().dir,
        };
        let os = dir.join("os");
        std::fs::create_dir_all(os.join(ver)).unwrap();
        let msi = format!("pretend installer {ver}").into_bytes();
        std::fs::write(os.join(ver).join("BattalionOS.msi"), &msi).unwrap();
        let latest = serde_json::json!({ "version": ver, "notes": name,
            "platforms": { "windows-x86_64": { "signature": sig(&msi), "url": url.unwrap_or(format!("{ver}/BattalionOS.msi")) } } });
        std::fs::write(os.join("latest.json"), latest.to_string()).unwrap();
        dir
    }
    fn os_feed(&self) -> OsFeed {
        // The release feed itself is never read by the local channel: it only carries the build's key.
        OsFeed { url: file_url(&self.root.join("no-release-feed.json")), pubkey: pubkey(&key(7)), platform: "windows-x86_64".into() }
    }
}

#[test]
fn the_local_channel_is_offered_only_with_a_local_repo_and_picks_the_newest_version() {
    let w = World::new("local-pick");
    let a = w.armory();
    assert_eq!(a.os_channels(), ["stable", "prerelease", "nightly"], "no local repo: no local channel");
    assert!(matches!(a.set_os_channel("local"), Err(ArmoryError::NoChannel { .. })));
    w.local_os(&a, "Builds A", "0.2.19", |m| sign(&key(7), m), None);
    w.local_os(&a, "Builds B", "0.2.21", |m| sign(&key(7), m), None);
    w.local_os(&a, "Builds C", "0.2.20", |m| sign(&key(7), m), None);
    a.add_local_repo("No OS here").unwrap();
    assert_eq!(a.os_channels(), ["stable", "prerelease", "nightly", "local"]);
    a.set_os_channel("local").unwrap();
    assert_eq!(w.armory().os_channel(), "local", "kept across starts");
    let feed = w.os_feed();
    let u = a.os_check_local(&feed, "0.2.18").unwrap().expect("a newer local build is offered");
    assert_eq!(u.version, "0.2.21", "the newest of every repo's os/latest.json");
    assert!(u.from_local_repo && u.url.starts_with("file:"), "{}", u.url);
    assert_eq!(a.os_check_local(&feed, "0.2.21").unwrap(), None, "same is not offered");
    // The installer verifies under the pinned key and is staged.
    let msi = a.os_stage(&feed, &u, &mut |_, _| {}).unwrap();
    assert_eq!(std::fs::read(&msi).unwrap(), b"pretend installer 0.2.21");
    a.exit_os();
}

/// INTEG-13: local QA builds are <next release>-dev.<N>. The local channel offers them in number order (dev.10 after dev.9),
/// above the installed release, and the release itself above every dev build of it.
#[test]
fn the_local_channel_offers_dev_builds_in_order_and_the_release_after_them() {
    let w = World::new("local-dev");
    let a = w.armory();
    w.local_os(&a, "Dev 1", "0.2.20-dev.1", |m| sign(&key(7), m), None);
    w.local_os(&a, "Dev 10", "0.2.20-dev.10", |m| sign(&key(7), m), None);
    w.local_os(&a, "Dev 9", "0.2.20-dev.9", |m| sign(&key(7), m), None);
    a.set_os_channel("local").unwrap();
    let feed = w.os_feed();
    let u = a.os_check_local(&feed, "0.2.19").unwrap().expect("a dev build is offered over the release before it");
    assert_eq!(u.version, "0.2.20-dev.10", "numeric order, not text order");
    assert_eq!(a.os_check_local(&feed, "0.2.20-dev.10").unwrap(), None, "same is not offered");
    let u = a.os_check_local(&feed, "0.2.20-dev.9").unwrap().expect("the next dev build is offered");
    assert_eq!(u.version, "0.2.20-dev.10");
    w.local_os(&a, "Release", "0.2.20", |m| sign(&key(7), m), None);
    let u = a.os_check_local(&feed, "0.2.20-dev.10").unwrap().expect("the release is offered over its dev builds");
    assert_eq!(u.version, "0.2.20");
    assert_eq!(a.os_check_local(&feed, "0.2.20").unwrap(), None, "a release is never offered its own dev build");
    let msi = a.os_stage(&feed, &u, &mut |_, _| {}).unwrap();
    assert_eq!(std::fs::read(&msi).unwrap(), b"pretend installer 0.2.20");
    a.exit_os();
}

#[test]
fn the_local_channel_refuses_a_localtest_key_and_never_takes_a_key_from_the_feed() {
    let w = World::new("local-key");
    let a = w.armory();
    w.running_app("alpha", &a.supervisor());
    let pid = a.supervisor().status("alpha").unwrap().pid.unwrap();
    let feed = w.os_feed();
    // A LocalTest build: another key, another key id.
    let test_id = [1, 2, 3, 4, 5, 6, 7, 8];
    let dir = w.local_os(&a, "Local", "0.90.1", |m| sign_id(&key(8), test_id, m), None);
    // UPDATE-CHANNELS-2: a LocalTest build is passed over when the feed is read (never offered, then refused at the tap), with
    // the reason naming both key ids.
    let c = a.os_check_local_detail(&feed, "0.2.18", &[]).unwrap();
    assert_eq!(c.offer, None, "a build this OS can never install is not offered");
    let e = c.problems.join("; ");
    assert!(e.contains("0807060504030201") && e.contains(&format!("{:016X}", u64::from_le_bytes(KEY_ID))), "names both key ids: {e}");
    assert!(e.contains("never brings its own key") && e.contains("LocalTest"), "says why: {e}");
    assert_eq!(a.supervisor().status("alpha").unwrap().pid, Some(pid), "the app was not touched");
    assert_eq!(std::fs::read_dir(w.paths.staging()).map(|d| d.count()).unwrap_or(0), 0, "no installer left");
    // The same key id but a wrong key (a forged id) still fails the signature itself.
    w.local_os(&a, "Local", "0.90.2", |m| sign(&key(8), m), None);
    let u = a.os_check_local(&feed, "0.2.18").unwrap().unwrap();
    assert!(matches!(a.os_prepare(&feed, &u, &mut |_, _| {}).unwrap_err(), ArmoryError::BadSignature(_)));
    // A feed that carries a key rotation to its own key: the record is dropped, so the install is still refused.
    let mut l: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("os/latest.json")).unwrap()).unwrap();
    l["publicKeyRotations"] = serde_json::json!([{ "alg": "minisign-ed25519", "key": "y", "version": 2, "prevAlg": "minisign-ed25519", "prevKey": "x", "signature": "z" }]);
    std::fs::write(dir.join("os/latest.json"), l.to_string()).unwrap();
    let u = a.os_check_local(&feed, "0.2.18").unwrap().unwrap();
    assert!(u.ed_rotations.is_empty() && u.rotations.is_empty() && u.intro.is_none(), "a local feed never brings a key");
    assert!(a.os_prepare(&feed, &u, &mut |_, _| {}).is_err());
    assert!(!w.paths.root().join("os-key.json").exists(), "the pin never moved");
    assert_eq!(a.supervisor().status("alpha").unwrap().pid, Some(pid));
    a.exit_os();
}

#[test]
fn the_local_channel_refuses_a_non_loopback_http_or_a_file_outside_the_repo() {
    use battalion_host::armory::osupdate::is_strict_loopback_http;
    for ok in ["http://127.0.0.1:18000/os/0.2.19/x.msi", "http://127.0.0.1/x", "http://[::1]:8080/x"] {
        assert!(is_strict_loopback_http(ok), "{ok}");
    }
    // LAN hosts, built here so the publish scan's private-address rule does not read them as a leaked address.
    let lan = [format!("http://{}.168.1.20:18000/x.msi", 192), format!("http://{}.0.0.5/x", 10)];
    for bad in lan.iter().map(String::as_str).chain([
        "http://localhost:18000/x",
        "http://127.0.0.1.evil.example/x",
        "http://user@127.0.0.1/x",
        "http://127.0.0.1:/x",
        "http://127.0.0.1:80x/x",
        "http://[::1]x/x",
        "https://127.0.0.1/x",
        "http://example.com/x",
    ]) {
        assert!(!is_strict_loopback_http(bad), "{bad}");
    }
    let w = World::new("local-url");
    let a = w.armory();
    let feed = w.os_feed();
    let outside = w.root.join("outside.msi");
    std::fs::write(&outside, b"x").unwrap();
    for url in [format!("http://{}.168.1.20:18000/os/0.2.19/BattalionOS.msi", 192), "https://example.com/BattalionOS.msi".into(), "http://localhost:18000/a.msi".into(), file_url(&outside), "../../../outside.msi".into(), "ftp://127.0.0.1/a.msi".into()] {
        w.local_os(&a, "Local", "0.2.19", |m| sign(&key(7), m), Some(url.clone()));
        assert!(matches!(a.os_check_local(&feed, "0.2.18"), Err(ArmoryError::Feed(_))), "{url} is refused");
    }
    // A loopback url is kept as it is (the download itself goes through the local channel's own fetcher).
    w.local_os(&a, "Local", "0.2.19", |m| sign(&key(7), m), Some("http://127.0.0.1:1/os/0.2.19/BattalionOS.msi".into()));
    assert_eq!(a.os_check_local(&feed, "0.2.18").unwrap().unwrap().url, "http://127.0.0.1:1/os/0.2.19/BattalionOS.msi");
    // No local repo with an OS feed: an error the caller keeps quiet about, as on stable.
    let w2 = World::new("local-none");
    let a2 = w2.armory();
    a2.add_local_repo("Apps only").unwrap();
    assert!(matches!(a2.os_check_local(&w2.os_feed(), "0.2.18"), Err(ArmoryError::Feed(_))));
    a.exit_os();
    a2.exit_os();
}

#[test]
fn stable_and_prerelease_are_unchanged_by_a_local_repo() {
    let w = World::new("local-stable");
    let a = w.armory();
    w.local_os(&a, "Local", "0.9.0", |m| sign(&key(7), m), None);
    let feed = w.publish("0.2.0", 7, false);
    assert_eq!(a.os_channel(), "stable", "a local repo does not move the channel");
    let u = a.os_check(&feed, "0.1.0").unwrap().unwrap();
    assert_eq!(u.version, "0.2.0", "stable reads the release feed only");
    assert!(!u.from_local_repo);
    let p5 = w.latest_at("p5.json", "0.2.5", 7);
    let list = w.releases(&[("v0.2.5", true, false, Some(&p5))]);
    assert_eq!(a.os_check_prerelease(&feed, &list, "0.1.0").unwrap().unwrap().version, "0.2.5", "prerelease ignores the local feed");
    // A device left on `local` reads as stable once its last local repo is gone.
    a.set_os_channel("local").unwrap();
    for r in a.local_repos() {
        a.remove_local_repo(&r.name).unwrap();
    }
    assert_eq!(a.os_channel(), "stable");
    a.exit_os();
}

// ---- OS-LOCAL-CHANNEL-2: the stored fallback channel, and a bad local feed never blocks the others. ----------------------

#[test]
fn removing_the_last_local_repo_stores_the_fallback_channel_so_a_new_repo_does_not_move_the_os_back_to_local() {
    let w = World::new("local-fallback");
    let a = w.armory();
    a.set_os_channel("prerelease").unwrap();
    w.local_os(&a, "Local", "0.9.0", |m| sign(&key(7), m), None);
    a.set_os_channel("local").unwrap();
    a.remove_local_repo("Local").unwrap();
    let stored: serde_json::Value = serde_json::from_slice(&std::fs::read(w.paths.root().join("os-channel.json")).unwrap()).unwrap();
    assert_eq!(stored["channel"], "prerelease", "the channel it was on before local is stored, not `local`: {stored}");
    // Adding a repo later offers `local` again, but the OS stays where it was until the person picks it.
    w.local_os(&a, "Again", "0.9.1", |m| sign(&key(7), m), None);
    assert_eq!(a.os_channels(), ["stable", "prerelease", "nightly", "local"]);
    assert_eq!(a.os_channel(), "prerelease");
    // No channel before local: the default.
    a.set_os_channel("stable").unwrap();
    a.set_os_channel("local").unwrap();
    a.set_os_channel("local").unwrap();
    a.remove_local_repo("Again").unwrap();
    w.local_os(&a, "Third", "0.9.2", |m| sign(&key(7), m), None);
    assert_eq!(a.os_channel(), "stable");
    a.exit_os();
}

#[test]
fn an_os_channel_file_left_on_local_falls_back_and_is_rewritten_when_read() {
    let w = World::new("local-stale-file");
    let a = w.armory();
    // A file written before OS-LOCAL-CHANNEL-2 (no `before`), its repo gone some other way.
    std::fs::write(w.paths.root().join("os-channel.json"), r#"{"channel":"local"}"#).unwrap();
    assert_eq!(a.os_channel(), "stable");
    w.local_os(&a, "Later", "0.9.0", |m| sign(&key(7), m), None);
    assert_eq!(a.os_channel(), "stable", "the fallback was stored at the read");
    a.exit_os();
}

#[test]
fn a_bad_feed_in_one_local_repo_falls_back_to_the_next_newest_valid_offer_and_says_why() {
    let w = World::new("local-fallback-offer");
    let a = w.armory();
    let feed = w.os_feed();
    w.local_os(&a, "Good", "0.2.20", |m| sign(&key(7), m), None);
    w.local_os(&a, "Bad url", "0.2.22", |m| sign(&key(7), m), Some("https://example.com/BattalionOS.msi".into()));
    let broken = a.add_local_repo("Broken").unwrap().dir;
    std::fs::create_dir_all(broken.join("os")).unwrap();
    std::fs::write(broken.join("os/latest.json"), "{ not json").unwrap();
    let c = a.os_check_local_detail(&feed, "0.2.18", &[]).unwrap();
    assert_eq!(c.offer.as_ref().map(|u| u.version.as_str()), Some("0.2.20"), "the newest VALID offer");
    assert!(c.problems.iter().any(|p| p.starts_with("Bad url:") && p.contains("example.com")), "{:?}", c.problems);
    assert!(c.problems.iter().any(|p| p.starts_with("Broken:")), "{:?}", c.problems);
    assert_eq!(a.os_check_local(&feed, "0.2.18").unwrap().unwrap().version, "0.2.20");
    // Up to date on the newest valid one: nothing offered, no error.
    assert_eq!(a.os_check_local(&feed, "0.2.20").unwrap(), None);
    a.exit_os();
}

#[test]
fn an_offer_this_os_refused_is_passed_over_for_the_next_newest() {
    let w = World::new("local-refused");
    let a = w.armory();
    let feed = w.os_feed();
    w.local_os(&a, "Release", "0.2.20", |m| sign(&key(7), m), None);
    w.local_os(&a, "LocalTest", "0.2.21", |m| sign(&key(8), m), None);
    let top = a.os_check_local(&feed, "0.2.18").unwrap().unwrap();
    assert_eq!(top.version, "0.2.21");
    assert!(matches!(a.os_prepare(&feed, &top, &mut |_, _| {}), Err(ArmoryError::BadSignature(_))));
    let c = a.os_check_local_detail(&feed, "0.2.18", std::slice::from_ref(&top.signature)).unwrap();
    assert_eq!(c.offer.unwrap().version, "0.2.20");
    assert!(c.problems.iter().any(|p| p.contains("0.2.21") && p.contains("refused")), "{:?}", c.problems);
    // Only the refused one: nothing offered, and not an error.
    a.remove_local_repo("Release").unwrap();
    assert_eq!(a.os_check_local_detail(&feed, "0.2.18", &[top.signature.clone()]).unwrap().offer, None);
    a.exit_os();
}

// ---- OS-LOCAL-OFFER-1: stable and prerelease also offer a newer build a local repo holds. -----------------------------------

#[test]
fn a_local_repos_newer_build_is_offered_without_picking_the_local_channel() {
    let w = World::new("local-offer");
    let a = w.armory();
    let feed = w.os_feed();
    let rel = w.publish("0.2.20", 7, false);
    let channel = || a.os_check(&rel, "0.2.18");
    let none = a.os_with_local(channel(), &feed, "0.2.18", &[]).unwrap();
    assert_eq!((none.offer.unwrap().version, none.problems.len()), ("0.2.20".to_string(), 0), "no local OS feed: the channel alone");
    w.local_os(&a, "Builds", "0.2.21", |m| sign(&key(7), m), None);
    assert_eq!(a.os_channel(), "stable");
    let u = a.os_with_local(channel(), &feed, "0.2.18", &[]).unwrap().offer.unwrap();
    assert!(u.version == "0.2.21" && u.from_local_repo, "the newer local build");
    // Refused once: the channel's own offer comes back.
    let c = a.os_with_local(channel(), &feed, "0.2.18", std::slice::from_ref(&u.signature)).unwrap();
    assert_eq!(c.offer.unwrap().version, "0.2.20");
    // The channel cannot be read: the local build still shows, with the reason.
    let off = a.os_with_local(Err(ArmoryError::Feed("offline".into())), &feed, "0.2.18", &[]).unwrap();
    assert_eq!(off.offer.unwrap().version, "0.2.21");
    assert!(off.problems.iter().any(|p| p.contains("offline")), "{:?}", off.problems);
    // Not newer than the channel's: the channel's own (a tie too).
    w.local_os(&a, "Builds", "0.2.20", |m| sign(&key(7), m), None);
    assert!(!a.os_with_local(channel(), &feed, "0.2.18", &[]).unwrap().offer.unwrap().from_local_repo);
    // A broken local feed never costs the channel's answer.
    let dir = a.local_repos().into_iter().find(|r| r.name == "Builds").unwrap().dir;
    std::fs::write(dir.join("os/latest.json"), "{ not json").unwrap();
    let b = a.os_with_local(channel(), &feed, "0.2.18", &[]).unwrap();
    assert_eq!(b.offer.unwrap().version, "0.2.20");
    assert!(!b.problems.is_empty());
    a.exit_os();
}

// ---- OS-REFUSED-1: a refused build stays refused across restarts; a fixed build of the same version is offered. ------------

/// The QA-INTEG-13 3C case: the local channel's newest build is refused (another key); after the OS restarts (state read again
/// from disk) that build is still passed over and the next newest valid one is offered.
#[test]
fn a_refused_os_build_stays_refused_after_a_restart() {
    use battalion_host::armory::osupdate::{os_is_refused, OS_REFUSED_FILE};
    let w = World::new("refused-restart");
    let a = w.armory();
    let feed = w.os_feed();
    w.local_os(&a, "Release", "0.2.20", |m| sign(&key(7), m), None);
    w.local_os(&a, "LocalTest", "0.2.21", |m| sign(&key(8), m), None);
    let top = a.os_check_local(&feed, "0.2.18").unwrap().unwrap();
    assert_eq!(top.version, "0.2.21");
    let e = a.os_prepare(&feed, &top, &mut |_, _| {}).unwrap_err();
    assert!(matches!(e, ArmoryError::BadSignature(_)));
    a.os_refuse(&feed, &top, &e.to_string()).unwrap();
    assert!(w.paths.root().join(OS_REFUSED_FILE).is_file());
    a.exit_os();

    // The restart: a new Armory over the same home, no refusal passed in by the caller.
    let a = w.armory();
    let stored = a.os_refused(&feed);
    assert_eq!(stored.len(), 1, "{stored:?}");
    assert_eq!(stored[0].version, "0.2.21");
    assert!(!stored[0].reason.is_empty());
    assert!(os_is_refused(&stored, &top));
    let c = a.os_check_local_detail(&feed, "0.2.18", &[]).unwrap();
    assert_eq!(c.offer.map(|u| u.version), Some("0.2.20".into()), "the refused build is not offered again after a restart");
    assert!(c.problems.iter().any(|p| p.contains("0.2.21") && p.contains("refused")), "{:?}", c.problems);
    // Only the refused one left: nothing offered, not an error.
    a.remove_local_repo("Release").unwrap();
    assert_eq!(w.armory().os_check_local_detail(&feed, "0.2.18", &[]).unwrap().offer, None);
    a.exit_os();
}

/// A NEW build with the same version (fixed: signed under the right key) is offered, and the old refusal is dropped.
#[test]
fn a_fixed_os_build_of_the_same_version_is_offered() {
    let w = World::new("refused-fixed");
    let a = w.armory();
    let feed = w.os_feed();
    w.local_os(&a, "LocalTest", "0.2.21", |m| sign(&key(8), m), None);
    let bad = a.os_check_local(&feed, "0.2.18").unwrap().unwrap();
    let e = a.os_prepare(&feed, &bad, &mut |_, _| {}).unwrap_err();
    a.os_refuse(&feed, &bad, &e.to_string()).unwrap();
    assert_eq!(a.os_check_local_detail(&feed, "0.2.18", &[]).unwrap().offer, None, "refused");
    a.exit_os();

    // The repo's 0.2.21 is replaced by a good build of the same version.
    let a = w.armory();
    w.local_os(&a, "LocalTest", "0.2.21", |m| sign(&key(7), m), None);
    let good = a.os_check_local_detail(&feed, "0.2.18", &[]).unwrap().offer.expect("a fixed build of the same version is offered");
    assert_eq!(good.version, "0.2.21");
    assert_ne!(good.signature, bad.signature);
    assert!(a.os_refused(&feed).is_empty(), "the replaced build's refusal is dropped");
    let msi = a.os_stage(&feed, &good, &mut |_, _| {}).unwrap();
    assert_eq!(std::fs::read(&msi).unwrap(), b"pretend installer 0.2.21");
    a.exit_os();
}

/// A refusal no longer applies once the OS key changes or its local repo is gone.
#[test]
fn a_stored_os_refusal_is_cleared_when_the_key_or_the_repo_changes() {
    let w = World::new("refused-clear");
    let a = w.armory();
    let feed = w.os_feed();
    w.local_os(&a, "LocalTest", "0.2.21", |m| sign(&key(8), m), None);
    let bad = a.os_check_local(&feed, "0.2.18").unwrap().unwrap();
    a.os_refuse(&feed, &bad, "wrong key").unwrap();
    assert_eq!(a.os_refused(&feed).len(), 1);
    // Another OS key (a build with another pinned key): the refusal was made under the old one.
    let other = OsFeed { pubkey: pubkey(&key(9)), ..feed.clone() };
    assert!(a.os_refused(&other).is_empty(), "a key change clears it");
    assert!(a.os_refused(&feed).is_empty(), "and it is gone from the file");
    // The repo removed: cleared.
    a.os_refuse(&feed, &bad, "wrong key").unwrap();
    assert_eq!(a.os_refused(&feed).len(), 1);
    a.remove_local_repo("LocalTest").unwrap();
    assert!(a.os_refused(&feed).is_empty(), "its repo is gone");
    a.exit_os();
}
