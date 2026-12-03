// SPDX-License-Identifier: MPL-2.0
//! Guard: the OS names no app. No source file of the OS may contain the name of the first app.
//! Packaging data (lock files, installers, docs) is out of scope; this reads code and manifests.

use std::path::{Path, PathBuf};

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            if !matches!(name.as_str(), "target" | ".git" | "node_modules") {
                walk(&p, out);
            }
        } else if matches!(p.extension().and_then(|x| x.to_str()), Some("rs" | "toml" | "json" | "ts" | "tsx" | "js")) {
            out.push(p);
        }
    }
}

#[test]
fn no_source_file_of_the_os_names_an_app() {
    // Built from pieces so this file does not trip itself.
    let banned = ["infan", "try"].concat();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for d in ["crates", "fixtures", ".cargo"] {
        walk(&root.join(d), &mut files);
    }
    files.push(root.join("Cargo.toml"));
    assert!(files.len() > 10, "guard found too few files: {}", files.len());
    // Files that may name the app, each with its reason. Everything else is OS source and must not.
    let allowed: [(&str, &str); 7] = [
        ("battalion-desktop/tests/local_repo_guard.rs", "asserts the OS refuses the app's real signing-key folder"),
        ("battalion-services/src/catalogs.rs", "FORBIDDEN_KEY_DIRS: the OS refuses to publish from the app's real key folder"),
        ("battalion-services/tests/catalog.rs", "tests that the app's key folder is refused"),
        ("battalion-desktop/ui/test/pairlink.test.ts", "tests that the app's own pair-link scheme is refused as a pair code"),
        ("battalion-desktop/ui/test/yourpc.test.ts", "tests that the app's own pair-link scheme is not a pair code"),
        ("battalion-desktop/ui/test/z-order.test.ts", "scenario of the owner-reported z-order bug, with a fill app and a float as app ids"),
        ("battalion-host/src/armory/pcsource.rs", "a unit test feeds the app's connect link to prove it is refused"),
    ];
    let mut hits = Vec::new();
    for f in files {
        if f.file_name().is_some_and(|n| n == "guard.rs") {
            continue;
        }
        let norm = f.display().to_string().replace('\\', "/");
        if allowed.iter().any(|(suffix, _)| norm.ends_with(suffix)) {
            continue;
        }
        let text = std::fs::read_to_string(&f).unwrap_or_default().to_lowercase();
        if text.contains(&banned) {
            hits.push(f.display().to_string());
        }
    }
    assert!(hits.is_empty(), "the OS must not name an app; found in: {hits:?}");
}
