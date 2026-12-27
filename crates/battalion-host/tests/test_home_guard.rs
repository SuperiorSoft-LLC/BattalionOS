// SPDX-License-Identifier: MPL-2.0
//! WEB-FIX-13 guard: no test starts a home without the shared test-home helper (`crates/battalion-host/src/test_home.rs`).
//! A test home without `fs.root` falls back to `<USERPROFILE>/BattalionOS Files`, the person's REAL Files: on 2026-12-11 the
//! server tests left `a.txt` and `parity-wire.txt` there (UR-QA-3's `owner.txt` before them). A test file that starts a shell,
//! a gateway, the core, the file API or the server binary must call `test_home::pin_files_root` or `test_home::pin_user_home`.

use std::path::Path;

/// What starts a home whose owner Files root can be the default one.
const STARTS: [&str; 6] = ["ShellCore::new(", "Gateway::start(", "start_core(", "Fs::open(", "fs::open_for(", "CARGO_BIN_EXE_bos-server"];

/// Test files that start a home without the helper, each with its reason.
const ALLOWED: [(&str, &str); 1] =
    [("battalion-host/tests/fs_root.rs", "sandboxes USERPROFILE/HOME itself (its one Fs::open without fs.root needs its own home); the helper's process-wide pin would race it")];

fn rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            rs_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn every_test_that_starts_a_home_uses_the_test_home_helper() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    for d in ["battalion-server/tests", "battalion-host/tests"] {
        rs_files(&crates.join(d), &mut files);
    }
    assert!(files.len() > 20, "guard found too few test files: {}", files.len());
    let helper = ["test_home::", "pin_"].concat();
    let mut starters = 0;
    let mut missing = Vec::new();
    for f in files {
        let norm = f.display().to_string().replace('\\', "/");
        if norm.ends_with("battalion-host/tests/test_home_guard.rs") || ALLOWED.iter().any(|(s, _)| norm.ends_with(s)) {
            continue;
        }
        let text = std::fs::read_to_string(&f).unwrap_or_default();
        if !STARTS.iter().any(|s| text.contains(s)) {
            continue;
        }
        starters += 1;
        if !text.contains(&helper) {
            missing.push(norm);
        }
    }
    assert!(starters >= 8, "guard matched too few home-starting test files ({starters}); did a pattern change?");
    assert!(missing.is_empty(), "these test files start a home without test_home::pin_files_root / pin_user_home, so their owner Files can land in the real <USERPROFILE>/BattalionOS Files: {missing:?}");
}

/// The helper itself: the pinned user home is in the cargo target, never the real home, and `fs.root` lands in os.json
/// without dropping the other keys.
#[path = "../src/test_home.rs"]
mod test_home;

#[test]
fn the_helper_pins_the_user_home_into_the_target_and_fs_root_into_os_json() {
    let real = ["USERPROFILE", "HOME"].iter().filter_map(|v| std::env::var_os(v)).map(std::path::PathBuf::from).collect::<Vec<_>>();
    let home = test_home::pin_user_home();
    assert!(home.starts_with(env!("CARGO_TARGET_TMPDIR")), "{} is not in the cargo target's test temp dir", home.display());
    for v in test_home::HOME_VARS {
        assert_eq!(std::env::var_os(v).map(std::path::PathBuf::from).as_deref(), Some(home), "{v}");
    }
    for r in &real {
        assert_ne!(home, r.as_path(), "the pinned home is not the real one");
    }
    let d = tempfile::tempdir().unwrap();
    let os_json = d.path().join("os/os.json");
    std::fs::create_dir_all(os_json.parent().unwrap()).unwrap();
    std::fs::write(&os_json, r#"{"web":{"listen":"x"},"fs":{"listMax":7}}"#).unwrap();
    let root = test_home::pin_files_root(&os_json, &d.path().join("owner-files"));
    assert!(root.is_dir());
    let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(&os_json).unwrap()).unwrap();
    assert_eq!(doc["fs"]["root"].as_str().map(Path::new), Some(root.as_path()));
    assert_eq!((doc["fs"]["listMax"].as_u64(), doc["web"]["listen"].as_str()), (Some(7), Some("x")));
}
