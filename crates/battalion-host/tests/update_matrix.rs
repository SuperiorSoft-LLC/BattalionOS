// SPDX-License-Identifier: MPL-2.0
//! UPDATE-CHANNELS-2 (ticket 0a90a84e): the update matrix, one test per cell, named
//! `matrix_<desktop|phone>_<channel>_<what>`. App cells live beside their fixtures (`armory.rs`, `pc_source.rs`, the same
//! `matrix_app_*` names). `scripts/update-matrix.ps1` / `.sh` runs every `matrix_` test and prints PASS / FAIL per cell; CI runs it
//! on every push (`.github/workflows/update-matrix.yml`).
//!
//! The UPDATE-CHANNELS-1 discovery repros (`uc1_*`) are here, flipped to assert the fixed behaviour.

use battalion_host::armory::osupdate::{apk_sources, ApkFeed, ApkSource, OsFeed};
use battalion_host::armory::{sha256_hex, Armory, ArmoryError, Settings};
use battalion_host::supervisor::Settings as SupSettings;
use battalion_host::Paths;
use blake2::{Blake2b512, Digest};
use ed25519_dalek::{Signer, SigningKey};
use std::io::{Read, Write};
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
fn pubkey(sk: &SigningKey) -> String {
    let mut b = b"Ed".to_vec();
    b.extend_from_slice(&KEY_ID);
    b.extend_from_slice(sk.verifying_key().as_bytes());
    b64(format!("untrusted comment: test\n{}\n", b64(&b)).as_bytes())
}
fn sign_id(sk: &SigningKey, id: [u8; 8], data: &[u8]) -> String {
    let sig = sk.sign(&Blake2b512::digest(data)).to_bytes();
    let mut bin = b"ED".to_vec();
    bin.extend_from_slice(&id);
    bin.extend_from_slice(&sig);
    let mut g = sig.to_vec();
    g.extend_from_slice(b"t");
    let global = sk.sign(&g).to_bytes();
    b64(format!("untrusted comment: test\n{}\ntrusted comment: t\n{}\n", b64(&bin), b64(&global)).as_bytes())
}
/// Signed by `sk` under the pinned key id (key 7 is the pinned key: a good signature; any other: a broken one).
fn sign(sk: &SigningKey, data: &[u8]) -> String {
    sign_id(sk, KEY_ID, data)
}
fn file_url(p: &Path) -> String {
    let s = p.display().to_string().replace('\\', "/");
    if s.starts_with('/') { format!("file://{s}") } else { format!("file:///{s}") }
}

struct World {
    root: common::TestDir,
    paths: Paths,
}

