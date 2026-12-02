// SPDX-License-Identifier: MPL-2.0
//! PCREPO-4 proof helper: a mock "Your PC" server (contract v1, the same mock the tests use) serving a temp "My apps" that holds
//! one app folder, packed and signed with a throwaway test key. Never the owner's key or home.
//!
//! ```text
//! cargo run -p battalion-host --example pc_repo_mock -- --bind 127.0.0.1:18995 --ep https://<emulator host alias>:18995 --app <folder with app.json>
//! ```
//! It prints the `battalion://pair?v=1` text to paste on the phone (an emulator reaches the host loopback through its host alias, or through adb reverse at 127.0.0.1), then
//! serves until it is stopped. `--platform` names the feed's package (default `android-aarch64`, what every Android takes).
//! `--next <app folder> --next-when <file>` publishes that folder (a newer version) once `<file>` exists (PCREPO-6 proof: a new
//! version appears on the PC while the phone runs). `--short` prints the short `battalion://pair?v=2` text the PC makes since PCREPO-8 (the phone reads name and key from /v1/hello).

use ed25519_dalek::SigningKey;

#[path = "../tests/support/pc_mock.rs"]
mod pc_mock;

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let bind = arg(&args, "--bind").unwrap_or_else(|| "127.0.0.1:18995".into());
    let ep = arg(&args, "--ep").unwrap_or_else(|| format!("https://{bind}"));
    let app = std::path::PathBuf::from(arg(&args, "--app").expect("--app <folder with app.json>"));
    let platform = arg(&args, "--platform").unwrap_or_else(|| "android-aarch64".into());
    let name = arg(&args, "--name").unwrap_or_else(|| "Office PC".into());

    let (id, version, title, zip) = packed(&app);
    let root = std::env::temp_dir().join(format!("bos-pc-repo-mock-{}", std::process::id()));
    let repo = root.join("my-apps");
    std::fs::create_dir_all(&repo).unwrap();
    // A throwaway test key (fixed bytes), standing in for the PC device key.
    let key = SigningKey::from_bytes(&[42; 32]);
    pc_mock::publish(&repo, &id, &title, &version, &platform, &zip, &key, &key);

    let code = "ABCD-EFGH-JKMN-PQRS";
    let pc = pc_mock::MockPc::start_with(&bind, repo, &name, &pc_mock::pub_b64(&key), code, args.iter().any(|a| a == "--chacha"));
    println!("serving {id} {version} at https://{} (repo {})", pc.addr, root.display());
    println!("{}", if args.iter().any(|a| a == "--short") { pc.short_payload(&[ep]) } else { pc.payload(&[ep]) });
    if let (Some(next), Some(when)) = (arg(&args, "--next"), arg(&args, "--next-when")) {
        let when = std::path::PathBuf::from(when);
        while !when.exists() {
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        let (id, version, title, zip) = packed(std::path::Path::new(&next));
        pc_mock::publish(&root.join("my-apps"), &id, &title, &version, &platform, &zip, &key, &key);
        println!("published {id} {version}");
    }
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

/// `(id, version, name, zip bytes)` of an app folder, packed as the Armory packs it.
fn packed(app: &std::path::Path) -> (String, String, String, Vec<u8>) {
    let manifest: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(app.join("app.json")).expect("app.json")).expect("app.json is json");
    let (id, version, title) = (manifest["id"].as_str().unwrap().to_string(), manifest["version"].as_str().unwrap().to_string(), manifest["name"].as_str().unwrap_or("App").to_string());
    let tmp = std::env::temp_dir().join(format!("bos-pc-repo-mock-pack-{}-{id}-{version}.zip", std::process::id()));
    let files = battalion_host::armory::pack::app_files(app, None, 100_000, 1 << 30).expect("app files");
    battalion_host::armory::pack::write_zip(&files, &tmp, 0).expect("zip");
    let zip = std::fs::read(&tmp).unwrap();
    let _ = std::fs::remove_file(&tmp);
    (id, version, title, zip)
}
