// SPDX-License-Identifier: MPL-2.0
//! BOS-ARMORY-APP-1: the Armory as an app. `armory.manage` is held only by an app signed with the OS publisher key (refused
//! at install on every path otherwise); the bundled copy installs on first start, is put back when missing or broken,
//! "Repair" replaces it, and it updates itself from its catalog entry like any app, in the same process.

use battalion_host::armory::devicekey::DeviceKey;
use battalion_host::armory::pack::{pack, PackOptions};
use battalion_host::armory::{Armory, ArmoryError, FolderOptions, RemoveOptions, Settings, UpdateOptions};
use battalion_host::state::Current;
use battalion_host::supervisor::{platform_key, Settings as SupSettings};
use battalion_host::Paths;
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod common;

const MANAGE: &str = "armory.manage";

fn tmp(name: &str) -> common::TestDir {
    common::TestDir::new(&format!("bos-armory-app-{name}"))
}
fn file_url(p: &Path) -> String {
    let s = p.display().to_string().replace('\\', "/");
    if s.starts_with('/') { format!("file://{s}") } else { format!("file:///{s}") }
}

/// An unpacked page app `id` at `version` asking for `perms`.
fn app_folder(root: &Path, id: &str, version: &str, perms: &[&str]) -> PathBuf {
    let d = root.join(format!("src-{id}-{version}"));
    std::fs::create_dir_all(&d).unwrap();
    let m = serde_json::json!({"manifest": 1, "id": id, "name": "Armory", "version": version, "publisher": "BattalionOS", "contract": {"min": 1, "max": 1}, "ui": {"entry": "index.html"}, "permissions": perms});
    std::fs::write(d.join("app.json"), m.to_string()).unwrap();
    std::fs::write(d.join("index.html"), format!("<p>{id} {version}</p>")).unwrap();
    d
}

/// Pack it for this platform with `key` into `out` (the files `bundled/` or a feed folder holds).
fn packed(root: &Path, out: &Path, id: &str, version: &str, perms: &[&str], key: &DeviceKey) -> battalion_host::armory::pack::Packed {
    let mut o = PackOptions::new(app_folder(root, id, version, perms), out);
    o.platforms = vec![platform_key()];
    o.base_url = Some(file_url(out));
    pack(&o, key).unwrap()
}

fn armory(paths: &Paths, os_key: Option<&DeviceKey>) -> Armory {
    let sup = common::sup(paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() });
    let a = Armory::with_parts(paths.clone(), sup, "1.0.0", Settings::load(paths), Arc::new(battalion_host::armory::DefaultFetcher { timeout_ms: 5000, allow_loopback_http: false }));
    if let Some(k) = os_key {
        // The host gives the key as tauri.conf.json holds it: base64 of the whole .pub file.
        use base64::Engine;
        a.trust_os_key(&base64::engine::general_purpose::STANDARD.encode(format!("untrusted comment: minisign public key\n{}\n", k.public_line())));
    }
    a
}

fn home(root: &Path) -> Paths {
    let p = Paths::new(root.join("home"));
    p.ensure().unwrap();
    p
}
fn version_of(paths: &Paths, id: &str) -> Option<String> {
    Current::load(&paths.current_json(id).unwrap()).unwrap().map(|c| c.version)
}

/// A catalog (a `file:` source in os.json) listing app `id` from `feed_dir`'s catalog-entry.json.
fn catalog_with(paths: &Paths, feed_dir: &Path) {
    let entry: serde_json::Value = serde_json::from_slice(&std::fs::read(feed_dir.join("catalog-entry.json")).unwrap()).unwrap();
    let cat = feed_dir.join("catalog.json");
    std::fs::write(&cat, serde_json::json!({"schema": 2, "apps": [entry]}).to_string()).unwrap();
    std::fs::write(paths.os_json(), serde_json::json!({"armory": {"sources": [file_url(&cat)]}}).to_string()).unwrap();
}