impl World {
    fn new(name: &str, version: &str) -> (World, Armory) {
        let root = common::TestDir::new(&format!("bos-matrix-{name}"));
        let paths = Paths::new(root.join("home"));
        paths.ensure().unwrap();
        let sup = common::sup(paths.clone(), SupSettings { kill_wait_ms: 5_000, auto_restart: false, ..Default::default() });
        let fetcher = Arc::new(battalion_host::armory::DefaultFetcher { timeout_ms: 5000, allow_loopback_http: true });
        let a = Armory::with_parts(paths.clone(), sup, version, Settings::default(), fetcher);
        (World { root, paths }, a)
    }
    /// A desktop `latest.json` for `ver` at `<root>/<name>`, its installer beside it, signed by key `signer` (7 = good).
    fn latest(&self, name: &str, ver: &str, signer: u8) -> PathBuf {
        let msi = format!("pretend installer {ver}").into_bytes();
        let msi_path = self.root.join(format!("{name}.msi"));
        std::fs::write(&msi_path, &msi).unwrap();
        let l = serde_json::json!({ "version": ver, "notes": name, "platforms": { "windows-x86_64": { "signature": sign(&key(signer), &msi), "url": file_url(&msi_path) } } });
        let p = self.root.join(name);
        std::fs::write(&p, l.to_string()).unwrap();
        p
    }
    fn feed(&self, stable: &Path) -> OsFeed {
        OsFeed { url: file_url(stable), pubkey: pubkey(&key(7)), platform: "windows-x86_64".into() }
    }
    fn releases(&self, rels: &[(&str, bool, Option<&Path>)]) -> String {
        let list: Vec<_> = rels
            .iter()
            .map(|(tag, pre, l)| {
                let assets: Vec<_> = l.iter().map(|p| serde_json::json!({ "name": "latest.json", "browser_download_url": file_url(p) })).collect();
                serde_json::json!({ "tag_name": tag, "prerelease": pre, "draft": false, "assets": assets })
            })
            .collect();
        let p = self.root.join("releases.json");
        std::fs::write(&p, serde_json::Value::Array(list).to_string()).unwrap();
        file_url(&p)
    }
    /// A local repo `name` holding the OS feed `feed_name` (`os/latest.json`, `os/nightly.json`) for `ver`.
    fn local_os(&self, a: &Armory, name: &str, feed_name: &str, ver: &str, sig: impl Fn(&[u8]) -> String) -> PathBuf {
        let dir = match a.local_repos().into_iter().find(|r| r.name == name) {
            Some(r) => r.dir,
            None => a.add_local_repo(name).unwrap().dir,
        };
        let os = dir.join("os");
        std::fs::create_dir_all(os.join(ver)).unwrap();
        let msi = format!("pretend installer {ver}").into_bytes();
        std::fs::write(os.join(ver).join("BattalionOS.msi"), &msi).unwrap();
        let l = serde_json::json!({ "version": ver, "notes": name, "platforms": { "windows-x86_64": { "signature": sig(&msi), "url": format!("{ver}/BattalionOS.msi") } } });
        std::fs::write(dir.join(feed_name), l.to_string()).unwrap();
        dir
    }
    /// A phone feed `name` offering `ver` (versionCode `code`) with APK bytes `apk`.
    fn apk_feed(&self, name: &str, ver: &str, code: u64, apk: &[u8]) -> ApkFeed {
        let apk_path = self.root.join(format!("{name}.apk"));
        std::fs::write(&apk_path, apk).unwrap();
        let f = self.root.join(format!("{name}.json"));
        std::fs::write(&f, format!(r#"{{"version":"{ver}","versionCode":{code},"url":"{}","sha256":"{}"}}"#, file_url(&apk_path), sha256_hex(apk))).unwrap();
        ApkFeed { url: file_url(&f), allow_loopback_http: false }
    }
    fn missing(&self, name: &str) -> ApkFeed {
        ApkFeed { url: file_url(&self.root.join(name)), allow_loopback_http: false }
    }
}

// ================================ Desktop OS ================================

#[test]
fn matrix_desktop_stable_newer_offered_same_older_not_bad_signature_refused() {
    let (w, a) = World::new("d-stable", "1.0.0");
    let feed = w.feed(&w.latest("latest.json", "0.2.20", 7));
    assert_eq!(a.os_check(&feed, "0.2.18").unwrap().unwrap().version, "0.2.20");
    assert_eq!(a.os_check(&feed, "0.2.20").unwrap(), None);
    assert_eq!(a.os_check(&feed, "0.2.21").unwrap(), None);
    let bad = w.feed(&w.latest("latest.json", "0.2.21", 8));
    let u = a.os_check(&bad, "0.2.18").unwrap().unwrap();
    assert!(matches!(a.os_prepare(&bad, &u, &mut |_, _| {}), Err(ArmoryError::BadSignature(_))));
    a.exit_os();
}

#[test]
fn matrix_desktop_stable_source_down_is_an_error_and_a_local_build_still_shows() {
    let (w, a) = World::new("d-down", "1.0.0");
    let feed = w.feed(&w.root.join("gone.json"));
    assert!(a.os_check(&feed, "0.2.18").is_err(), "an offline feed is an error the row shows");
    w.local_os(&a, "Builds", "os/latest.json", "0.2.20", |m| sign(&key(7), m));
    let c = a.os_with_local(a.os_check(&feed, "0.2.18"), &feed, "0.2.18", &[]).unwrap();
    assert_eq!(c.offer.map(|u| u.version), Some("0.2.20".into()), "the GitHub feed down does not hide a local build");
    assert!(!c.problems.is_empty(), "and the down feed is said");
    a.exit_os();
}

/// uc1_gap_prerelease_page_crowded... flipped: other builds' pre-releases filling the list are said, never a silent stable answer.
#[test]
fn matrix_desktop_prerelease_crowded_release_list_is_said_not_silently_stable() {
    let (w, a) = World::new("d-crowd", "1.0.0");
    let feed = w.feed(&w.latest("latest.json", "0.2.18", 7));
    let rels: Vec<String> = (0..10).map(|i| format!("bos-android-v0.1.{}", 30 + i)).collect();
    let list = w.releases(&rels.iter().map(|t| (t.as_str(), true, None)).collect::<Vec<_>>());
    let c = a.os_check_prerelease_detail(&feed, &list, "0.2.18").unwrap();
    assert_eq!(c.offer, None);
    assert!(c.problems.iter().any(|p| p.contains("pre-release") && p.contains("no BattalionOS desktop release")), "{:?}", c.problems);
    a.exit_os();
}

#[test]
fn matrix_desktop_prerelease_list_down_shows_the_error_and_the_stable_answer() {
    let (w, a) = World::new("d-pre-down", "1.0.0");
    let feed = w.feed(&w.latest("latest.json", "0.2.19", 7));
    let gone = file_url(&w.root.join("no-list.json"));
    let c = a.os_check_prerelease_detail(&feed, &gone, "0.2.18").unwrap();
    assert_eq!(c.offer.map(|u| u.version), Some("0.2.19".into()));
    assert!(c.problems.iter().any(|p| p.contains("showing the stable channel's answer")), "{:?}", c.problems);
    a.exit_os();
}

#[test]
fn matrix_desktop_prerelease_newest_offered_and_stable_passes_it() {
    let (w, a) = World::new("d-pre", "1.0.0");
    let feed = w.feed(&w.latest("latest.json", "0.2.18", 7));
    let p = w.latest("p.json", "0.2.20-dev.1", 7);
    let list = w.releases(&[("bos-android-v0.1.22", true, None), ("v0.2.20-dev.1", true, Some(&p)), ("v0.2.18", false, None)]);
    let c = a.os_check_prerelease_detail(&feed, &list, "0.2.18").unwrap();
    assert_eq!(c.offer.unwrap().version, "0.2.20-dev.1");
    assert!(c.problems.is_empty(), "{:?}", c.problems);
    let feed = w.feed(&w.latest("latest.json", "0.2.20", 7));
    assert_eq!(a.os_check_prerelease(&feed, &list, "0.2.20-dev.1").unwrap().unwrap().version, "0.2.20");
    a.exit_os();
}

/// The GitHub list is read page by page until a stable desktop release shows (served here by a loopback http server).
#[test]
fn matrix_desktop_prerelease_reads_the_next_page_when_other_builds_fill_the_first() {
    let (w, a) = World::new("d-pages", "1.0.0");
    let feed = w.feed(&w.latest("latest.json", "0.2.18", 7));
    let p = w.latest("p.json", "0.2.20-dev.2", 7);
    let page1 = serde_json::json!([{ "tag_name": "bos-android-v0.1.40", "prerelease": true }, { "tag_name": "bos-android-stable", "prerelease": true }]).to_string();
    let page2 = serde_json::json!([{ "tag_name": "v0.2.20-dev.2", "prerelease": true, "assets": [{ "name": "latest.json", "browser_download_url": file_url(&p) }] }, { "tag_name": "v0.2.18", "prerelease": false }]).to_string();
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen2 = seen.clone();
    // Served until the test ends (not joined: a client that asks once more never hangs the test).
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { break };
            let mut buf = [0u8; 4096];
            let mut req = Vec::new();
            while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                match s.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => req.extend_from_slice(&buf[..n]),
                }
            }
            let line = String::from_utf8_lossy(&req).lines().next().unwrap_or("").to_string();
            seen2.lock().unwrap().push(line.clone());
            let body = if line.contains("page=2") { page2.clone() } else { page1.clone() };
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    let list = format!("http://127.0.0.1:{port}/releases?per_page=2");
    let c = a.os_check_prerelease_detail(&feed, &list, "0.2.18").unwrap();
    let pages = seen.lock().unwrap().clone();
    assert!(!pages.is_empty(), "the list was read over http");
    assert_eq!(c.offer.map(|u| u.version), Some("0.2.20-dev.2".into()), "{:?}", c.problems);
    a.exit_os();
}

