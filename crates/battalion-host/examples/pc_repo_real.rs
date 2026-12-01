// SPDX-License-Identifier: MPL-2.0
//! PCREPO-7 proof helper: the REAL "My apps" share server (`armory::pcrepo`, not the test mock) over a temp home whose
//! "My apps" holds one app with a package of `--mb` MB that does not compress. Loopback only, a throwaway device key in
//! the temp home (never the owner's), and the server's own settings except the port.
//!
//! ```text
//! cargo run -p battalion-host --example pc_repo_real -- --port 18996 --mb 3
//! ```
//! It prints the pairing code, the certificate pin and the package path, then serves until stopped. An emulator reaches
//! the host loopback at its host alias (see docs/apps/android.md); note its user-mode NAT loses bytes on large downloads.

use battalion_host::armory::devicekey::DeviceKey;
use battalion_host::armory::pcrepo::{PcRepo, Settings};
use battalion_host::Paths;

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let port: u16 = arg(&args, "--port").and_then(|p| p.parse().ok()).unwrap_or(18996);
    let mb: usize = arg(&args, "--mb").and_then(|p| p.parse().ok()).unwrap_or(3);
    let root = std::env::temp_dir().join(format!("bos-pc-repo-real-{}", std::process::id()));
    let paths = Paths::new(&root);
    let key = DeviceKey::load_or_create(&paths).expect("device key");
    let app = root.join("local-repos").join("my-apps").join("apps").join("big");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(root.join("local-repos").join("my-apps").join("repo.json"), r#"{"schema":1,"name":"My apps"}"#).unwrap();
    let mut x: u64 = 0x9e3779b97f4a7c15;
    let package: Vec<u8> = (0..mb << 20).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect();
    let file = "big-1.0.0-android-aarch64.bosapp";
    std::fs::write(app.join(file), &package).unwrap();
    let sig = key.sign(&package, &format!("file:{file}"));
    std::fs::write(app.join(format!("{file}.minisig")), &sig).unwrap();
    std::fs::write(app.join("stable.json"), serde_json::json!({"version": "1.0.0", "contract": 1, "platforms": {"android-aarch64": {"url": file, "signature": sig, "size": package.len()}}}).to_string()).unwrap();
    let catalog = serde_json::json!({"schema": 2, "apps": [{"id": "big", "name": "Big", "publicKey": key.public_line(), "contract": {"min": 1, "max": 1}, "channels": {"stable": "apps/big/stable.json"}}]});
    std::fs::write(root.join("local-repos").join("my-apps").join("catalog.json"), catalog.to_string()).unwrap();

    let repo = PcRepo::with_settings(paths, Settings { port, ..Settings::default() });
    let st = repo.set_sharing(true, false).expect("sharing on");
    assert!(st.error.is_none(), "{:?}", st.error);
    let offer = repo.pair().expect("pair");
    println!("listening {:?}", repo.listening());
    println!("code {}", offer.code);
    println!("pin {}", offer.cert_pin);
    println!("package /v1/apps/big/{file} ({} bytes)", package.len());
    println!("payload {}", offer.payload);
    loop {
        std::thread::sleep(std::time::Duration::from_secs(5));
        if let Ok(o) = repo.pair() {
            println!("code {}", o.code);
        }
        std::thread::sleep(std::time::Duration::from_secs(595));
    }
}
