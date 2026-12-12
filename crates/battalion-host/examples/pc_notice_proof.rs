// SPDX-License-Identifier: MPL-2.0
//! PUSH-1 proof helper: the REAL share server (`armory::pcrepo`) over a temp home, so an emulator can pair with it and fetch
//! notices in the background. Loopback only (the emulator reaches it with `adb reverse tcp:<port> tcp:<port>`), a throwaway
//! device key in the temp home, never the owner's OS.
//!
//! ```text
//! cargo run -p battalion-host --example pc_notice_proof -- --port 18996 --root <dir>
//! ```
//! Prints the pairing payload, then every second runs the lines of `<root>/cmd` (and deletes it):
//! `test` ("Send a test to your phone"), `notice <title>` (an app notice), `app <id> <name> <version>` (puts an app in My
//! apps; the watcher queues "New from your PC"), `status`.

use battalion_host::armory::devicekey::DeviceKey;
use battalion_host::armory::pcrepo::notices::{NewNotice, KIND_APP};
use battalion_host::armory::pcrepo::{PcRepo, Settings};
use battalion_host::Paths;

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn put_app(root: &std::path::Path, key: &str, id: &str, name: &str, version: &str) {
    let repo = root.join("local-repos").join("my-apps");
    std::fs::create_dir_all(repo.join("apps").join(id)).unwrap();
    std::fs::write(repo.join("repo.json"), r#"{"schema":1,"name":"My apps"}"#).unwrap();
    std::fs::write(repo.join("apps").join(id).join("stable.json"), serde_json::json!({"version": version, "contract": 1, "platforms": {}}).to_string()).unwrap();
    let path = repo.join("catalog.json");
    let mut cat: serde_json::Value = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(serde_json::json!({"schema": 2, "apps": []}));
    let apps = cat["apps"].as_array_mut().unwrap();
    apps.retain(|a| a["id"] != id);
    apps.push(serde_json::json!({"id": id, "name": name, "publicKey": key, "contract": {"min": 1, "max": 1}, "channels": {"stable": format!("apps/{id}/stable.json")}}));
    std::fs::write(&path, cat.to_string()).unwrap();
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let port: u16 = arg(&args, "--port").and_then(|p| p.parse().ok()).unwrap_or(18996);
    let root = arg(&args, "--root").map(std::path::PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join(format!("bos-push1-proof-{}", std::process::id())));
    let paths = Paths::new(&root);
    paths.ensure().unwrap();
    let key = DeviceKey::load_or_create(&paths).expect("device key").public_line();
    put_app(&root, &key, "notes", "Notes", "1.0.0");
    let repo = PcRepo::with_settings(paths, Settings { port, notice_scan_ms: 5_000, ..Settings::default() });
    let st = repo.set_sharing(true, false).expect("sharing on");
    assert!(st.error.is_none(), "{:?}", st.error);
    println!("root {}", root.display());
    println!("listening {:?}", repo.listening());
    println!("payload {}", repo.pair().expect("pair").payload);
    let cmd = root.join("cmd");
    loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
        let Ok(text) = std::fs::read_to_string(&cmd) else { continue };
        let _ = std::fs::remove_file(&cmd);
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let (op, rest) = line.split_once(' ').unwrap_or((line, ""));
            let out = match op {
                "test" => format!("{:?}", repo.send_test().map_err(|e| e.to_string())),
                "notice" => format!("{:?}", repo.notify(&NewNotice { kind: KIND_APP.into(), title: rest.into(), text: "From the PUSH-1 proof".into(), tag: None, route: Some("app:notes".into()) }).map_err(|e| e.to_string())),
                "app" => {
                    let p: Vec<&str> = rest.split_whitespace().collect();
                    if p.len() == 3 {
                        put_app(&root, &key, p[0], p[1], p[2]);
                        format!("put {rest}; scan {:?}", repo.scan_my_apps().map_err(|e| e.to_string()))
                    } else {
                        "app <id> <name> <version>".into()
                    }
                }
                "pair" => format!("{:?}", repo.pair().map(|o| o.payload).map_err(|e| e.to_string())),
                _ => {
                    let s = repo.status();
                    format!("devices {} queued {} notices {}", s.devices, s.queued_notices, s.notices)
                }
            };
            println!("{line} -> {out}");
        }
    }
}