#[test]
fn matrix_desktop_nightly_channel_exists_and_offers_the_local_nightly_build() {
    let (w, a) = World::new("d-nightly", "1.0.0");
    assert_eq!(a.os_channels(), ["stable", "prerelease", "nightly"]);
    a.set_os_channel("nightly").unwrap();
    assert_eq!(a.os_channel(), "nightly");
    let feed = w.feed(&w.latest("latest.json", "0.2.18", 7));
    // No nightly feed yet: the prerelease answer stands and the row says why there is no nightly.
    let pre = a.os_check_prerelease_detail(&feed, &file_url(&w.root.join("no-list.json")), "0.2.18");
    let c = a.os_check_nightly(pre, &feed, "0.2.18", &[]).unwrap();
    assert_eq!(c.offer, None);
    assert!(c.problems.iter().any(|p| p.contains("No nightly builds yet")), "{:?}", c.problems);
    // A local repo's os/nightly.json: offered.
    w.local_os(&a, "Nightly", "os/nightly.json", "0.2.20-dev.5", |m| sign(&key(7), m));
    let pre = a.os_check(&feed, "0.2.18").map(|offer| battalion_host::armory::osupdate::LocalOsCheck { offer, problems: vec![] });
    let c = a.os_check_nightly(pre, &feed, "0.2.18", &[]).unwrap();
    let u = c.offer.expect("the nightly build is offered");
    assert_eq!(u.version, "0.2.20-dev.5");
    assert!(u.from_local_repo);
    a.os_stage(&feed, &u, &mut |_, _| {}).expect("it verifies under the pinned key");
    a.exit_os();
}

