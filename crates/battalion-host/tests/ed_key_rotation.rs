// SPDX-License-Identifier: MPL-2.0
//! SIG-ROT-ED-1: an installed app's pinned Ed25519 publisher key changes only through a recorded rotation
//! (`publicKeyRotations` on the catalog entry, signed by the old key). Without one, KEY-MISMATCH-UPDATE-1 still refuses the
//! change (`KeyChanged`). Temp homes and throwaway keys only (never the owner's BattalionOS, never a real key).

use battalion_app_api::catalog::{KeyRotation, DEFAULT_SIG_ALG};
use battalion_host::armory::{Armory, ArmoryError, DefaultFetcher, Settings, UpdateOptions};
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
use pc_mock::{pub_b64, sign};

fn file_url(p: &Path) -> String {
    let s = p.display().to_string().replace('\\', "/");
    if s.starts_with('/') { format!("file://{s}") } else { format!("file:///{s}") }
}

fn zip(id: &str, version: &str) -> Vec<u8> {
    let manifest = serde_json::json!({"manifest":1,"id":id,"name":id,"version":version,"contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},"state":{"schema":1}});
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    w.start_file("app.json", o).unwrap();
    w.write_all(manifest.to_string().as_bytes()).unwrap();
    w.start_file("ui/index.html", o).unwrap();
    w.write_all(format!("<h1>{id} {version}</h1>").as_bytes()).unwrap();
    w.finish().unwrap().into_inner()
}

/// The release catalog lists `id` at `version` signed by `key`, with these Ed25519 rotation records.
fn release(dir: &Path, id: &str, version: &str, key: &SigningKey, rotations: &[KeyRotation]) {
    let app = dir.join("apps").join(id);
    std::fs::create_dir_all(&app).unwrap();
    let platform = platform_key();
    let z = zip(id, version);
    let file = app.join(format!("{id}-{version}.bosapp"));
    std::fs::write(&file, &z).unwrap();
    let feed = serde_json::json!({"version":version,"contract":1,"stateSchema":1,"platforms":{platform.clone():{
        "url":file_url(&file),"signature":sign(key,&z),"sha256":battalion_host::armory::sha256_hex(&z),"size":z.len()}}});
    std::fs::write(app.join("stable.json"), feed.to_string()).unwrap();
    let mut entry = serde_json::json!({"id":id,"name":id,"publisher":"Test","publicKey":pub_b64(key),"contract":{"min":1,"max":1},
        "channels":{"stable":file_url(&app.join("stable.json"))},"platforms":[platform]});
    if !rotations.is_empty() {
        entry["publicKeyRotations"] = serde_json::to_value(rotations).unwrap();
    }
    std::fs::write(dir.join("catalog.json"), serde_json::json!({"schema":2,"apps":[entry]}).to_string()).unwrap();
}

/// An Ed25519 rotation `old` -> `new` at `version`, minisign-signed by `by` (no post-quantum key in this world).
fn rotation(old: &SigningKey, new: &SigningKey, version: u32, by: &SigningKey) -> KeyRotation {
    let (prev_key, key) = (pub_b64(old), pub_b64(new));
    let msg = KeyRotation::message(DEFAULT_SIG_ALG, &prev_key, DEFAULT_SIG_ALG, &key, version, &prev_key);
    KeyRotation { alg: DEFAULT_SIG_ALG.into(), key, version, prev_alg: DEFAULT_SIG_ALG.into(), prev_key, signature: sign(by, &msg), signature_pq: String::new() }
}

fn armory(paths: &Paths, sources: Vec<String>) -> Armory {
    let sup = common::sup(paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() });
    Armory::with_parts(paths.clone(), sup, "1.0.0", Settings { sources, check_busy: false, ..Settings::default() }, Arc::new(DefaultFetcher { timeout_ms: 5_000, allow_loopback_http: false }))
}

fn current(paths: &Paths, id: &str) -> Current {
    Current::load(&paths.current_json(id).unwrap()).unwrap().unwrap()
}

struct World {
    /// The scratch folder, removed when this is dropped (also on a panic).
    _root: common::TestDir,
    paths: Paths,
    rel: std::path::PathBuf,
}
impl World {
    fn new(name: &str) -> World {
        let root = common::TestDir::new(&format!("bos-edrot-{name}"));
        let paths = Paths::new(root.join("home"));
        paths.ensure().unwrap();
        World { rel: root.join("release"), _root: root, paths }
    }
    fn armory(&self) -> Armory {
        armory(&self.paths, vec![file_url(&self.rel.join("catalog.json"))])
    }
}
#[test]
fn an_unrecorded_key_change_is_still_refused_and_a_recorded_rotation_updates_and_re_pins() {
    let w = World::new("update");
    let (old, new) = (SigningKey::from_bytes(&[3; 32]), SigningKey::from_bytes(&[9; 32]));
    release(&w.rel, "notes", "1.0.0", &old, &[]);
    let a = w.armory();
    a.install("notes", "stable").unwrap();
    assert_eq!(current(&w.paths, "notes").public_key.trim(), pub_b64(&old));

    // The publisher moved to a new key without a record: no update offered, the update refuses it (KEY-MISMATCH-UPDATE-1).
    release(&w.rel, "notes", "1.1.0", &new, &[]);
    assert!(!a.check_update("notes", None).unwrap().newer);
    assert!(matches!(a.update("notes", &UpdateOptions::default()), Err(ArmoryError::NeedsConfirm(battalion_host::armory::Confirm::DifferentSource { .. }))));
    // A record not signed by the pinned key (the new key vouching for itself) changes nothing.
    release(&w.rel, "notes", "1.1.0", &new, &[rotation(&old, &new, 2, &new)]);
    assert!(!a.check_update("notes", None).unwrap().newer);
    assert!(matches!(a.update("notes", &UpdateOptions::default()), Err(ArmoryError::NeedsConfirm(battalion_host::armory::Confirm::DifferentSource { .. }))));
    let cur = current(&w.paths, "notes");
    assert_eq!((cur.version.as_str(), cur.public_key.trim()), ("1.0.0", pub_b64(&old).as_str()));

    // Signed by the pinned key: offered, applied, and the app is pinned to the new key from now on.
    release(&w.rel, "notes", "1.1.0", &new, &[rotation(&old, &new, 2, &old)]);
    assert!(a.check_update("notes", None).unwrap().newer);
    a.update("notes", &UpdateOptions::default()).unwrap();
    let cur = current(&w.paths, "notes");
    assert_eq!((cur.version.as_str(), cur.public_key.trim()), ("1.1.0", pub_b64(&new).as_str()));

    // The next version under the new key is an ordinary update; a version back under the old key is a key change.
    release(&w.rel, "notes", "1.2.0", &new, &[]);
    a.update("notes", &UpdateOptions::default()).unwrap();
    assert_eq!(current(&w.paths, "notes").version, "1.2.0");
    release(&w.rel, "notes", "1.3.0", &old, &[rotation(&old, &new, 2, &old)]);
    assert!(matches!(a.update("notes", &UpdateOptions::default()), Err(ArmoryError::NeedsConfirm(battalion_host::armory::Confirm::DifferentSource { .. }))));
    assert_eq!(current(&w.paths, "notes").public_key.trim(), pub_b64(&new));
}

/// SIG-ROT-OS-1: after the publisher rotated its key (recorded), the installed list still shows the Update the update would
/// apply: the offer is read from the new key's feed, not missed (the cache is per key) and not a key mismatch. A stranger's
/// entry, or a record the pinned key did not sign, shows no Update.
#[test]
fn the_list_shows_update_after_a_recorded_publisher_rotation() {
    let w = World::new("badge");
    let (old, new, stranger) = (SigningKey::from_bytes(&[3; 32]), SigningKey::from_bytes(&[9; 32]), SigningKey::from_bytes(&[5; 32]));
    release(&w.rel, "notes", "1.0.0", &old, &[]);
    let a = w.armory();
    a.install("notes", "stable").unwrap();
    let listed = |a: &Armory| a.installed().unwrap().into_iter().find(|x| x.id == "notes").unwrap();

    // Another key vouching for itself: its feed is read (and cached under its key), yet the list offers nothing.
    release(&w.rel, "notes", "1.1.0", &stranger, &[rotation(&old, &stranger, 2, &stranger)]);
    assert!(!a.check_update("notes", None).unwrap().newer);
    a.feed(&a.find("notes").unwrap().app, "stable").unwrap();
    assert_eq!(listed(&a).available, None, "a stranger's key is no update");

    // A recorded rotation: the list shows the Update, the same one check_update offers, and the update applies it.
    release(&w.rel, "notes", "1.1.0", &new, &[rotation(&old, &new, 2, &old)]);
    assert!(a.check_update("notes", None).unwrap().newer);
    let row = listed(&a);
    assert_eq!((row.available.as_deref(), row.channel_version.as_deref(), row.needs.as_deref()), (Some("1.1.0"), Some("1.1.0"), None));
    a.update("notes", &UpdateOptions::default()).unwrap();
    let row = listed(&a);
    assert_eq!((row.version.as_str(), row.available.as_deref()), ("1.1.0", None));
}

/// SIG-ROT-OS-1: rolling back after a rotated update goes back to the old version but keeps the NEW pinned key (and its
/// rotation version): the pin never moves backward, so the old key cannot sign an update in again.
#[test]
fn a_rollback_after_a_rotated_update_keeps_the_new_key() {
    use battalion_host::armory::sig::ed_pin;
    let w = World::new("rollback");
    let (old, new) = (SigningKey::from_bytes(&[3; 32]), SigningKey::from_bytes(&[9; 32]));
    release(&w.rel, "notes", "1.0.0", &old, &[]);
    let a = w.armory();
    a.install("notes", "stable").unwrap();
    release(&w.rel, "notes", "1.1.0", &new, &[rotation(&old, &new, 2, &old)]);
    a.update("notes", &UpdateOptions::default()).unwrap();
    assert_eq!(ed_pin(&w.paths, &pub_b64(&new)).unwrap().version, 2);

    let back = a.rollback("notes").unwrap();
    assert_eq!((back.from.as_str(), back.to.as_str()), ("1.1.0", "1.0.0"));
    let cur = current(&w.paths, "notes");
    assert_eq!((cur.version.as_str(), cur.public_key.trim()), ("1.0.0", pub_b64(&new).as_str()), "the old version under the new key");
    assert_eq!(ed_pin(&w.paths, &pub_b64(&new)).unwrap().version, 2, "the rotation version is not lowered");

    // The old key cannot sign an update in, record or not; the new key's version is offered and applies.
    release(&w.rel, "notes", "1.2.0", &old, &[rotation(&old, &new, 2, &old)]);
    assert!(!a.check_update("notes", None).unwrap().newer);
    assert!(matches!(a.update("notes", &UpdateOptions::default()), Err(ArmoryError::NeedsConfirm(battalion_host::armory::Confirm::DifferentSource { .. }))));
    release(&w.rel, "notes", "1.1.0", &new, &[rotation(&old, &new, 2, &old)]);
    assert!(a.check_update("notes", None).unwrap().newer);
    a.update("notes", &UpdateOptions::default()).unwrap();
    let cur = current(&w.paths, "notes");
    assert_eq!((cur.version.as_str(), cur.public_key.trim()), ("1.1.0", pub_b64(&new).as_str()));
}
