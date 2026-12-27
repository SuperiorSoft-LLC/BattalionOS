// SPDX-License-Identifier: MPL-2.0
//! PHONE-LOCAL-UPD-2: the phone's OS update read from its paired PC, with no mock. The PC's local repos hold
//! `os/android.json` + an APK; the REAL share server (`armory::pcrepo`, loopback, port 0) serves them at `/v1/os/...`; the
//! phone pairs, its check reads the PC's feed first and the release feed after it (here unreachable), stages the APK over
//! the pinned TLS and bearer, and checks the sha256. Temp homes only.

use battalion_host::armory::osupdate::ApkFeed;
use battalion_host::armory::pcrepo::{PcRepo, Settings as PcSettings};
use battalion_host::armory::{Armory, DefaultFetcher, Settings, DEFAULT_REPO};
use battalion_host::supervisor::Settings as SupSettings;
use battalion_host::Paths;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Arc;

mod common;

fn armory(paths: &Paths) -> Armory {
    let sup = common::sup(paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() });
    let st = Settings { http_timeout_ms: 10_000, ..Settings::default() };
    Armory::with_parts(paths.clone(), sup, "1.0.0", st, Arc::new(DefaultFetcher { timeout_ms: 10_000, allow_loopback_http: false }))
}

fn home(root: &Path, name: &str) -> Paths {
    let p = Paths::new(root.join(name));
    p.ensure().unwrap();
    p
}

/// `<repo>/os/android.json` naming `android/<apk>` (relative, as a person stages it), and the APK itself. Answers its sha256.
fn stage(repo: &Path, version: &str, code: u64, sha_override: Option<&str>) -> String {
    let dir = repo.join("os/android");
    std::fs::create_dir_all(&dir).unwrap();
    let name = format!("BattalionOS_{version}_arm64.apk");
    let bytes: Vec<u8> = format!("PK fake apk {version} ").bytes().cycle().take(300_000).collect();
    std::fs::write(dir.join(&name), &bytes).unwrap();
    let sha = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect::<String>();
    let feed = serde_json::json!({"version": version, "versionCode": code, "url": format!("android/{name}"), "sha256": sha_override.unwrap_or(&sha)});
    std::fs::write(repo.join("os/android.json"), feed.to_string()).unwrap();
    sha
}

#[test]
fn the_phone_takes_its_os_update_from_the_paired_pc() {
    let root = common::TestDir::new("bos-pc-os-upd");
    let (pc, phone) = (home(&root, "pc"), home(&root, "phone"));
    let pc_armory = armory(&pc);
    let mine = pc_armory.add_local_repo(DEFAULT_REPO).unwrap();
    let dev = pc_armory.add_local_repo("Dev builds").unwrap();
    stage(&mine.dir, "0.1.23", 123, None);
    let sha24 = stage(&dev.dir, "0.1.24", 124, None);

    let share = PcRepo::with_settings(pc.clone(), PcSettings { port: 0, ..PcSettings::default() });
    let st = share.set_sharing(true, false).unwrap();
    assert!(st.error.is_none(), "{st:?}");
    let offer = share.pair().unwrap();
    let a = armory(&phone);
    let src = a.pc_pair(&offer.payload, "Pixel test").unwrap();

    let feeds = a.pc_os_feeds("android.json");
    assert_eq!(feeds.len(), 1);
    assert_eq!(feeds[0].url, format!("pc://{}/v1/os/android.json", src.id));
    // The release feed is unreachable here: the PC's offer still stands.
    let release = ApkFeed { url: "https://127.0.0.1:9/bos-android.json".into(), allow_loopback_http: false };
    let all = [feeds.clone(), vec![release.clone()]].concat();

    // The newest across the PC's local repos ("Share my local repos" is off: that switch is about apps), served from its repo.
    let upd = a.os_check_apk_any(&all, "0.1.22").unwrap().expect("offered from the PC");
    assert_eq!(upd.version, "0.1.24");
    assert_eq!(upd.source, feeds[0].url);
    assert_eq!(upd.url, format!("pc://{}/v1/repos/dev-builds/os/android/BattalionOS_0.1.24_arm64.apk", src.id));
    let mut seen = 0;
    let apk = a.os_stage_apk(&feeds[0], &upd, &mut |got, _| seen = got).unwrap();
    assert_eq!(seen, 300_000);
    let got = Sha256::digest(std::fs::read(&apk).unwrap()).iter().map(|b| format!("{b:02x}")).collect::<String>();
    assert_eq!(got, sha24);

    // Same version, or an equal versionCode: nothing offered.
    assert!(a.os_check_apk_any(&all, "0.1.24").unwrap().is_none());

    // A wrong sha256 in the feed: the APK is refused and no file is left.
    stage(&dev.dir, "0.1.25", 125, Some(&"0".repeat(64)));
    let upd = a.os_check_apk_any(&all, "0.1.22").unwrap().unwrap();
    assert_eq!(upd.version, "0.1.25");
    let err = a.os_stage_apk(&feeds[0], &upd, &mut |_, _| {}).unwrap_err().to_string();
    assert!(err.contains("does not match"), "{err}");
    assert!(!std::fs::read_dir(phone.staging()).unwrap().flatten().any(|e| e.file_name().to_string_lossy().ends_with(".apk")));

    // A PC feed that names a package elsewhere is refused (only a file of that same PC).
    std::fs::write(dev.dir.join("os/android.json"), serde_json::json!({"version": "0.1.26", "versionCode": 126, "url": "https://example.com/x.apk", "sha256": sha24}).to_string()).unwrap();
    let err = a.os_check_apk(&feeds[0], "0.1.22").unwrap_err().to_string();
    assert!(err.contains("not a file on your PC"), "{err}");

    // Paths that leave os/, or files that are not OS packages, are not served (404 reads as an error, never a file).
    for bad in ["v1/os/../catalog.json", "v1/os/android/x.txt", "v1/repos/nope/os/android/BattalionOS_0.1.24_arm64.apk", "v1/os/repo.json"] {
        let f = ApkFeed { url: format!("pc://{}/{bad}", src.id), allow_loopback_http: false };
        assert!(a.os_check_apk(&f, "0.1.22").is_err(), "{bad} must not be served");
    }

    // Unpaired: no PC feed left to read.
    a.pc_unpair(&src.id).unwrap();
    assert!(a.pc_os_feeds("android.json").is_empty());
    share.stop();
}