#[test]
fn matrix_desktop_nightly_never_traps_below_a_release() {
    let (w, a) = World::new("d-nightly-trap", "1.0.0");
    w.local_os(&a, "Nightly", "os/nightly.json", "0.2.20-dev.5", |m| sign(&key(7), m));
    let feed = w.feed(&w.latest("latest.json", "0.2.20", 7));
    let pre = a.os_check(&feed, "0.2.20-dev.5").map(|offer| battalion_host::armory::osupdate::LocalOsCheck { offer, problems: vec![] });
    let c = a.os_check_nightly(pre, &feed, "0.2.20-dev.5", &[]).unwrap();
    assert_eq!(c.offer.map(|u| u.version), Some("0.2.20".into()), "the release passes the nightly it leads to");
    a.exit_os();
}

#[test]
fn matrix_desktop_switch_channels_both_ways_never_downgrades() {
    let (w, a) = World::new("d-switch", "1.0.0");
    let feed = w.feed(&w.latest("latest.json", "0.2.18", 7));
    for c in ["prerelease", "nightly", "stable"] {
        a.set_os_channel(c).unwrap();
        assert_eq!(a.os_channel(), c);
    }
    assert_eq!(a.os_check(&feed, "0.2.20-dev.1").unwrap(), None, "back on stable: 0.2.18 is never offered over 0.2.20-dev.1");
    a.exit_os();
}

