// SPDX-License-Identifier: MPL-2.0
//! UNIFY-7: the `latest.json` platform keys are ADDITIVE (`docs/unify.md` 8.4). An OS build already out there (the owner runs
//! 0.2.21-dev.9) reads the feed forever with the parser it shipped with, so the new feed must still parse there and still install;
//! and the old feed must still work with this build (the rollback of a feed is publishing the previous `latest.json` again).
//!
//! `Dev9Latest` below is a FROZEN copy of what every client since BOS-30 (e795029) parses `latest.json` into, with the platform
//! lookup it does (`<key>-msi`, then `<key>`). It is not this build's code on purpose: this build may grow, the old one never will.

use battalion_host::armory::osupdate::OsFeed;
use battalion_host::armory::{Armory, ArmoryError, Settings};
use battalion_host::osupdate::{feed_compat_problems, platform_entry, PLATFORM_KEYS};
use battalion_host::supervisor::Settings as SupSettings;
use battalion_host::Paths;
use blake2::{Blake2b512, Digest};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

mod common;

/// The BOS-30 `Latest` / `LatestPlatform`, as 0.2.21-dev.9 has them (fields it does not know are ignored by serde).
#[derive(serde::Deserialize)]
#[allow(dead_code)]
struct Dev9Latest {
    version: String,
    #[serde(default)]
    notes: String,
    platforms: BTreeMap<String, Dev9Platform>,
}
#[derive(serde::Deserialize)]
struct Dev9Platform {
    url: String,
    #[allow(dead_code)]
    signature: String,
}
fn dev9_read(text: &str, key: &str) -> Result<String, String> {
    let l: Dev9Latest = serde_json::from_str(text).map_err(|e| e.to_string())?;
    l.platforms.get(&format!("{key}-msi")).or_else(|| l.platforms.get(key)).map(|p| p.url.clone()).ok_or_else(|| format!("no platform {key}"))
}

