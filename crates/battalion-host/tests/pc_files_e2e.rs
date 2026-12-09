// SPDX-License-Identifier: MPL-2.0
//! CAL-SYNC-1: a paired phone's app page uses its files on the PC. End to end with no mock transport: the PC's real share
//! server (loopback, port 0) and the phone's client over the pinned TLS (`pc_fs_call`), the PC's file call handler installed
//! as the desktop host does (here a test one that runs the call on a temp root for app ids it is told about). The phone
//! lists the PC as a root (`pc-<deviceId>`, kind `pc`); a write on the phone is a file on the PC and the other way round; an
//! app the PC does not allow, the share switch off, an unpaired phone and a PC that is gone each give their typed refusal.
//! Temp homes and throwaway keys only.

use battalion_host::armory::pcrepo::{FsRefusal, PcRepo, Settings as PcSettings};
use battalion_host::armory::pcsource::{pc_fs_call, pc_roots, PC_ROOT_PREFIX};
use battalion_host::armory::{Armory, DefaultFetcher, Settings};
use battalion_host::fs::Fs;
use battalion_host::roots::{Linked, Roots, Target};
use battalion_host::supervisor::Settings as SupSettings;
use battalion_host::Paths;
use serde_json::json;
use std::sync::Arc;

mod common;

fn side(root: &std::path::Path, name: &str) -> Paths {
    let paths = Paths::new(root.join(name));
    paths.ensure().unwrap();
    paths
}

fn armory(paths: &Paths) -> Armory {
    let sup = common::sup(paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() });
    Armory::with_parts(paths.clone(), sup, "1.0.0", Settings { http_timeout_ms: 10_000, ..Settings::default() }, Arc::new(DefaultFetcher { timeout_ms: 10_000, allow_loopback_http: false }))
}

/// The test handler: the app `allowed` may read and write; any other is refused with `permission`, as the desktop host
/// refuses an app it has not installed with `files.*`.
fn handler(files: std::path::PathBuf, allowed: &'static str) -> battalion_host::armory::pcrepo::FsHandler {
    Arc::new(move |app: &str, cmd: &str, args: &serde_json::Value| {
        if app != allowed {
            return Err(FsRefusal { code: "permission".into(), text: format!("app '{app}' is not installed on this PC") });
        }
        let fs = Fs::with_root(&files, None, battalion_host::fs::Settings::default()).map_err(|e| FsRefusal { code: e.code().into(), text: e.to_string() })?;
        fs.call(cmd, args).map_err(|e| FsRefusal { code: e.code().into(), text: e.to_string() })
    })
}