/// uc1_gap_localtest_build_is_offered_on_stable... flipped: passed over at check time with the reason.
#[test]
fn matrix_desktop_local_localtest_build_is_not_offered_and_says_why() {
    let (w, a) = World::new("d-ltest", "1.0.0");
    let feed = w.feed(&w.root.join("no-release.json"));
    w.local_os(&a, "Local", "os/latest.json", "0.90.1", |m| sign_id(&key(8), [1, 2, 3, 4, 5, 6, 7, 8], m));
    let c = a.os_with_local(Ok(None), &feed, "0.2.18", &[]).unwrap();
    assert_eq!(c.offer, None, "an update this device can never install is not offered");
    assert!(c.problems.iter().any(|p| p.contains("LocalTest")), "{:?}", c.problems);
    a.exit_os();
}

#[test]
fn matrix_desktop_local_linked_build_offered_on_stable_without_picking_local() {
    let (w, a) = World::new("d-local", "1.0.0");
    let feed = w.feed(&w.latest("latest.json", "0.2.18", 7));
    w.local_os(&a, "Builds", "os/latest.json", "0.2.20-dev.3", |m| sign(&key(7), m));
    assert_eq!(a.os_channel(), "stable");
    let c = a.os_with_local(a.os_check(&feed, "0.2.18"), &feed, "0.2.18", &[]).unwrap();
    assert_eq!(c.offer.map(|u| u.version), Some("0.2.20-dev.3".into()));
    a.exit_os();
}

#[test]
fn matrix_desktop_local_refused_build_stays_refused_after_a_restart() {
    let (w, a) = World::new("d-refused", "1.0.0");
    let feed = w.feed(&w.root.join("no-release.json"));
    w.local_os(&a, "Builds", "os/latest.json", "0.2.21", |m| sign(&key(8), m));
    let u = a.os_check_local(&feed, "0.2.18").unwrap().unwrap();
    let e = a.os_prepare(&feed, &u, &mut |_, _| {}).unwrap_err();
    a.os_refuse(&feed, &u, &e.to_string()).unwrap();
    a.exit_os();
    let (_, a2) = (0, Armory::with_parts(w.paths.clone(), common::sup(w.paths.clone(), SupSettings::default()), "1.0.0", Settings::default(), Arc::new(battalion_host::armory::DefaultFetcher { timeout_ms: 5000, allow_loopback_http: false })));
    assert_eq!(a2.os_check_local_detail(&feed, "0.2.18", &[]).unwrap().offer, None, "refused after a restart too");
    a2.exit_os();
}

// ================================ Phone OS ================================

#[test]
fn matrix_phone_channels_are_the_desktops_set() {
    let (_w, a) = World::new("p-chan", "0.1.22");
    assert_eq!(a.os_channels(), ["stable", "prerelease", "nightly"], "no paired PC: no local channel");
    a.set_os_channel("nightly").unwrap();
    a.set_os_channel("prerelease").unwrap();
    assert!(a.set_os_channel("local").is_err(), "local needs a paired PC (pc_source.rs matrix_phone_local_*)");
    a.exit_os();
}

#[test]
fn matrix_phone_sources_per_channel() {
    let s = ApkFeed { url: "https://g/bos-android-stable/bos-android.json".into(), allow_loopback_http: false };
    let p = ApkFeed { url: "https://g/bos-android-prerelease/bos-android.json".into(), allow_loopback_http: false };
    let pc = ApkFeed { url: "pc://a/v1/os/android.json".into(), allow_loopback_http: false };
    let pcn = ApkFeed { url: "pc://a/v1/os/android-nightly.json".into(), allow_loopback_http: false };
    let urls = |v: Vec<ApkSource>| v.into_iter().map(|x| (x.feed.url, x.required)).collect::<Vec<_>>();
    let (main, night) = (std::slice::from_ref(&pc), std::slice::from_ref(&pcn));
    assert_eq!(urls(apk_sources("stable", &s, Some(&p), main, night)), [(pc.url.clone(), false), (s.url.clone(), true)]);
    assert_eq!(urls(apk_sources("prerelease", &s, Some(&p), main, night)), [(pc.url.clone(), false), (s.url.clone(), true), (p.url.clone(), true)]);
    assert_eq!(urls(apk_sources("nightly", &s, Some(&p), main, night)), [(pc.url.clone(), false), (s.url.clone(), true), (p.url.clone(), true), (pcn.url.clone(), true)]);
    assert_eq!(urls(apk_sources("local", &s, Some(&p), main, night)), [(pc.url.clone(), true)]);
}

