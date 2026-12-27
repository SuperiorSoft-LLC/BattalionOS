// SPDX-License-Identifier: MPL-2.0
//! PIN-FOLLOWS-SOURCE-1: an app taken from a source is pinned to that source's key, so that source's newer versions are
//! normal updates. An app already in the broken state (origin = source B, pinned key = source A's) is repaired once on load
//! from the origin's recorded key fingerprint. Temp homes and throwaway keys only (never the owner's BattalionOS).

use battalion_host::armory::{key_fingerprint, Armory, ArmoryError, Confirm, DefaultFetcher, Settings, UpdateOptions};
use battalion_host::state::Current;
use battalion_host::supervisor::{platform_key, Settings as SupSettings};
use battalion_host::Paths;
use ed25519_dalek::SigningKey;
use std::io::{Cursor, Write};
use std::path::Path;
use std::sync::Arc;

mod common;
#[path = "support/pc_mock.rs"]
#[allow(dead_code)]
mod pc_mock;
use pc_mock::{pub_b64, publish, sign};

fn file_url(p: &Path) -> String {
    let s = p.display().to_string().replace('\\', "/");
    if s.starts_with('/') { format!("file://{s}") } else { format!("file:///{s}") }
}

fn zip(id: &str, version: &str, schema: u32) -> Vec<u8> {
    let manifest = serde_json::json!({"manifest":1,"id":id,"name":id,"version":version,"contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},"state":{"schema":schema}});
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    w.start_file("app.json", o).unwrap();
    w.write_all(manifest.to_string().as_bytes()).unwrap();
    w.start_file("ui/index.html", o).unwrap();
    w.write_all(format!("<h1>{id} {version}</h1>").as_bytes()).unwrap();
    w.finish().unwrap().into_inner()
}

/// A release catalog the way a remote source serves it, as `file:` urls (absolute channel and package urls).
fn release(dir: &Path, id: &str, version: &str, key: &SigningKey) {
    let app = dir.join("apps").join(id);
    std::fs::create_dir_all(&app).unwrap();
    let platform = platform_key();
    let z = zip(id, version, 1);
    let file = app.join(format!("{id}-{version}.bosapp"));
    std::fs::write(&file, &z).unwrap();
    let feed = serde_json::json!({"version":version,"contract":1,"stateSchema":1,"platforms":{platform.clone():{
        "url":file_url(&file),"signature":sign(key,&z),"sha256":battalion_host::armory::sha256_hex(&z),"size":z.len()}}});
    std::fs::write(app.join("stable.json"), feed.to_string()).unwrap();
    let cat_path = dir.join("catalog.json");
    let mut cat: serde_json::Value = std::fs::read_to_string(&cat_path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(serde_json::json!({"schema":2,"apps":[]}));
    let apps = cat["apps"].as_array_mut().unwrap();
    apps.retain(|a| a["id"] != id);
    apps.push(serde_json::json!({"id":id,"name":id,"publisher":"SuperiorSoft","publicKey":pub_b64(key),"contract":{"min":1,"max":1},
        "channels":{"stable":file_url(&app.join("stable.json"))},"platforms":[platform]}));
    std::fs::write(&cat_path, cat.to_string()).unwrap();
}

fn armory(paths: &Paths, sources: Vec<String>) -> Armory {
    let sup = common::sup(paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() });
    Armory::with_parts(paths.clone(), sup, "1.0.0", Settings { sources, check_busy: false, ..Settings::default() }, Arc::new(DefaultFetcher { timeout_ms: 5_000, allow_loopback_http: false }))
}

fn version(paths: &Paths, id: &str) -> Option<String> {
    Current::load(&paths.current_json(id).unwrap()).unwrap().map(|c| c.version)
}

fn pinned(paths: &Paths, id: &str) -> String {
    Current::load(&paths.current_json(id).unwrap()).unwrap().unwrap().public_key
}

/// The Test version / switch offers the shell shows for each installed app (another publisher's key).
fn switches(a: &Armory) -> std::collections::BTreeMap<String, Vec<battalion_host::armory::SourceOffer>> {
    a.installed_offers(&a.catalog().unwrap()).into_iter().map(|(id, o)| (id, o.into_iter().filter(|o| !o.same_key).collect::<Vec<_>>())).filter(|(_, o)| !o.is_empty()).collect()
}

fn offered(a: &Armory, id: &str) -> Option<String> {
    // What the shell does before it draws the lists: read the catalog and each listed entry's feed.
    let l = a.catalog().unwrap();
    for e in &l.apps {
        let _ = a.offer(e, battalion_host::armory::default_channel(&e.app));
    }
    let _ = a.installed_offers(&l);
    a.installed().unwrap().into_iter().find(|x| x.id == id).unwrap().available
}


fn setup(name: &str) -> (common::TestDir, Paths, std::path::PathBuf, String, std::path::PathBuf, SigningKey, SigningKey) {
    let root = common::TestDir::new(&format!("bos-pinfollows-{name}"));
    let paths = Paths::new(root.join("home"));
    paths.ensure().unwrap();
    let rel = root.join("release");
    let src = file_url(&rel.join("catalog.json"));
    let dev = root.join("dev-local-repo");
    (root, paths, rel, src, dev, SigningKey::from_bytes(&[3; 32]), SigningKey::from_bytes(&[7; 32]))
}

#[test]
fn install_from_a_source_then_a_newer_one_there_is_a_normal_update() {
    let (_r, paths, rel, src, _dev, rk, _dk) = setup("plain");
    release(&rel, "armory", "1.0.0", &rk);
    let a = armory(&paths, vec![src]);
    a.install("armory", "stable").unwrap();
    assert_eq!(pinned(&paths, "armory"), pub_b64(&rk));
    release(&rel, "armory", "1.1.0", &rk);
    assert_eq!(offered(&a, "armory").as_deref(), Some("1.1.0"));
    a.update("armory", &UpdateOptions::default()).unwrap();
    assert_eq!(version(&paths, "armory").as_deref(), Some("1.1.0"));
}

#[test]
fn a_switch_pins_the_new_sources_key_and_its_newer_version_is_an_update() {
    let (_r, paths, rel, src, dev, rk, dk) = setup("switch");
    release(&rel, "armory", "1.0.0", &rk);
    let a = armory(&paths, vec![src]);
    a.install("armory", "stable").unwrap();
    publish(&dev, "armory", "armory", "1.1.0", &platform_key(), &zip("armory", "1.1.0", 1), &dk, &dk);
    a.link_local_repo("Dev local repo", &dev).unwrap();
    let fp = key_fingerprint(&pub_b64(&dk)).unwrap();
    a.switch_source("armory", "local:Dev local repo", &fp, &UpdateOptions::default()).unwrap();
    assert_eq!(pinned(&paths, "armory"), pub_b64(&dk));
    publish(&dev, "armory", "armory", "1.2.0", &platform_key(), &zip("armory", "1.2.0", 1), &dk, &dk);
    assert_eq!(offered(&a, "armory").as_deref(), Some("1.2.0"));
    assert!(a.check_update("armory", None).unwrap().newer);
    a.update("armory", &UpdateOptions::default()).unwrap();
    assert_eq!(version(&paths, "armory").as_deref(), Some("1.2.0"));
}

#[test]
fn an_app_already_pinned_to_the_old_sources_key_is_repaired_on_load_and_then_updates() {
    // The owner's state: installed from My apps (origin + Dev key signed 1.1.0), but current.json still pins the release key.
    let (_r, paths, rel, src, dev, rk, dk) = setup("repair");
    release(&rel, "armory", "1.0.0", &rk);
    let a = armory(&paths, vec![src]);
    a.install("armory", "stable").unwrap();
    publish(&dev, "armory", "armory", "1.1.0", &platform_key(), &zip("armory", "1.1.0", 1), &dk, &dk);
    a.link_local_repo("Dev local repo", &dev).unwrap();
    let fp = key_fingerprint(&pub_b64(&dk)).unwrap();
    a.switch_source("armory", "local:Dev local repo", &fp, &UpdateOptions::default()).unwrap();
    let cp = paths.current_json("armory").unwrap();
    let mut c = Current::load(&cp).unwrap().unwrap();
    c.public_key = pub_b64(&rk);
    battalion_host::store::write_json(&cp, &c).unwrap();
    publish(&dev, "armory", "armory", "1.2.0", &platform_key(), &zip("armory", "1.2.0", 1), &dk, &dk);
    let a = armory(&paths, vec![]);
    assert_eq!(a.installed().unwrap().into_iter().find(|x| x.id == "armory").unwrap().version, "1.1.0");
    assert_eq!(pinned(&paths, "armory"), pub_b64(&dk), "the pin follows the origin source that signed the installed version");
    assert_eq!(offered(&a, "armory").as_deref(), Some("1.2.0"));
    a.update("armory", &UpdateOptions::default()).unwrap();
    assert_eq!(version(&paths, "armory").as_deref(), Some("1.2.0"));
}

#[test]
fn an_origin_that_does_not_match_a_listed_key_never_moves_the_pin() {
    let (_r, paths, rel, src, _dev, rk, _dk) = setup("norepair");
    release(&rel, "armory", "1.0.0", &rk);
    let a = armory(&paths, vec![src]);
    a.install("armory", "stable").unwrap();
    let mp = paths.app_dir("armory").unwrap().join("armory.json");
    if let Ok(t) = std::fs::read_to_string(&mp) {
        let mut v: serde_json::Value = serde_json::from_str(&t).unwrap();
        v["origin"]["fingerprint"] = serde_json::json!("0000 0000 0000 0000");
        std::fs::write(&mp, v.to_string()).unwrap();
    }
    let _ = a.installed().unwrap();
    assert_eq!(pinned(&paths, "armory"), pub_b64(&rk));
}
