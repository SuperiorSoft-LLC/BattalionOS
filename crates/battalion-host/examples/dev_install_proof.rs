// SPDX-License-Identifier: MPL-2.0
//! DEV-INSTALL-1 proof helper: the REAL "Your PC" share server (`armory::pcrepo`, not the test mock) over a temp PC home that
//! has one LINKED local repo, a checkout elsewhere holding `--app` (an unpacked app folder) packed and signed with a throwaway
//! test publisher key. Both PC switches are on ("Share My apps with my phone", loopback only, and "Share my local repos with
//! my phone"). Never the owner's home, keys or repo; no LAN, no firewall change.
//!
//! ```text
//! cargo run -p battalion-host --example dev_install_proof -- --port 18995 --app <app folder> [--next-when <file>] [--next-version 0.3.1]
//! ```
//! It prints the short `battalion://pair?v=2` text (endpoint `127.0.0.1:<port>`: on an emulator, `adb reverse tcp:<port>
//! tcp:<port>` first) and serves until stopped. With `--next-when`, once that file exists it republishes the same app as
//! `--next-version` in the linked repo (the phone sees the update live). `--platform` names the package (default
//! `android-aarch64`).

use battalion_host::armory::pcrepo::{PcRepo, Settings};
use battalion_host::Paths;
use ed25519_dalek::SigningKey;

#[path = "../tests/support/pc_mock.rs"]
#[allow(dead_code)]
mod pc_mock;

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let port: u16 = arg(&args, "--port").and_then(|p| p.parse().ok()).unwrap_or(18995);
    let app = std::path::PathBuf::from(arg(&args, "--app").expect("--app <folder with app.json>"));
    let platform = arg(&args, "--platform").unwrap_or_else(|| "android-aarch64".into());
    let next_version = arg(&args, "--next-version").unwrap_or_else(|| "0.3.1".into());

    let root = std::env::temp_dir().join(format!("bos-dev-install-proof-{}", std::process::id()));
    let paths = Paths::new(root.join("pc"));
    paths.ensure().expect("pc home");
    // The linked repo: a checkout outside the PC home, signed by a throwaway test key (fixed bytes), linked as the Armory links.
    let checkout = root.join("dev-local-repo");
    let key = SigningKey::from_bytes(&[7; 32]);
    let (id, version, title, zip) = packed(&app, None);
    pc_mock::publish(&checkout, &id, &title, &version, &platform, &zip, &key, &key);
    let link = paths.root().join("local-repos").join("dev-local-repo");
    std::fs::create_dir_all(&link).unwrap();
    std::fs::write(link.join("repo.json"), serde_json::json!({"schema": 1, "name": "Dev local repo", "path": checkout.display().to_string()}).to_string()).unwrap();

    let share = PcRepo::with_settings(paths, Settings { port, name: "Test PC".into(), notice_scan_ms: 5_000, ..Settings::default() });
    share.set_sharing(true, false).expect("share");
    let st = share.set_local_repos(true).expect("local repos");
    assert!(st.listening.is_some(), "not listening: {:?}", st.error);
    let offer = share.pair().expect("pair");
    println!("serving {id} {version} from the linked repo {} at https://127.0.0.1:{port}", checkout.display());
    println!("test publisher key fingerprint: {}", battalion_host::armory::key_fingerprint(&pc_mock::pub_b64(&key)).unwrap_or_default());
    println!("{}", offer.payload);
    if let Some(when) = arg(&args, "--next-when").map(std::path::PathBuf::from) {
        while !when.exists() {
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        let (id, version, title, zip) = packed(&app, Some(&next_version));
        pc_mock::publish(&checkout, &id, &title, &version, &platform, &zip, &key, &key);
        println!("published {id} {version}");
    }
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

/// `(id, version, name, zip bytes)` of an app folder, packed as the Armory packs it; `version` given: packed as that version
/// (a copy of the folder with its app.json changed; the folder itself is not touched).
fn packed(app: &std::path::Path, version: Option<&str>) -> (String, String, String, Vec<u8>) {
    let mut manifest: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(app.join("app.json")).expect("app.json")).expect("app.json is json");
    let tmp_dir = std::env::temp_dir().join(format!("bos-dev-install-pack-{}-{}", std::process::id(), version.unwrap_or("orig")));
    let src = match version {
        Some(v) => {
            manifest["version"] = v.into();
            copy_dir(app, &tmp_dir);
            std::fs::write(tmp_dir.join("app.json"), serde_json::to_string_pretty(&manifest).unwrap()).unwrap();
            tmp_dir.clone()
        }
        None => app.to_path_buf(),
    };
    let (id, version, title) = (manifest["id"].as_str().unwrap().to_string(), manifest["version"].as_str().unwrap().to_string(), manifest["name"].as_str().unwrap_or("App").to_string());
    let zip_path = std::env::temp_dir().join(format!("bos-dev-install-pack-{}-{id}-{version}.zip", std::process::id()));
    let files = battalion_host::armory::pack::app_files(&src, None, 100_000, 1 << 30).expect("app files");
    battalion_host::armory::pack::write_zip(&files, &zip_path, 0).expect("zip");
    let zip = std::fs::read(&zip_path).unwrap();
    let _ = std::fs::remove_file(&zip_path);
    let _ = std::fs::remove_dir_all(&tmp_dir);
    (id, version, title, zip)
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            copy_dir(&p, &to.join(e.file_name()));
        } else {
            std::fs::copy(&p, to.join(e.file_name())).unwrap();
        }
    }
}
