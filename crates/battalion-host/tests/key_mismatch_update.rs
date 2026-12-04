// SPDX-License-Identifier: MPL-2.0
//! KEY-MISMATCH-UPDATE-1: an app installed from a release catalog (release key) next to a linked Dev local repo that publishes
//! newer versions under its own test key. "Update" only ever comes from the pinned publisher; the Dev version is an explicit,
//! fingerprint-confirmed source switch that re-pins and keeps the app's data; switching back to the release is the same call.
//! Temp homes and throwaway keys only (never the owner's BattalionOS).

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

struct World {
    root: std::path::PathBuf,
    paths: Paths,
    rel_dir: std::path::PathBuf,
    rel_src: String,
    dev: std::path::PathBuf,
    rel_key: SigningKey,
    dev_key: SigningKey,
}

impl World {
    fn new(name: &str) -> World {
        let root = std::env::temp_dir().join(format!("bos-keymismatch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::new(root.join("home"));
        paths.ensure().unwrap();
        let rel_dir = root.join("release");
        let rel_src = file_url(&rel_dir.join("catalog.json"));
        World { dev: root.join("dev-local-repo"), root, paths, rel_dir, rel_src, rel_key: SigningKey::from_bytes(&[3; 32]), dev_key: SigningKey::from_bytes(&[7; 32]) }
    }
    /// Installed from the release catalog at `version`, the Dev repo linked with `dev_version` under the test key.
    fn installed_from_release(&self, id: &str, version: &str, dev_version: &str) -> Armory {
        release(&self.rel_dir, id, version, &self.rel_key);
        let a = armory(&self.paths, vec![self.rel_src.clone()]);
        a.install(id, "stable").unwrap();
        publish(&self.dev, id, id, dev_version, &platform_key(), &zip(id, dev_version, 1), &self.dev_key, &self.dev_key);
        a.link_local_repo("Dev local repo", &self.dev).unwrap();
        a
    }
    fn data_file(&self, id: &str) -> std::path::PathBuf {
        let d = self.paths.data_dir(id).unwrap();
        std::fs::create_dir_all(&d).unwrap();
        d.join("notes.txt")
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn the_owners_case_no_update_is_offered_that_the_pin_would_refuse() {
    // The release catalog does not list the app right now; the Dev repo does, under its test key (the bug: "Update 1.1.0").
    let w = World::new("owner");
    w.installed_from_release("armory", "1.0.0", "1.1.0");
    let a = armory(&w.paths, vec![]);
    assert_eq!(offered(&a, "armory"), None, "no Update from another publisher");
    assert!(!a.check_update("armory", None).unwrap().newer);
    assert!(matches!(a.update("armory", &UpdateOptions::default()), Err(ArmoryError::KeyChanged)), "the pin still refuses it");
    let sw = switches(&a);
    let o = &sw["armory"][0];
    assert_eq!((o.source.as_str(), o.version.as_deref(), o.newer, o.same_key, o.from_local_repo), ("local:Dev local repo", Some("1.1.0"), true, false, true));
    assert_eq!(o.fingerprint, key_fingerprint(&pub_b64(&w.dev_key)));
    assert_eq!(o.channel, "stable");
}

#[test]
fn same_key_update_is_shown_and_applied_even_when_a_dev_repo_has_a_newer_one() {
    let w = World::new("same");
    let a = w.installed_from_release("blog", "0.3.3", "0.4.1");
    release(&w.rel_dir, "blog", "0.3.4", &w.rel_key);
    assert_eq!(offered(&a, "blog").as_deref(), Some("0.3.4"), "the release's own update, not the Dev 0.4.1");
    assert!(a.check_update("blog", None).unwrap().newer);
    a.update("blog", &UpdateOptions::default()).unwrap();
    assert_eq!(version(&w.paths, "blog").as_deref(), Some("0.3.4"));
    assert_eq!(pinned(&w.paths, "blog"), pub_b64(&w.rel_key));
    assert_eq!(offered(&a, "blog"), None);
    // The Dev version is still there, as a switch (it is shadowed by the release entry, so only `others` holds it).
    let sw = switches(&a);
    assert_eq!(sw["blog"][0].version.as_deref(), Some("0.4.1"));
}

#[test]
fn different_key_test_version_confirm_repins_then_updates_then_switches_back_to_release() {
    let w = World::new("switch");
    let a = w.installed_from_release("calendar", "0.2.1", "0.3.0");
    std::fs::write(w.data_file("calendar"), "kept").unwrap();
    let dev_fp = key_fingerprint(&pub_b64(&w.dev_key)).unwrap();
    let rel_fp = key_fingerprint(&pub_b64(&w.rel_key)).unwrap();

    // Different key: no Update; the Test version action is offered.
    assert_eq!(offered(&a, "calendar"), None);
    let sw = switches(&a);
    let o = sw["calendar"].iter().find(|o| o.source == "local:Dev local repo").unwrap();
    assert!(o.newer && !o.same_key && o.version.as_deref() == Some("0.3.0"));

    // The confirm must carry the fingerprint the person saw: none or another one changes nothing and names the real one.
    match a.switch_source("calendar", "local:Dev local repo", "", &UpdateOptions::default()) {
        Err(ArmoryError::NeedsConfirm(Confirm::ReplacesPublisher { fingerprint, .. })) => assert_eq!(fingerprint, dev_fp),
        r => panic!("{r:?}"),
    }
    assert!(matches!(a.switch_source("calendar", "local:Dev local repo", &rel_fp, &UpdateOptions::default()), Err(ArmoryError::NeedsConfirm(_))));
    assert_eq!(version(&w.paths, "calendar").as_deref(), Some("0.2.1"));
    assert_eq!(pinned(&w.paths, "calendar"), pub_b64(&w.rel_key));

    // Confirmed: installed from the Dev repo, re-pinned to its key, data kept.
    let u = a.switch_source("calendar", "local:Dev local repo", &dev_fp, &UpdateOptions::default()).unwrap();
    assert_eq!((u.from.as_str(), u.to.as_str()), ("0.2.1", "0.3.0"));
    assert_eq!(version(&w.paths, "calendar").as_deref(), Some("0.3.0"));
    assert_eq!(pinned(&w.paths, "calendar"), pub_b64(&w.dev_key));
    assert_eq!(std::fs::read_to_string(w.data_file("calendar")).unwrap(), "kept");

    // Update works afterwards, from the Dev repo (now the pinned publisher), even with the release listed first.
    publish(&w.dev, "calendar", "calendar", "0.3.1", &platform_key(), &zip("calendar", "0.3.1", 1), &w.dev_key, &w.dev_key);
    assert_eq!(offered(&a, "calendar").as_deref(), Some("0.3.1"));
    a.update("calendar", &UpdateOptions::default()).unwrap();
    assert_eq!(version(&w.paths, "calendar").as_deref(), Some("0.3.1"));

    // Switch back to the release (an older version): offered as a switch, confirmed with the release fingerprint.
    let sw = switches(&a);
    let back = sw["calendar"].iter().find(|o| o.source == w.rel_src).expect("the release is offered as a switch");
    assert!(!back.newer && !back.same_key && back.version.as_deref() == Some("0.2.1"));
    let u = a.switch_source("calendar", &w.rel_src, &rel_fp, &UpdateOptions::default()).unwrap();
    assert_eq!(u.to, "0.2.1");
    assert_eq!(pinned(&w.paths, "calendar"), pub_b64(&w.rel_key));
    assert_eq!(std::fs::read_to_string(w.data_file("calendar")).unwrap(), "kept");
    assert_eq!(offered(&a, "calendar"), None, "the Dev 0.3.1 is no Update again");
    release(&w.rel_dir, "calendar", "0.2.2", &w.rel_key);
    assert_eq!(offered(&a, "calendar").as_deref(), Some("0.2.2"));
    a.update("calendar", &UpdateOptions::default()).unwrap();
    assert_eq!(version(&w.paths, "calendar").as_deref(), Some("0.2.2"));
}

#[test]
fn a_switch_to_the_same_version_or_a_lower_state_schema_is_refused_and_changes_nothing() {
    let w = World::new("refuse");
    let a = w.installed_from_release("files", "1.0.0", "1.0.0");
    let fp = key_fingerprint(&pub_b64(&w.dev_key)).unwrap();
    assert!(matches!(a.switch_source("files", "local:Dev local repo", &fp, &UpdateOptions::default()), Err(ArmoryError::UpToDate(_))));
    // A release on state schema 2, then a Dev version on schema 1: the older schema may not read the newer state.
    let z = zip("files", "1.1.0", 2);
    let app = w.rel_dir.join("apps/files");
    let file = app.join("files-1.1.0.bosapp");
    std::fs::write(&file, &z).unwrap();
    let feed = serde_json::json!({"version":"1.1.0","contract":1,"stateSchema":2,"platforms":{platform_key():{
        "url":file_url(&file),"signature":sign(&w.rel_key,&z),"sha256":battalion_host::armory::sha256_hex(&z),"size":z.len()}}});
    std::fs::write(app.join("stable.json"), feed.to_string()).unwrap();
    a.update("files", &UpdateOptions::default()).unwrap();
    publish(&w.dev, "files", "files", "1.2.0", &platform_key(), &zip("files", "1.2.0", 1), &w.dev_key, &w.dev_key);
    assert!(matches!(a.switch_source("files", "local:Dev local repo", &fp, &UpdateOptions::default()), Err(ArmoryError::SchemaBump { from: 2, to: 1 })));
    assert_eq!(version(&w.paths, "files").as_deref(), Some("1.1.0"));
    assert_eq!(pinned(&w.paths, "files"), pub_b64(&w.rel_key));
}