const KEY_ID: [u8; 8] = [9, 8, 7, 6, 5, 4, 3, 2];
fn b64(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(data)
}
fn key() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}
fn pubkey(sk: &SigningKey) -> String {
    let mut b = b"Ed".to_vec();
    b.extend_from_slice(&KEY_ID);
    b.extend_from_slice(sk.verifying_key().as_bytes());
    b64(format!("untrusted comment: test\n{}\n", b64(&b)).as_bytes())
}
fn sign(sk: &SigningKey, data: &[u8]) -> String {
    let hash = Blake2b512::digest(data);
    let sig = sk.sign(&hash).to_bytes();
    let mut bin = b"ED".to_vec();
    bin.extend_from_slice(&KEY_ID);
    bin.extend_from_slice(&sig);
    let mut g = sig.to_vec();
    g.extend_from_slice(b"t");
    let global = sk.sign(&g).to_bytes();
    b64(format!("untrusted comment: test\n{}\ntrusted comment: t\n{}\n", b64(&bin), b64(&global)).as_bytes())
}
fn file_url(p: &Path) -> String {
    let s = p.display().to_string().replace('\\', "/");
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

/// A temp feed folder (never the owner's) with one signed artefact per platform.
struct Feed {
    root: common::TestDir,
    paths: Paths,
}
impl Feed {
    fn new(name: &str) -> Feed {
        let root = common::TestDir::new(&format!("bos-unify7-{name}"));
        let paths = Paths::new(root.join("home"));
        paths.ensure().unwrap();
        Feed { root, paths }
    }
    fn armory(&self) -> Armory {
        let sup = common::sup(self.paths.clone(), SupSettings { kill_wait_ms: 5_000, auto_restart: false, ..Default::default() });
        Armory::with_parts(self.paths.clone(), sup, "1.0.0", Settings::default(), Arc::new(battalion_host::armory::DefaultFetcher { timeout_ms: 5000, allow_loopback_http: false }))
    }
    fn artefact(&self, name: &str) -> Value {
        let bytes = format!("pretend {name}").into_bytes();
        let p = self.root.join(name);
        std::fs::write(&p, &bytes).unwrap();
        json!({"signature": sign(&key(), &bytes), "url": file_url(&p)})
    }
    /// The feed as the release writer makes it after UNIFY-7: the Windows key as before, plus `windows-x86_64-msi` and every
    /// other platform key, plus fields an old client never heard of.
    fn new_format(&self, ver: &str) -> Value {
        let win = self.artefact("BattalionOS.msi");
        json!({
            "version": ver, "notes": "n", "pub_date": "2026-12-11T00:00:00Z",
            "platforms": {
                "windows-x86_64": win, "windows-x86_64-msi": win,
                "darwin-universal": self.artefact("BattalionOS.app.tar.gz"),
                "linux-x86_64": self.artefact("BattalionOS.AppImage"),
                "android-aarch64": self.artefact("BattalionOS.apk"),
            },
            "modules": [], "publicKeyRotations": []
        })
    }
    /// The feed every release wrote before UNIFY-7.
    fn old_format(&self, ver: &str) -> Value {
        json!({"version": ver, "notes": "n", "pub_date": "2026-11-24T00:00:00Z", "platforms": {"windows-x86_64": self.artefact("BattalionOS.msi")}})
    }
    fn write(&self, latest: &Value) -> OsFeed {
        let f = self.root.join("latest.json");
        std::fs::write(&f, latest.to_string()).unwrap();
        OsFeed { url: file_url(&f), pubkey: pubkey(&key()), platform: "windows-x86_64".into() }
    }
}

#[test]
fn a_dev9_client_reads_the_new_feed_and_still_installs() {
    let w = Feed::new("dev9");
    let latest = w.new_format("0.2.22");
    assert!(feed_compat_problems(&latest).is_empty(), "{:?}", feed_compat_problems(&latest));
    // The frozen dev.9 parser reads it and picks the MSI.
    let url = dev9_read(&latest.to_string(), "windows-x86_64").expect("a dev.9 client reads the new feed");
    assert!(url.ends_with("BattalionOS.msi"), "{url}");
    // And the install path (check -> download -> signature -> stage) takes it, from a dev.9 version.
    let feed = w.write(&latest);
    let a = w.armory();
    let upd = a.os_check(&feed, "0.2.21-dev.9").unwrap().expect("0.2.22 is newer than 0.2.21-dev.9");
    assert_eq!(upd.version, "0.2.22");
    let (msi, _) = a.os_prepare(&feed, &upd, &mut |_, _| {}).expect("verified and staged");
    assert_eq!(std::fs::read(&msi).unwrap(), b"pretend BattalionOS.msi");
    // Each new key reaches its own artefact.
    for (k, file) in [("linux-x86_64", "BattalionOS.AppImage"), ("darwin-universal", "BattalionOS.app.tar.gz"), ("android-aarch64", "BattalionOS.apk")] {
        let mut f = feed.clone();
        f.platform = k.into();
        let u = a.os_check(&f, "0.2.21-dev.9").unwrap().unwrap();
        assert!(u.url.ends_with(file), "{k}: {}", u.url);
    }
    a.exit_os();
}

#[test]
fn rollback_the_old_feed_still_updates_this_build_and_old_ones() {
    // Rolling the feed back = publishing the previous latest.json again: both an old client and this build read it.
    let w = Feed::new("rollback");
    let latest = w.old_format("0.2.22");
    assert!(feed_compat_problems(&latest).is_empty());
    assert!(dev9_read(&latest.to_string(), "windows-x86_64").is_ok());
    let feed = w.write(&latest);
    let a = w.armory();
    let upd = a.os_check(&feed, "0.2.21-dev.9").unwrap().unwrap();
    assert!(a.os_prepare(&feed, &upd, &mut |_, _| {}).is_ok());
    a.exit_os();
}

#[test]
fn an_entry_an_old_client_cannot_parse_is_caught_before_it_is_published() {
    // An APK entry in the Android feed's shape (sha256, no signature) would fail the WHOLE feed for every old client.
    let w = Feed::new("compat");
    let mut latest = w.new_format("0.2.22");
    latest["platforms"]["android-aarch64"] = json!({"url": "https://x/a.apk", "sha256": "00"});
    assert!(dev9_read(&latest.to_string(), "windows-x86_64").is_err(), "the frozen dev.9 parser refuses the whole feed");
    let p = feed_compat_problems(&latest);
    assert!(p.iter().any(|m| m.contains("android-aarch64") && m.contains("signature")), "{p:?}");
    // Dropping the Windows key is caught too.
    let mut latest = w.new_format("0.2.22");
    latest["platforms"].as_object_mut().unwrap().remove("windows-x86_64");
    assert!(feed_compat_problems(&latest).iter().any(|m| m.contains("windows-x86_64")));
    assert_eq!(PLATFORM_KEYS[0], "windows-x86_64");
}

#[test]
fn a_signature_by_another_key_is_refused_under_every_platform_key() {
    let w = Feed::new("sig");
    let mut latest = w.new_format("0.2.22");
    latest["platforms"]["windows-x86_64-msi"]["signature"] = json!(sign(&SigningKey::from_bytes(&[8; 32]), b"pretend BattalionOS.msi"));
    let feed = w.write(&latest);
    let a = w.armory();
    let upd = a.os_check(&feed, "0.2.21-dev.9").unwrap().unwrap();
    let e = a.os_prepare(&feed, &upd, &mut |_, _| {}).unwrap_err();
    assert!(matches!(e, ArmoryError::BadSignature(_)), "{e}");
    let m: BTreeMap<String, u8> = BTreeMap::from([("windows-x86_64-msi".into(), 1)]);
    assert_eq!(platform_entry(&m, "windows-x86_64"), Some(&1));
    a.exit_os();
}
