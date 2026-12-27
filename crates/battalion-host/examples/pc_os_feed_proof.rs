// SPDX-License-Identifier: MPL-2.0
//! PHONE-LOCAL-UPD-2 proof helper: the REAL share server (`armory::pcrepo`) over a temp home whose "My apps" repo holds an OS
//! folder copied from `--os <folder>` (`android.json` + `android/<apk>`, the layout of `<repo>/os/`), so a paired phone reads
//! its OS update from this "PC" at `/v1/os/android.json`. Loopback only, a throwaway device key in the temp home (never the
//! owner's). `--os` may be given again later: the folder is re-copied every 10 s, so a newer staged build shows up live.
//!
//! ```text
//! cargo run -p battalion-host --example pc_os_feed_proof -- --port 18997 --os <folder>
//! adb reverse tcp:18997 tcp:18997      # then paste the printed payload on the phone (Armory > Your PC)
//! ```

use battalion_host::armory::devicekey::DeviceKey;
use battalion_host::armory::pcrepo::{PcRepo, Settings};
use battalion_host::Paths;
use std::path::Path;

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if src.is_dir() {
            copy_dir(&src, &dst);
        } else if std::fs::metadata(&dst).map(|m| m.len()).ok() != std::fs::metadata(&src).map(|m| m.len()).ok() || src.extension().is_some_and(|x| x == "json") {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let port: u16 = arg(&args, "--port").and_then(|p| p.parse().ok()).unwrap_or(18997);
    let os = std::path::PathBuf::from(arg(&args, "--os").expect("--os <folder holding android.json and android/<apk>>"));
    let root = arg(&args, "--home").map(std::path::PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join(format!("bos-pc-os-feed-{}", std::process::id())));
    let paths = Paths::new(&root);
    let _key = DeviceKey::load_or_create(&paths).expect("device key");
    let repo_dir = root.join("local-repos").join("my-apps");
    std::fs::create_dir_all(&repo_dir).unwrap();
    std::fs::write(repo_dir.join("repo.json"), r#"{"schema":1,"name":"My apps"}"#).unwrap();
    std::fs::write(repo_dir.join("catalog.json"), r#"{"schema":2,"apps":[]}"#).unwrap();
    copy_dir(&os, &repo_dir.join("os"));

    let repo = PcRepo::with_settings(paths, Settings { port, ..Settings::default() });
    let st = repo.set_sharing(true, false).expect("sharing on");
    assert!(st.error.is_none(), "{:?}", st.error);
    let offer = repo.pair().expect("pair");
    println!("home {}", root.display());
    println!("listening {:?}", repo.listening());
    println!("feed /v1/os/android.json <- {}", repo_dir.join("os").join("android.json").display());
    println!("payload {}", offer.payload);
    let mut n = 0u64;
    loop {
        std::thread::sleep(std::time::Duration::from_secs(10));
        copy_dir(&os, &repo_dir.join("os"));
        n += 1;
        if n % 60 == 0 {
            if let Ok(o) = repo.pair() {
                println!("payload {}", o.payload);
            }
        }
    }
}
