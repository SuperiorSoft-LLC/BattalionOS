// SPDX-License-Identifier: MPL-2.0
//! Guard (LICENSE-2, owner 2026-12-04): BattalionOS is MPL-2.0, all of it. Every workspace crate and every package says
//! `MPL-2.0`, the root `LICENSE` is the MPL text, and every source file that carries an SPDX header says `MPL-2.0`,
//! except the third-party files in [`THIRD_PARTY`], which keep their own licence (never relabel them).

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Third-party files that keep their own SPDX id, `(path prefix from the repo root, why)`.
const THIRD_PARTY: &[(&str, &str)] = &[
    ("crates/battalion-desktop/ui/kit/components/", "shadcn/ui primitives (upstream MIT); left as they were by LICENSE-2"),
];

/// Files that write the SPDX header of a user's NEW app (the app author's own code), not BattalionOS's.
const USER_APP_GENERATORS: &[&str] = &["crates/battalion-host/src/bin/bake/mod.rs"];

/// LICENSE-FIX-1 (owner 2026-12-06): "The land is MPL, everything on it is Apache-2". The templates a new app is copied
/// from are Apache-2.0, so the app made from them is too.
fn licence_of(rel: &str) -> &'static str {
    // LICENSE-FIX-1 (owner 2026-12-06): apps are Apache-2.0, only the OS core is MPL-2.0. App templates and example apps
    // (OS-WINMODE-1 examples/window-lab) are apps.
    if rel.starts_with("templates/") || rel.starts_with("examples/") {
        "Apache-2.0"
    } else {
        "MPL-2.0"
    }
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            // `gen` holds files the Tauri build generates; `dist` is built output.
            if !matches!(name.as_str(), "target" | ".git" | "node_modules" | "gen" | "dist") {
                walk(&p, out);
            }
        } else {
            out.push(p);
        }
    }
}

fn rel(p: &Path) -> String {
    p.strip_prefix(root()).unwrap_or(p).to_string_lossy().replace('\\', "/")
}

#[test]
fn the_root_licence_is_mpl_and_there_is_no_other() {
    let text = std::fs::read_to_string(root().join("LICENSE")).expect("root LICENSE");
    assert!(text.starts_with("Mozilla Public License Version 2.0"), "the root LICENSE is not the MPL-2.0 text");
    assert!(!root().join("LICENSE-Apache-2.0").exists(), "LICENSE-Apache-2.0 is back: BattalionOS is MPL-2.0 only");
}

#[test]
fn every_crate_and_package_is_mpl() {
    let mut files = Vec::new();
    walk(&root(), &mut files);
    let mut bad = Vec::new();
    for f in &files {
        let name = f.file_name().unwrap_or_default().to_string_lossy();
        let text = match name.as_ref() {
            "Cargo.toml" | "package.json" | "app.json" => std::fs::read_to_string(f).unwrap_or_default(),
            _ => continue,
        };
        for line in text.lines().map(str::trim) {
            let value = line.strip_prefix("license = ").or_else(|| line.strip_prefix("\"license\": "));
            if let Some(v) = value {
                let v = v.trim_end_matches(',').trim_matches('"');
                if v != licence_of(&rel(f)) {
                    bad.push(format!("{}: licence `{v}`", rel(f)));
                }
            }
        }
    }
    assert!(bad.is_empty(), "BattalionOS is MPL-2.0 (LICENSE-2):\n  {}", bad.join("\n  "));
}

#[test]
fn every_spdx_header_is_mpl() {
    let mut files = Vec::new();
    walk(&root(), &mut files);
    let mut bad = Vec::new();
    for f in &files {
        let r = rel(f);
        if THIRD_PARTY.iter().any(|(p, _)| r.starts_with(p)) || USER_APP_GENERATORS.contains(&r.as_str()) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(f) else { continue };
        let id = text.lines().take(6).find_map(|l| l.split("SPDX-License-Identifier:").nth(1));
        if let Some(id) = id {
            let id = id.trim().trim_end_matches("-->").trim().trim_end_matches("*/").trim();
            if id != licence_of(&r) {
                bad.push(format!("{r}: SPDX `{id}`"));
            }
        }
    }
    assert!(bad.is_empty(), "every BattalionOS source is MPL-2.0 (LICENSE-2); third party goes on THIRD_PARTY:\n  {}", bad.join("\n  "));
}