#[test]
fn a_paired_phone_reads_and_writes_an_apps_files_on_the_pc() {
    let root = std::env::temp_dir().join(format!("bos-pcfiles-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (pc, phone) = (side(&root, "pc"), side(&root, "phone"));
    let pc_files = root.join("pc-files");
    std::fs::create_dir_all(pc_files.join("Collections/items/records")).unwrap();
    std::fs::write(pc_files.join("Collections/items/records/a1.json"), r#"{"id":"a1","title":"First item"}"#).unwrap();

    let share = PcRepo::with_settings(pc.clone(), PcSettings { port: 0, notice_scan_ms: 3_600_000, ..PcSettings::default() });
    assert!(share.status().files, "on by default");
    share.set_sharing(true, false).unwrap();
    let src = armory(&phone).pc_pair(&share.pair().unwrap().payload, "Pixel").unwrap();

    // The phone lists the PC as a file root.
    let listed = pc_roots(&phone);
    assert_eq!(listed.len(), 1);
    let (root_id, label, device) = listed[0].clone();
    assert_eq!(root_id, format!("{PC_ROOT_PREFIX}{}", src.id));
    assert_eq!(device, src.id);
    let roots = Roots::default().with_linked(vec![Linked { id: root_id.clone(), label, kind: "pc".into(), device: device.clone() }]);
    let list = roots.list();
    assert!(list.as_array().unwrap().iter().any(|r| r["id"] == root_id.as_str() && r["kind"] == "pc"), "{list}");
    assert!(matches!(roots.target(&json!({"root": root_id})), Ok(Target::Linked(l)) if l.device == device));

    // No handler installed yet: the PC serves no file calls.
    let e = pc_fs_call(&phone, &device, "notes-app", "os_fs_list", &json!({"path": "Collections/items/records"})).unwrap_err();
    assert_eq!(e.code, "not_available", "{e}");

    share.set_fs_handler(handler(pc_files.clone(), "notes-app"));

    // Read the PC's records from the phone (a root named in args is dropped: the PC's root is its own).
    let l = pc_fs_call(&phone, &device, "notes-app", "os_fs_list", &json!({"root": root_id, "path": "Collections/items/records"})).unwrap();
    let names: Vec<&str> = l["entries"].as_array().unwrap().iter().filter_map(|e| e["name"].as_str()).collect();
    assert_eq!(names, vec!["a1.json"]);
    let r = pc_fs_call(&phone, &device, "notes-app", "os_fs_read", &json!({"path": "Collections/items/records/a1.json"})).unwrap();
    assert!(r["data"].as_str().unwrap().contains("First item"));

    // A write on the phone is a file on the PC; one larger than the old 4 KiB body limit too.
    let big = "x".repeat(20_000);
    pc_fs_call(&phone, &device, "notes-app", "os_fs_write", &json!({"path": "Collections/items/records/p1.json", "data": format!("{{\"id\":\"p1\",\"notes\":\"{big}\"}}"), "overwrite": false})).unwrap();
    assert!(std::fs::read_to_string(pc_files.join("Collections/items/records/p1.json")).unwrap().contains(&big));
    // The PC's own refusals reach the phone typed: a create over an existing file, a missing file, a path out of the root.
    let e = pc_fs_call(&phone, &device, "notes-app", "os_fs_write", &json!({"path": "Collections/items/records/p1.json", "data": "{}", "overwrite": false})).unwrap_err();
    assert_eq!(e.code, "exists", "{e}");
    let e = pc_fs_call(&phone, &device, "notes-app", "os_fs_read", &json!({"path": "Collections/nope.json"})).unwrap_err();
    assert_eq!(e.code, "not_found", "{e}");
    let e = pc_fs_call(&phone, &device, "notes-app", "os_fs_read", &json!({"path": "../pc/os.json"})).unwrap_err();
    assert!(["leaves_root", "bad_path"].contains(&e.code.as_str()), "{e}");
    // A change on the PC is what the phone reads next.
    std::fs::write(pc_files.join("Collections/items/records/a1.json"), r#"{"id":"a1","title":"Changed item"}"#).unwrap();
    let r = pc_fs_call(&phone, &device, "notes-app", "os_fs_read", &json!({"path": "Collections/items/records/a1.json"})).unwrap();
    assert!(r["data"].as_str().unwrap().contains("Changed item"));
    // Delete from the phone.
    pc_fs_call(&phone, &device, "notes-app", "os_fs_delete", &json!({"path": "Collections/items/records/p1.json"})).unwrap();
    assert!(!pc_files.join("Collections/items/records/p1.json").exists());

    // An app the PC does not allow is refused with the PC's reason.
    let e = pc_fs_call(&phone, &device, "other-app", "os_fs_list", &json!({"path": ""})).unwrap_err();
    assert_eq!(e.code, "permission", "{e}");
    assert!(e.text.contains("not installed on this PC"), "{e}");

    // The switch off: refused, and nothing is read.
    share.set_files(false).unwrap();
    let e = pc_fs_call(&phone, &device, "notes-app", "os_fs_list", &json!({"path": ""})).unwrap_err();
    assert_eq!(e.code, "permission", "{e}");
    share.set_files(true).unwrap();
    assert!(pc_fs_call(&phone, &device, "notes-app", "os_fs_stat", &json!({"path": "Collections"})).is_ok());

    // A PC the phone does not know, a revoked phone, and a PC that is gone.
    assert_eq!(pc_fs_call(&phone, "nosuchpc", "notes-app", "os_fs_stat", &json!({})).unwrap_err().code, "no_root");
    share.revoke(&device).unwrap();
    let e = pc_fs_call(&phone, &device, "notes-app", "os_fs_stat", &json!({})).unwrap_err();
    assert_eq!(e.code, "unauthorized", "{e}");
    share.stop();
    let e = pc_fs_call(&phone, &device, "notes-app", "os_fs_stat", &json!({})).unwrap_err();
    assert!(["unreachable", "unauthorized"].contains(&e.code.as_str()), "{e}");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_linked_root_never_shadows_local_or_a_configured_root() {
    let roots = Roots::default().with_linked(vec![
        Linked { id: "local".into(), label: "x".into(), kind: "pc".into(), device: "a".into() },
        Linked { id: "Bad Id".into(), label: "x".into(), kind: "pc".into(), device: "b".into() },
        Linked { id: "pc-abc".into(), label: "My PC".into(), kind: "pc".into(), device: "abc".into() },
        Linked { id: "pc-abc".into(), label: "twice".into(), kind: "pc".into(), device: "abc".into() },
    ]);
    assert_eq!(roots.linked.len(), 1);
    assert_eq!(roots.refused.len(), 3);
    assert!(matches!(roots.target(&json!({"root": "local"})), Ok(Target::Local)));
    assert!(matches!(roots.target(&json!({})), Ok(Target::Local)));
    assert_eq!(roots.list().as_array().unwrap().len(), 2);
}
