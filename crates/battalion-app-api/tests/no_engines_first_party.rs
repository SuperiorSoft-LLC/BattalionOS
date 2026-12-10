// SPDX-License-Identifier: MPL-2.0
//! PHONE-SYNC-LIVE-1 guard: no first-party app manifest in this repository gates on `engines.battalionos`. The phone OS has its
//! own version line (0.1.x) next to the desktop's (0.2.x), so such a range refuses the app on every phone (Calendar 0.4.0/0.4.1
//! did, and phones kept 0.3.x with no collection). Gate a feature on an API in `requires` (e.g. `bos.collections`) instead.

use std::path::{Path, PathBuf};

fn manifests(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name();
        let name = name.to_string_lossy();
        if p.is_dir() {
            if !matches!(name.as_ref(), "target" | "node_modules" | ".git" | "dist" | "gen") {
                manifests(&p, out);
            }
        } else if name == "app.json" {
            out.push(p);
        }
    }
}

#[test]
fn no_first_party_app_uses_engines_battalionos() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut found = Vec::new();
    for d in ["fixtures", "templates", "examples", "packaging", "crates"] {
        manifests(&root.join(d), &mut found);
    }
    assert!(!found.is_empty(), "no app.json found under {}", root.display());
    let bad: Vec<String> = found
        .iter()
        .filter(|p| {
            let v: serde_json::Value = std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
            v.get("engines").and_then(|e| e.get("battalionos")).is_some()
        })
        .map(|p| p.display().to_string())
        .collect();
    assert!(bad.is_empty(), "gate on `requires` (an API such as bos.collections), not engines.battalionos: {bad:?}");
}
