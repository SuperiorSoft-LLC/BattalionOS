// SPDX-License-Identifier: MPL-2.0
//! TEST-HYGIENE-1 guard: no test builds a temp path by hand. Hand-built `<temp>/bos-<name>-<pid>` folders were never
//! removed (about 15,700 of them filled C: on 12-08). A test's scratch folder is a guard that removes itself, also on a
//! panic: `TestDir` (crates/battalion-host/src/test_dir.rs, `tests/common`) or `tempfile`. Both live under TMP/TEMP.
//!
//! The run-level check (a full `cargo test` leaves nothing in its temp dir) is `scripts/test-tmp-check.sh`.

use std::path::{Path, PathBuf};

#[path = "../src/test_dir.rs"]
mod test_dir;
use test_dir::TestDir;

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            if !matches!(name.as_str(), "target" | ".git" | "node_modules") {
                walk(&p, out);
            }
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn no_test_builds_a_temp_path_by_hand() {
    // Built from pieces so this file does not trip itself.
    let needle = ["temp_dir", "()"].concat();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for d in ["crates", "fixtures", "tools"] {
        walk(&root.join(d), &mut files);
    }
    assert!(files.len() > 10, "guard found too few files: {}", files.len());
    // Places that may call it, each with its reason. Everything else (tests above all) uses a self-removing guard.
    let allowed: [(&str, &str); 6] = [
        ("battalion-desktop/src/main.rs", "not a test: the OS's fallback home when no data folder is set"),
        ("battalion-server/src/main.rs", "not a test: the load tool's default home, a fresh folder it leaves for the operator to look at"),
        ("battalion-server/src/osapply.rs", "not a test: `kit-check` on a new server reads the kit with an empty home, which it removes"),
        ("battalion-host/src/test_dir.rs", "the guard itself documents what it reads"),
        ("battalion-host/tests/common/mod.rs", "tmp_filesystem only reads which volume the env temp dir is on; it creates nothing"),
        ("battalion-host/tests/tmp_hygiene.rs", "this guard checks that a TestDir sits under the env temp dir"),
    ];
    let mut hits = Vec::new();
    for f in files {
        let norm = f.display().to_string().replace('\\', "/");
        // Example programs are manual proofs run by hand; they keep their output for the person to look at.
        if norm.contains("/examples/") || allowed.iter().any(|(suffix, _)| norm.ends_with(suffix)) {
            continue;
        }
        let text = std::fs::read_to_string(&f).unwrap_or_default();
        for (i, line) in text.lines().enumerate() {
            if line.contains(&needle) {
                hits.push(format!("{norm}:{}", i + 1));
            }
        }
    }
    assert!(hits.is_empty(), "build a test's temp folder with TestDir or tempfile (removed on drop), not by hand: {hits:?}");
}

/// The guard itself: under TMP/TEMP, removed on drop and on a panic.
#[test]
fn a_test_dir_lives_under_the_env_temp_dir_and_is_removed_on_drop_and_on_panic() {
    let d = TestDir::new("bos-hygiene-drop");
    let kept = d.to_path_buf();
    assert!(kept.starts_with(std::env::temp_dir()), "{} is not under the env temp dir", kept.display());
    assert!(kept.file_name().unwrap().to_string_lossy().starts_with("bos-hygiene-drop-"));
    std::fs::create_dir_all(d.join("a/b")).unwrap();
    std::fs::write(d.join("a/b/f.txt"), "x").unwrap();
    drop(d);
    assert!(!kept.exists(), "dropped: {} should be gone", kept.display());

    let (tx, rx) = std::sync::mpsc::channel();
    let r = std::thread::spawn(move || {
        let d = TestDir::new("bos-hygiene-panic");
        std::fs::write(d.join("f.txt"), "x").unwrap();
        tx.send(d.to_path_buf()).unwrap();
        panic!("a failing test");
    })
    .join();
    assert!(r.is_err());
    let p = rx.recv().unwrap();
    assert!(!p.exists(), "panicked: {} should be gone", p.display());
}