#[test]
fn armory_manage_is_refused_at_install_unless_the_os_key_signed_it() {
    let root = tmp("gate");
    let paths = home(&root);
    let os = DeviceKey::generate().unwrap();
    let other = DeviceKey::generate().unwrap();
    let a = armory(&paths, Some(&os));
    let yes = FolderOptions { allow_unsigned: true, replace_catalog: true };
    // TRUST-1: not refused for its source: the person is asked to accept that app from that source; nothing is installed.
    let privileged = |e: ArmoryError| assert!(matches!(&e, ArmoryError::NeedsConfirm(battalion_host::armory::Confirm::DifferentSource { .. })), "{e}");
    // Package file signed with another key, even agreed to as "unsigned local": refused.
    let p = packed(&root, &root.join("other"), "evil-armory", "1.0.0", &[MANAGE], &other);
    privileged(a.install_from_path(&p.packages[0], &yes).unwrap_err());
    // An unpacked folder (no signature at all): refused.
    privileged(a.install_from_path(&app_folder(&root, "evil-two", "1.0.0", &[MANAGE, "files.user"]), &yes).unwrap_err());
    // A catalog entry with another key: refused at the same check.
    catalog_with(&paths, &root.join("other"));
    privileged(armory(&paths, Some(&os)).install("evil-armory", "stable").unwrap_err());
    assert_eq!(version_of(&paths, "evil-armory"), None, "nothing half installed");
    // No OS key given at all (a host that names none): nobody may hold it, the OS key's own package included.
    let p = packed(&root, &root.join("os"), "armory", "1.0.0", &[MANAGE], &os);
    privileged(armory(&paths, None).install_from_path(&p.packages[0], &yes).unwrap_err());
    // The same app without the permission installs as any local app.
    let plain = packed(&root, &root.join("plain"), "plain-app", "1.0.0", &[], &other);
    a.install_from_path(&plain.packages[0], &yes).unwrap();
    assert!(!a.holds_privileged("plain-app", MANAGE));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn the_bundled_copy_installs_on_first_start_and_is_kept_after() {
    let root = tmp("first");
    let paths = home(&root);
    let os = DeviceKey::generate().unwrap();
    let bundled = root.join("bundled");
    packed(&root, &bundled, "armory", "1.0.0", &[MANAGE, "files.user"], &os);
    let a = armory(&paths, Some(&os));
    assert_eq!(a.bundled_in(&bundled).len(), 1);
    let r = a.ensure_bundled(&bundled);
    let out = r[0].1.as_ref().unwrap();
    assert_eq!((out.id.as_str(), out.version.as_str(), out.action), ("armory", "1.0.0", "installed"));
    assert!(a.holds_privileged("armory", MANAGE), "signed by the OS key and asks for it");
    assert!(a.local_install("armory").is_none(), "not marked Local: it came with the OS");
    assert_eq!(a.installed().unwrap().iter().find(|x| x.id == "armory").unwrap().channel.as_deref(), Some("stable"));
    // The next start: whole and as new, so nothing is done.
    assert_eq!(a.ensure_bundled(&bundled)[0].1.as_ref().unwrap().action, "kept");
    // A bundled copy signed with another key is never installed.
    let other_dir = root.join("bundled-other");
    packed(&root, &other_dir, "armory", "1.0.0", &[MANAGE], &DeviceKey::generate().unwrap());
    let fresh = home(&root.join("second"));
    assert!(armory(&fresh, Some(&os)).ensure_bundled(&other_dir)[0].1.is_err());
    assert_eq!(version_of(&fresh, "armory"), None);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_missing_or_broken_armory_is_put_back_and_repair_replaces_it() {
    let root = tmp("repair");
    let paths = home(&root);
    let os = DeviceKey::generate().unwrap();
    let bundled = root.join("bundled");
    packed(&root, &bundled, "armory", "1.0.0", &[MANAGE], &os);
    let a = armory(&paths, Some(&os));
    a.ensure_bundled(&bundled);
    let data = paths.data_dir("armory").unwrap();
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("prefs.json"), "{}").unwrap();
    // Broken: its files are gone. The next start puts it back.
    std::fs::remove_dir_all(paths.content_dir("armory", "1.0.0").unwrap()).unwrap();
    assert!(!a.is_whole("armory"));
    assert_eq!(a.ensure_bundled(&bundled)[0].1.as_ref().unwrap().action, "installed");
    assert!(a.is_whole("armory") && a.holds_privileged("armory", MANAGE));
    // Removed by the person: the next start installs it again (it boots with the OS).
    a.remove("armory", &RemoveOptions::default()).unwrap();
    assert_eq!(version_of(&paths, "armory"), None);
    assert_eq!(a.ensure_bundled(&bundled)[0].1.as_ref().unwrap().action, "installed");
    // Repair, whole or not: the bundled copy replaces it. The data stays.
    let r = a.repair_bundled(&bundled, "armory").unwrap();
    assert_eq!((r.action, r.from.as_deref()), ("installed", Some("1.0.0")));
    std::fs::write(paths.current_json("armory").unwrap(), "not json").unwrap();
    a.repair_bundled(&bundled, "armory").unwrap();
    assert!(a.is_whole("armory"));
    assert!(data.join("prefs.json").is_file(), "the app's data survives a repair");
    // Nothing bundled for that id: a plain error, nothing touched.
    assert!(a.repair_bundled(&bundled, "files").unwrap_err().to_string().contains("no copy"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn the_armory_updates_itself_from_its_catalog_entry_and_a_newer_one_is_kept() {
    let root = tmp("self");
    let paths = home(&root);
    let os = DeviceKey::generate().unwrap();
    let bundled = root.join("bundled");
    packed(&root, &bundled, "armory", "1.0.0", &[MANAGE], &os);
    let a = armory(&paths, Some(&os));
    a.ensure_bundled(&bundled);
    // Its own feed entry, 1.0.1, signed with the OS key: an ordinary app update (no restart of anything but the app).
    let feed = root.join("feed");
    packed(&root, &feed, "armory", "1.0.1", &[MANAGE], &os);
    catalog_with(&paths, &feed);
    let a = armory(&paths, Some(&os));
    let pid = std::process::id();
    let u = a.update("armory", &UpdateOptions::default()).unwrap();
    assert_eq!((u.from.as_str(), u.to.as_str()), ("1.0.0", "1.0.1"));
    assert_eq!(std::process::id(), pid);
    assert!(a.holds_privileged("armory", MANAGE));
    assert!(paths.content_dir("armory", "1.0.1").unwrap().join("index.html").is_file());
    // The next start keeps the newer one (the bundled 1.0.0 is older).
    assert_eq!(a.ensure_bundled(&bundled)[0].1.as_ref().unwrap().action, "kept");
    assert_eq!(version_of(&paths, "armory").as_deref(), Some("1.0.1"));
    // A feed signed by another key cannot take it over: the OS key is pinned.
    let evil = root.join("evil");
    packed(&root, &evil, "armory", "1.0.2", &[MANAGE], &DeviceKey::generate().unwrap());
    catalog_with(&paths, &evil);
    let e = armory(&paths, Some(&os)).update("armory", &UpdateOptions::default()).unwrap_err();
    assert!(matches!(e, ArmoryError::NeedsConfirm(battalion_host::armory::Confirm::DifferentSource { .. })), "TRUST-1: asks, never takes it over silently: {e}");
    assert_eq!(version_of(&paths, "armory").as_deref(), Some("1.0.1"));
    // An older install is brought up to the bundled copy through the update switch (rollback still works).
    let older = home(&root.join("older"));
    let b2 = root.join("bundled-2");
    packed(&root, &root.join("b-old"), "armory", "0.9.0", &[MANAGE], &os);
    let a2 = armory(&older, Some(&os));
    a2.ensure_bundled(&root.join("b-old"));
    packed(&root, &b2, "armory", "1.0.0", &[MANAGE], &os);
    let r = a2.ensure_bundled(&b2);
    assert_eq!((r[0].1.as_ref().unwrap().action, r[0].1.as_ref().unwrap().from.as_deref()), ("replaced", Some("0.9.0")));
    assert_eq!(a2.rollback("armory").unwrap().to, "0.9.0");
    let _ = std::fs::remove_dir_all(root);
}

// ---- TRUST-1: another source asks, never refuses; integrity still refuses ---------------------------------------------------

/// The `DifferentSource` ask of `e`: (app, source, fingerprint, powers).
fn asked(e: ArmoryError) -> (String, String, String, Vec<String>) {
    match e {
        ArmoryError::NeedsConfirm(battalion_host::armory::Confirm::DifferentSource { id, source, fingerprint, powers }) => (id, source, fingerprint, powers),
        e => panic!("expected the different-source ask, got: {e}"),
    }
}

#[test]
fn trust_1_a_package_file_from_another_key_asks_decline_changes_nothing_accept_installs() {
    let root = tmp("t1-folder");
    let paths = home(&root);
    let os = DeviceKey::generate().unwrap();
    let other = DeviceKey::generate().unwrap();
    let a = armory(&paths, Some(&os));
    let yes = FolderOptions { allow_unsigned: true, replace_catalog: true };
    let p = packed(&root, &root.join("other"), "dev-armory", "1.0.0", &[MANAGE], &other);
    let e = a.install_from_path(&p.packages[0], &yes).unwrap_err();
    // The prompt says the power plainly.
    assert!(e.to_string().contains("comes from a different source") && e.to_string().contains("and wants to install and manage apps. Accept?"), "{e}");
    let (id, source, fp, powers) = asked(e);
    assert_eq!(powers, vec![MANAGE.to_string()]);
    assert_eq!(id, "dev-armory");
    assert_eq!(fp, battalion_host::armory::key_fingerprint(&other.public_line()).unwrap());
    assert!(source.contains("dev-armory"), "the prompt names where it came from: {source}");
    // Declined (no accept): asked again, nothing installed.
    asked(a.install_from_path(&p.packages[0], &yes).unwrap_err());
    assert_eq!(version_of(&paths, "dev-armory"), None);
    // Accepted: installs, and the app holds what it asked for under that key.
    a.accept_source(&id, &source, &fp, &powers).unwrap();
    a.install_from_path(&p.packages[0], &yes).unwrap();
    assert_eq!(version_of(&paths, "dev-armory").as_deref(), Some("1.0.0"));
    assert!(a.holds_privileged("dev-armory", MANAGE));
    // The choice is per app: another app from that key still asks.
    let q = packed(&root, &root.join("other2"), "dev-two", "1.0.0", &[MANAGE], &other);
    asked(a.install_from_path(&q.packages[0], &yes).unwrap_err());
    assert_eq!(version_of(&paths, "dev-two"), None);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn trust_1_a_catalog_app_from_another_key_asks_then_installs_once_accepted() {
    let root = tmp("t1-catalog");
    let paths = home(&root);
    let os = DeviceKey::generate().unwrap();
    let other = DeviceKey::generate().unwrap();
    packed(&root, &root.join("cat"), "dev-cat", "1.0.0", &[MANAGE], &other);
    catalog_with(&paths, &root.join("cat"));
    let a = armory(&paths, Some(&os));
    let (id, source, fp, powers) = asked(a.install("dev-cat", "stable").unwrap_err());
    assert_eq!(powers, vec![MANAGE.to_string()]);
    assert!(source.ends_with("catalog.json"), "the prompt names the catalog: {source}");
    assert_eq!(version_of(&paths, "dev-cat"), None, "declined: nothing installed");
    a.accept_source(&id, &source, &fp, &powers).unwrap();
    a.install("dev-cat", "stable").unwrap();
    assert_eq!(version_of(&paths, "dev-cat").as_deref(), Some("1.0.0"));
    assert!(a.holds_privileged("dev-cat", MANAGE));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn trust_1_an_update_under_another_key_asks_decline_keeps_the_app_accept_updates_in_place() {
    let root = tmp("t1-update");
    let paths = home(&root);
    let os = DeviceKey::generate().unwrap();
    let other = DeviceKey::generate().unwrap();
    packed(&root, &root.join("rel"), "notes-app", "1.0.0", &[], &os);
    catalog_with(&paths, &root.join("rel"));
    let a = armory(&paths, Some(&os));
    a.install("notes-app", "stable").unwrap();
    // The only listing now carries another key (a personal repo, a marketplace): formerly KeyChanged.
    packed(&root, &root.join("mine"), "notes-app", "1.1.0", &[], &other);
    catalog_with(&paths, &root.join("mine"));
    let a = armory(&paths, Some(&os));
    let (id, source, fp, powers) = asked(a.update("notes-app", &UpdateOptions::default()).unwrap_err());
    assert!(powers.is_empty());
    assert_eq!(version_of(&paths, "notes-app").as_deref(), Some("1.0.0"), "declined: the app stays as it was");
    a.accept_source(&id, &source, &fp, &powers).unwrap();
    a.update("notes-app", &UpdateOptions::default()).unwrap();
    assert_eq!(version_of(&paths, "notes-app").as_deref(), Some("1.1.0"));
    let cur = Current::load(&paths.current_json("notes-app").unwrap()).unwrap().unwrap();
    assert_eq!(battalion_host::armory::key_fingerprint(&cur.public_key).as_deref(), Some(fp.as_str()), "pinned to the accepted key");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn trust_1_a_tampered_package_is_still_refused_even_from_an_accepted_source() {
    let root = tmp("t1-integrity");
    let paths = home(&root);
    let os = DeviceKey::generate().unwrap();
    let other = DeviceKey::generate().unwrap();
    let a = armory(&paths, Some(&os));
    let yes = FolderOptions { allow_unsigned: true, replace_catalog: true };
    let p = packed(&root, &root.join("other"), "dev-armory", "1.0.0", &[MANAGE], &other);
    a.accept_source("dev-armory", "test", &battalion_host::armory::key_fingerprint(&other.public_line()).unwrap(), &[MANAGE.to_string()]).unwrap();
    // One byte changed after signing: the signature no longer verifies against the key its own source names.
    let mut bytes = std::fs::read(&p.packages[0]).unwrap();
    let n = bytes.len() / 2;
    bytes[n] ^= 0xff;
    std::fs::write(&p.packages[0], bytes).unwrap();
    let e = a.install_from_path(&p.packages[0], &yes).unwrap_err();
    assert!(matches!(e, ArmoryError::BadSignature(_)), "integrity is not trust: {e}");
    assert_eq!(version_of(&paths, "dev-armory"), None);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn trust_1_the_run_time_gate_grants_only_the_power_the_person_accepted() {
    let root = tmp("t1-holds");
    let paths = home(&root);
    let os = DeviceKey::generate().unwrap();
    let other = DeviceKey::generate().unwrap();
    let a = armory(&paths, Some(&os));
    let yes = FolderOptions { allow_unsigned: true, replace_catalog: true };
    let fp = battalion_host::armory::key_fingerprint(&other.public_line()).unwrap();
    // Accepted from that source with no power: a version that wants to manage apps asks again, naming it; nothing is held.
    a.accept_source("dev-armory", "test", &fp, &[]).unwrap();
    let p = packed(&root, &root.join("v1"), "dev-armory", "1.0.0", &[MANAGE], &other);
    let (_, _, _, powers) = asked(a.install_from_path(&p.packages[0], &yes).unwrap_err());
    assert_eq!(powers, vec![MANAGE.to_string()]);
    assert!(!a.holds_privileged("dev-armory", MANAGE));
    // Accepted with that power: installed and held; a power never accepted (armory.pc) is not held even if the manifest asks.
    a.accept_source("dev-armory", "test", &fp, &powers).unwrap();
    a.install_from_path(&p.packages[0], &yes).unwrap();
    assert!(a.holds_privileged("dev-armory", MANAGE));
    assert!(!a.holds_privileged("dev-armory", "armory.pc"));
    // Under another key the acceptance does not carry: the same app id signed by a third key holds nothing.
    let third = DeviceKey::generate().unwrap();
    let q = packed(&root, &root.join("v2"), "dev-armory", "1.0.1", &[MANAGE], &third);
    asked(a.install_from_path(&q.packages[0], &yes).unwrap_err());
    assert_eq!(version_of(&paths, "dev-armory").as_deref(), Some("1.0.0"));
    assert!(a.holds_privileged("dev-armory", MANAGE));
    let _ = std::fs::remove_dir_all(root);
}
