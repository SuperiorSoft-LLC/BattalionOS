// SPDX-License-Identifier: MPL-2.0
//! APP-COMPAT-1, the owner's exact case: a release-signed install of Armory 1.0.0 (OS key, `armory.manage`), Blog 0.3.3 and
//! Calendar 0.2.1, plus a linked Dev local repo with Armory 1.1.0, Blog 0.4.1 and Calendar 0.3.0 under its own test key.
//! Proves: the trust asked once, then "Update (local build)" applied for each app; data and `armory.manage` kept; Back to
//! release; and an incompatible `requires` showing "Needs ..." with no Update (nothing downloaded).
//! Temp homes and throwaway keys only (never the owner's BattalionOS).

use battalion_host::armory::{key_fingerprint, Armory, ArmoryError, Confirm, DefaultFetcher, OriginKind, Settings, UpdateOptions};
use battalion_host::state::Current;
use battalion_host::supervisor::{platform_key, Settings as SupSettings};
use battalion_host::Paths;
use ed25519_dalek::SigningKey;
use serde_json::{json, Value};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod common;
#[path = "support/pc_mock.rs"]
#[allow(dead_code)]
mod pc_mock;
use pc_mock::{pub_b64, sign};

const DEV: &str = "local:Dev";

fn file_url(p: &Path) -> String {
    let s = p.display().to_string().replace('\\', "/");
    if s.starts_with('/') { format!("file://{s}") } else { format!("file:///{s}") }
}

