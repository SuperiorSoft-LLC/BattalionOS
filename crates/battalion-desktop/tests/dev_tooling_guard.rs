// SPDX-License-Identifier: MPL-2.0
//! CORE-OUT-1: developer tooling is not core. `bos-pack submit` (the catalog pull-request tooling, `gh` calls) lives in the
//! `bos-pack` binary (crates/battalion-host/src/bin/submit/). The desktop and android builds link only the battalion-host
//! library, so neither the library nor their own sources may declare or include it. These tests read files as text, so they
//! run without the GUI feature: `cargo test -p battalion-desktop --no-default-features --test dev_tooling_guard`.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn walk(dir: &Path, skip: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.starts_with(skip) {
            continue;
        }
        if p.is_dir() {
            walk(&p, skip, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// What only the submit tooling names: its types and functions, its module, its `gh` calls and the bin folder. (The catalog
/// repository's name is not a marker: the OS may mention it, e.g. as the shape of a local repo.)
const MARKERS: &[&str] = &[
    "DEFAULT_CATALOG_REPO",
    "SubmitOptions",
    "fn pr_plan",
    "fn merge_entry",
    "armory::submit",
    "mod submit",
    "Command::new(\"gh\")",
    "\"pr\", \"create\"",
    "bin/submit",
    "bin\\submit",
];

/// The sources that end up in the desktop or android binary: the battalion-host library (not its `src/bin`), and the two
/// shells' own `src`.
fn shipped_sources() -> Vec<PathBuf> {
    let r = root();
    let mut files = Vec::new();
    walk(&r.join("crates/battalion-host/src"), &r.join("crates/battalion-host/src/bin"), &mut files);
    for shell in ["crates/battalion-desktop/src", "crates/battalion-android/src"] {
        walk(&r.join(shell), &r.join(shell).join("bin"), &mut files);
    }
    files
}

#[test]
fn the_os_library_and_shells_carry_no_submit_tooling() {
    let files = shipped_sources();
    assert!(files.len() > 20, "the walk found the sources");
    for f in files {
        let rel = f.strip_prefix(root()).unwrap().to_string_lossy().replace('\\', "/");
        let Ok(text) = std::fs::read_to_string(&f) else { continue };
        for m in MARKERS {
            assert!(!text.contains(m), "{rel} names the submit tooling ({m}): developer tooling stays in the bos-pack binary, out of the OS");
        }
    }
}

#[test]
fn the_submit_tooling_is_in_the_bos_pack_binary() {
    let r = root();
    let pack = std::fs::read_to_string(r.join("crates/battalion-host/src/bin/bos-pack.rs")).unwrap();
    assert!(pack.contains("#[path = \"submit/mod.rs\"]"), "bos-pack includes the submit command");
    assert!(r.join("crates/battalion-host/src/bin/submit/entry.rs").is_file(), "the entry builder sits beside the command");
    assert!(!r.join("crates/battalion-host/src/armory/submit.rs").exists(), "the library has no armory::submit");
}