/// uc1_gap_phone_dev_build_is_never_offered_its_release flipped: the release X.Y.Z is offered over X.Y.Z-dev.N.
#[test]
fn matrix_phone_stable_release_is_offered_over_its_dev_build() {
    let (w, a) = World::new("p-dev", "0.1.24-dev.1");
    use battalion_host::armory::osupdate::version_code;
    let code = |v: &str| version_code(v).unwrap();
    let f = w.apk_feed("rel", "0.1.24", code("0.1.24"), b"release");
    let u = a.os_check_apk(&f, "0.1.24-dev.1").unwrap().expect("0.1.24 over 0.1.24-dev.1");
    assert_eq!(u.version, "0.1.24");
    // dev.2 over dev.1 (owner rule: iterations are <next>-dev.N, never a new release number), and never a lower code.
    assert!(a.os_check_apk(&w.apk_feed("d2", "0.1.24-dev.2", code("0.1.24-dev.2"), b"d2"), "0.1.24-dev.1").unwrap().is_some());
    assert!(a.os_check_apk(&w.apk_feed("same", "0.1.24-dev.2", code("0.1.24-dev.1"), b"s"), "0.1.24-dev.1").unwrap().is_none());
    // A phone on an old-rule build (0.1.22, code 122) takes the first new-rule build.
    assert!(a.os_check_apk(&w.apk_feed("first", "0.1.27-dev.1", code("0.1.27-dev.1"), b"f"), "0.1.22").unwrap().is_some());
}

#[test]
fn matrix_phone_stable_required_source_down_is_said_optional_pc_down_is_quiet() {
    let (w, a) = World::new("p-down", "0.1.22");
    let ok = w.apk_feed("ok", "0.1.23", 123, b"x");
    let c = a.os_check_apk_detail(&[ApkSource { feed: w.missing("pc.json"), required: false }, ApkSource { feed: ok, required: true }], "0.1.22").unwrap();
    assert_eq!(c.offer.map(|u| u.version), Some("0.1.23".into()));
    assert!(c.problems.is_empty(), "a PC with no build says nothing: {:?}", c.problems);
    let c = a.os_check_apk_detail(&[ApkSource { feed: w.apk_feed("pc", "0.1.22", 122, b"p"), required: false }, ApkSource { feed: w.missing("gh.json"), required: true }], "0.1.22").unwrap();
    assert_eq!(c.offer, None);
    assert_eq!(c.problems.len(), 1, "GitHub down is shown: {:?}", c.problems);
    assert!(a.os_check_apk_detail(&[ApkSource { feed: w.missing("a"), required: true }], "0.1.22").is_err());
}

#[test]
fn matrix_phone_prerelease_offers_the_newer_of_stable_and_prerelease() {
    let (w, a) = World::new("p-pre", "0.1.22");
    let s = w.apk_feed("s", "0.1.23", 12_399, b"s");
    let p = w.apk_feed("p", "0.1.24-dev.1", 12_401, b"p");
    let c = a.os_check_apk_detail(&apk_sources("prerelease", &s, Some(&p), &[], &[]), "0.1.22").unwrap();
    assert_eq!(c.offer.map(|u| u.version), Some("0.1.24-dev.1".into()));
    let c = a.os_check_apk_detail(&apk_sources("stable", &s, Some(&p), &[], &[]), "0.1.22").unwrap();
    assert_eq!(c.offer.map(|u| u.version), Some("0.1.23".into()), "stable never reads the pre-release feed");
    // No pre-release feed published yet: said, the stable answer stands.
    let c = a.os_check_apk_detail(&apk_sources("prerelease", &s, Some(&w.missing("none.json")), &[], &[]), "0.1.22").unwrap();
    assert_eq!(c.offer.map(|u| u.version), Some("0.1.23".into()));
    assert_eq!(c.problems.len(), 1);
}