/// An app package: a page app whose manifest carries `extra` (permissions, requires, engines).
fn zip(id: &str, version: &str, extra: &Value) -> Vec<u8> {
    let mut m = json!({"manifest":1,"id":id,"name":id,"version":version,"contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},"state":{"schema":1}});
    for (k, v) in extra.as_object().unwrap() {
        m[k] = v.clone();
    }
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    w.start_file("app.json", o).unwrap();
    w.write_all(m.to_string().as_bytes()).unwrap();
    w.start_file("ui/index.html", o).unwrap();
    w.write_all(format!("<h1>{id} {version}</h1>").as_bytes()).unwrap();
    w.finish().unwrap().into_inner()
}

/// Publish `id` `version` into a repo folder the way the packer does: the feed copies the manifest's `requires`/`engines`.
/// `relative` = a linked local repo's shape (paths relative to the catalog and feed); else absolute `file:` urls (a release).
fn publish(dir: &Path, id: &str, version: &str, extra: &Value, key: &SigningKey, relative: bool) {
    let app = dir.join("apps").join(id);
    std::fs::create_dir_all(&app).unwrap();
    let platform = platform_key();
    let z = zip(id, version, extra);
    let name = format!("{id}-{version}.bosapp");
    std::fs::write(app.join(&name), &z).unwrap();
    let url = if relative { name.clone() } else { file_url(&app.join(&name)) };
    let mut feed = json!({"version":version,"contract":1,"stateSchema":1,"platforms":{platform.clone():{"url":url,"signature":sign(key,&z),"sha256":battalion_host::armory::sha256_hex(&z),"size":z.len()}}});
    for k in ["requires", "engines"] {
        if let Some(v) = extra.get(k) {
            feed[k] = v.clone();
        }
    }
    std::fs::write(app.join("stable.json"), feed.to_string()).unwrap();
    let cat_path = dir.join("catalog.json");
    let mut cat: Value = std::fs::read_to_string(&cat_path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(json!({"schema":2,"apps":[]}));
    let apps = cat["apps"].as_array_mut().unwrap();
    apps.retain(|a| a["id"] != id);
    let channel = if relative { format!("apps/{id}/stable.json") } else { file_url(&app.join("stable.json")) };
    apps.push(json!({"id":id,"name":id,"publisher":"SuperiorSoft LLC","publicKey":pub_b64(key),"contract":{"min":1,"max":1},"channels":{"stable":channel},"platforms":[platform]}));
    std::fs::write(&cat_path, cat.to_string()).unwrap();
}

fn armory_manifest() -> Value {
    json!({"permissions":["armory.manage","files.user"],"requires":[{"api":"bos.page","version":"1.0.0"},{"api":"bos.armory","version":"1.0.0"},{"api":"bos.files","version":"1.0.0"}],"engines":{"battalionos":">=0.2.16 <0.4"}})
}

struct World {
    /// The scratch folder, removed when this is dropped (also on a panic).
    _root: common::TestDir,
    paths: Paths,
    release: PathBuf,
    dev: PathBuf,
    os_key: SigningKey,
    gh_key: SigningKey,
    dev_key: SigningKey,
}

impl World {
    fn new(name: &str) -> World {
        let root = common::TestDir::new(&format!("bos-appcompat-{name}"));
        let paths = Paths::new(root.join("home"));
        paths.ensure().unwrap();
        World { release: root.join("release"), dev: root.join("dev-local-repo"), _root: root, paths, os_key: SigningKey::from_bytes(&[3; 32]), gh_key: SigningKey::from_bytes(&[5; 32]), dev_key: SigningKey::from_bytes(&[7; 32]) }
    }
    fn armory(&self) -> Armory {
        let sup = common::sup(self.paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() });
        let a = Armory::with_parts(self.paths.clone(), sup, "0.2.16", Settings { sources: vec![file_url(&self.release.join("catalog.json"))], check_busy: false, ..Settings::default() }, Arc::new(DefaultFetcher { timeout_ms: 5_000, allow_loopback_http: false }));
        // The OS publisher key (BattalionOS's own updates are signed with it): the only key that may sign `armory.manage`.
        a.trust_os_key(&pub_b64(&self.os_key));
        a
    }
    fn version(&self, id: &str) -> String {
        Current::load(&self.paths.current_json(id).unwrap()).unwrap().unwrap().version
    }
    fn pinned(&self, id: &str) -> String {
        Current::load(&self.paths.current_json(id).unwrap()).unwrap().unwrap().public_key
    }
    fn data(&self, id: &str) -> PathBuf {
        let d = self.paths.data_dir(id).unwrap();
        std::fs::create_dir_all(&d).unwrap();
        d.join("notes.txt")
    }
    fn staging_empty(&self) -> bool {
        std::fs::read_dir(self.paths.staging()).map(|r| r.count() == 0).unwrap_or(true)
    }
}

/// The owner's release install, the Dev repo linked next to it.
fn owners_setup(w: &World) -> Armory {
    publish(&w.release, "armory", "1.0.0", &armory_manifest(), &w.os_key, false);
    publish(&w.release, "blog", "0.3.3", &json!({"permissions":["network"]}), &w.gh_key, false);
    publish(&w.release, "calendar", "0.2.1", &json!({"requires":[{"api":"bos.page","version":"1.0.0"},{"api":"bos.store","version":"1.0.0"}]}), &w.gh_key, false);
    let a = w.armory();
    for id in ["armory", "blog", "calendar"] {
        a.install(id, "stable").unwrap();
        std::fs::write(w.data(id), format!("{id} data")).unwrap();
    }
    assert!(a.holds_privileged("armory", "armory.manage"), "the release Armory holds armory.manage");
    publish(&w.dev, "armory", "1.1.0", &armory_manifest(), &w.dev_key, true);
    publish(&w.dev, "blog", "0.4.1", &json!({"permissions":["network"]}), &w.dev_key, true);
    publish(&w.dev, "calendar", "0.3.0", &json!({"requires":[{"api":"bos.page","version":"1.0.0"},{"api":"bos.store","version":"1.0.0"}]}), &w.dev_key, true);
    a.link_local_repo("Dev", &w.dev).unwrap();
    a
}

#[test]
fn the_owners_case_trust_once_then_local_builds_update_in_place_and_back_to_release() {
    let w = World::new("owner");
    let a = owners_setup(&w);
    let dev_fp = key_fingerprint(&pub_b64(&w.dev_key)).unwrap();

    // Each installed app is compared against the Dev repo: a newer, compatible local build for each, not yet trusted.
    let builds = a.local_builds(&a.catalog().unwrap());
    for (id, v) in [("armory", "1.1.0"), ("blog", "0.4.1"), ("calendar", "0.3.0")] {
        let b = &builds[id][0];
        assert_eq!((b.source.as_str(), b.version.as_deref(), b.newer, b.trusted), (DEV, Some(v), true, false), "{id}");
        assert!(b.compat.as_ref().unwrap().is_ok(), "{id}");
        assert_eq!(b.fingerprint.as_deref(), Some(dev_fp.as_str()));
    }
    let inst = a.installed().unwrap();
    let blog = inst.iter().find(|x| x.id == "blog").unwrap();
    assert_eq!(blog.compat.as_ref().unwrap().status, battalion_app_api::CompatStatus::Legacy, "no requires: legacy, muted");
    assert_eq!(blog.origin.as_ref().unwrap().kind, OriginKind::Catalog);
    assert!(blog.origin.as_ref().unwrap().integrity.as_deref().unwrap().starts_with("sha256-"));

    // The first local-build update asks once: the Dev repo's key fingerprint, and that Armory keeps armory.manage.
    match a.update_from("armory", DEV, None, &UpdateOptions::default()) {
        Err(ArmoryError::NeedsConfirm(Confirm::TrustsSource { source, fingerprint, keeps, .. })) => {
            assert_eq!((source.as_str(), fingerprint.as_str()), (DEV, dev_fp.as_str()));
            assert_eq!(keeps, vec!["armory.manage".to_string()]);
        }
        other => panic!("expected the one-time trust confirm, got {other:?}"),
    }
    assert_eq!(w.version("armory"), "1.0.0", "nothing changed before the person agreed");
    let wrong = a.update_from("armory", DEV, Some("0000000000000000"), &UpdateOptions::default());
    assert!(matches!(wrong, Err(ArmoryError::NeedsConfirm(_))), "another fingerprint is no confirm");

    // Confirmed: applied in place, data and armory.manage kept, the origin is the repo.
    let u = a.update_from("armory", DEV, Some(&dev_fp), &UpdateOptions::default()).unwrap();
    assert_eq!((u.from.as_str(), u.to.as_str()), ("1.0.0", "1.1.0"));
    assert_eq!(std::fs::read_to_string(w.data("armory")).unwrap(), "armory data");
    assert!(a.holds_privileged("armory", "armory.manage"), "armory.manage survives the local-build update");
    assert_eq!(w.pinned("armory").trim(), pub_b64(&w.dev_key));
    assert!(a.is_trusted_source(DEV, &dev_fp));

    // After that, the repo's builds apply like normal updates: no confirm for Blog or Calendar.
    let builds = a.local_builds(&a.catalog().unwrap());
    assert!(builds["blog"][0].trusted && builds["calendar"][0].trusted);
    for (id, to) in [("blog", "0.4.1"), ("calendar", "0.3.0")] {
        assert_eq!(a.update_from(id, DEV, None, &UpdateOptions::default()).unwrap().to, to, "{id}");
        assert_eq!(std::fs::read_to_string(w.data(id)).unwrap(), format!("{id} data"), "{id} data kept");
    }
    assert!(!a.local_builds(&a.catalog().unwrap()).contains_key("blog"), "nothing newer left in the repo");

    // A newer Dev build is now a plain Update (the origin is the repo), and the privilege stays.
    publish(&w.dev, "armory", "1.1.1", &armory_manifest(), &w.dev_key, true);
    assert_eq!(a.update("armory", &UpdateOptions::default()).unwrap().to, "1.1.1");
    assert!(a.holds_privileged("armory", "armory.manage"));

    // Details: the origin is the local repo, and "Back to release (<release> 1.0.0)" is offered.
    let l = a.catalog().unwrap();
    let v = a.origin_view("armory", &l).unwrap();
    assert_eq!(v.origin.as_ref().unwrap().kind, OriginKind::Local);
    assert_eq!(v.origin.as_ref().unwrap().repo(), Some("Dev"));
    let rel = v.release.unwrap();
    assert_eq!(rel.version.as_deref(), Some("1.0.0"));
    assert_eq!(rel.fingerprint, key_fingerprint(&pub_b64(&w.os_key)));

    // Back to release: no confirm (it was the app's key before), data and armory.manage kept, the release origin again.
    let b = a.back_to_release("armory", &UpdateOptions::default()).unwrap();
    assert_eq!((b.from.as_str(), b.to.as_str()), ("1.1.1", "1.0.0"));
    assert_eq!(w.pinned("armory").trim(), pub_b64(&w.os_key));
    assert!(a.holds_privileged("armory", "armory.manage"));
    assert_eq!(std::fs::read_to_string(w.data("armory")).unwrap(), "armory data");
    let v = a.origin_view("armory", &a.catalog().unwrap()).unwrap();
    assert_eq!((v.origin.unwrap().kind, v.release), (OriginKind::Catalog, None));
    assert!(matches!(a.back_to_release("armory", &UpdateOptions::default()), Err(ArmoryError::WrongState(_))));
}

#[test]
fn an_incompatible_version_shows_needs_and_is_never_an_update() {
    let w = World::new("needs");
    let a = owners_setup(&w);
    // The release ships Blog 0.5.0 built against an API this OS lacks; the Dev repo has a Calendar that needs a newer OS.
    publish(&w.release, "blog", "0.5.0", &json!({"requires":[{"api":"bos.net","version":"9.0.0"}]}), &w.gh_key, false);
    publish(&w.dev, "calendar", "0.4.0", &json!({"engines":{"battalionos":">=0.3.0"}}), &w.dev_key, true);
    let l = a.catalog().unwrap();
    for e in &l.apps {
        let _ = a.offer(e, battalion_host::armory::default_channel(&e.app));
    }
    let blog = a.installed().unwrap().into_iter().find(|x| x.id == "blog").unwrap();
    assert_eq!(blog.available, None, "no Update");
    assert_eq!(blog.needs.as_deref(), Some("Needs bos.net 9.0.0"));
    let c = a.check_update("blog", None).unwrap();
    assert!(!c.newer && c.needs.is_some());
    assert!(matches!(a.update("blog", &UpdateOptions::default()), Err(ArmoryError::Incompatible { .. })));
    assert!(w.staging_empty(), "nothing was downloaded");
    assert_eq!(w.version("blog"), "0.3.3");

    let cal = &a.local_builds(&l)["calendar"][0];
    assert_eq!(cal.compat.as_ref().unwrap().text().as_deref(), Some("Needs BattalionOS ≥ 0.3.0"));
    // Refused before the person is asked to trust anything.
    match a.update_from("calendar", DEV, None, &UpdateOptions::default()) {
        Err(ArmoryError::Incompatible { needs, .. }) => assert_eq!(needs, "Needs BattalionOS ≥ 0.3.0"),
        other => panic!("expected Incompatible, got {other:?}"),
    }
    assert_eq!(w.version("calendar"), "0.2.1");
}

#[test]
fn a_trusted_repo_never_grants_a_privilege_the_app_did_not_hold() {
    let w = World::new("priv");
    let a = owners_setup(&w);
    let dev_fp = key_fingerprint(&pub_b64(&w.dev_key)).unwrap();
    a.update_from("calendar", DEV, Some(&dev_fp), &UpdateOptions::default()).unwrap();
    // Blog was never OS-owned: a Dev build asking for armory.manage is not taken silently, trusted repo or not (TRUST-1: the
    // person is asked to accept that app from that source; nothing changes until they do).
    publish(&w.dev, "blog", "0.4.2", &json!({"permissions":["network","armory.manage"]}), &w.dev_key, true);
    assert!(matches!(a.update_from("blog", DEV, None, &UpdateOptions::default()), Err(ArmoryError::NeedsConfirm(battalion_host::armory::Confirm::DifferentSource { .. }))));
    assert!(!a.holds_privileged("blog", "armory.manage"));
    assert_eq!(w.version("blog"), "0.3.3");
    // Revoked: the next build from the repo asks again.
    assert!(a.untrust_source(DEV).unwrap());
    publish(&w.dev, "blog", "0.4.3", &json!({"permissions":["network"]}), &w.dev_key, true);
    assert!(matches!(a.update_from("blog", DEV, None, &UpdateOptions::default()), Err(ArmoryError::NeedsConfirm(Confirm::TrustsSource { .. }))));
}