#[test]
fn matrix_phone_nightly_reads_the_pcs_nightly_feed() {
    let (w, a) = World::new("p-nightly", "0.1.22");
    let s = w.apk_feed("s", "0.1.23", 12_399, b"s");
    let n = w.apk_feed("n", "0.1.24-dev.7", 12_407, b"n");
    let c = a.os_check_apk_detail(&apk_sources("nightly", &s, None, &[], std::slice::from_ref(&n)), "0.1.22").unwrap();
    assert_eq!(c.offer.map(|u| u.version), Some("0.1.24-dev.7".into()));
}

#[test]
fn matrix_phone_refused_build_is_remembered_and_a_new_build_is_offered() {
    let (w, a) = World::new("p-refused", "0.1.22");
    let f = w.apk_feed("s", "0.1.23", 12_399, b"wrong cert");
    let src = [ApkSource { feed: f.clone(), required: true }];
    let u = a.os_check_apk_detail(&src, "0.1.22").unwrap().offer.unwrap();
    a.os_refuse_apk(&u, "This update is not signed by the same publisher").unwrap();
    a.exit_os();
    let (_, a) = (0, Armory::with_parts(w.paths.clone(), common::sup(w.paths.clone(), SupSettings::default()), "0.1.22", Settings::default(), Arc::new(battalion_host::armory::DefaultFetcher { timeout_ms: 5000, allow_loopback_http: false })));
    let c = a.os_check_apk_detail(&src, "0.1.22").unwrap();
    assert_eq!(c.offer, None, "refused after a restart too");
    assert!(c.problems.iter().any(|p| p.contains("refused before")), "{:?}", c.problems);
    // A rebuilt APK of the same version (another sha256) is offered.
    let f2 = w.apk_feed("s", "0.1.23", 12_399, b"right cert");
    assert!(a.os_check_apk_detail(&[ApkSource { feed: f2, required: true }], "0.1.22").unwrap().offer.is_some());
    a.exit_os();
}

// ================================ Isolation (OS-TEST-ISOLATION-1) ================================

/// The matrix never runs an installer and never touches the owner's BattalionOS: every cell uses a throwaway home, and neither
/// this file, the harness scripts nor its CI workflow names the Windows Installer program, an MSI install, an APK install or a real home.
#[test]
fn matrix_isolation_harness_never_runs_an_installer_or_a_real_home() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // The words are built from parts so this test does not find itself.
    let banned = [["msi", "exec"].concat(), ["adb ", "install"].concat(), ["Start-Process ", "msi", "exec"].concat(), ["pm ", "install"].concat(), ["AppData/Local/Super", "iorSoft/BattalionOS"].concat()];
    for f in ["crates/battalion-host/tests/update_matrix.rs", "scripts/update-matrix.sh", "scripts/update-matrix.ps1", ".github/workflows/update-matrix.yml"] {
        let text = std::fs::read_to_string(root.join(f)).unwrap_or_else(|e| panic!("{f}: {e}"));
        for b in &banned {
            assert!(!text.contains(b.as_str()), "{f} names '{b}': the update matrix never installs anything (OS-TEST-ISOLATION-1)");
        }
    }
    // Each cell's home is a TestDir under the temp folder, never a BattalionOS home.
    let (w, a) = World::new("isolation", "1.0.0");
    assert!(w.paths.root().starts_with(w.root.path()), "{} is not inside its TestDir", w.paths.root().display());
    assert!(w.root.path().file_name().is_some_and(|n| n.to_string_lossy().starts_with("bos-matrix-isolation-")));
    a.exit_os();
}
