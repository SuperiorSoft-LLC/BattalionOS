// SPDX-License-Identifier: MPL-2.0
//! UNIFY-3: "a phone" is `bos_mobile` (android or ios), never `target_os = "android"`. Only the Android JNI files and the
//! Android self-updater may name android itself.
use std::path::{Path, PathBuf};

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n == "target" || n == "node_modules") {
                continue;
            }
            walk(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn no_target_os_android_outside_jni_files() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files = Vec::new();
    walk(crates, &mut files);
    let needle = format!("target_os = \"{}\"", "android");
    let mut bad = Vec::new();
    for f in files {
        let name = f.file_name().unwrap().to_string_lossy().to_string();
        let in_android = f.components().any(|c| c.as_os_str() == "battalion-android");
        if f.ends_with("mobile_cfg_guard.rs") || (in_android && (name.ends_with("_jni.rs") || name == "selfupdate.rs" || name == "lib.rs")) {
            continue;
        }
        let text = std::fs::read_to_string(&f).unwrap();
        for (i, l) in text.lines().enumerate() {
            if l.contains(&needle) {
                bad.push(format!("{}:{}", f.display(), i + 1));
            }
        }
    }
    assert!(bad.is_empty(), "use bos_mobile instead of target_os android at: {bad:?}");
}

/// The `tauri-plugin-*` names in a Cargo.toml's phone section (`cfg(any(target_os = "android", target_os = "ios"))`).
fn phone_add_ons(toml: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(toml).unwrap();
    let mut out = Vec::new();
    let mut in_phone = false;
    for l in text.lines().map(str::trim) {
        if l.starts_with('[') {
            in_phone = l.starts_with("[target.") && l.contains("ios") && l.contains("dependencies");
            continue;
        }
        if in_phone && l.starts_with("tauri-plugin-") {
            out.push(l.split(['=', ' ']).next().unwrap().to_string());
        }
    }
    out.sort();
    out
}

/// ANDROID-FIX-1: tauri-build wires an add-on's Android library only for the APP crate's direct deps, so every Tauri add-on the
/// desktop crate registers on a phone must also be a phone dep of battalion-android (else the APK dies at launch with
/// ClassNotFoundException on the add-on's Kotlin class).
#[test]
fn phone_add_ons_are_direct_deps_of_the_android_app() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let desk = phone_add_ons(&crates.join("battalion-desktop/Cargo.toml"));
    let app = phone_add_ons(&crates.join("battalion-android/Cargo.toml"));
    assert!(!desk.is_empty(), "battalion-desktop/Cargo.toml: no phone tauri-plugin-* found (the guard's parser is stale)");
    let missing: Vec<&String> = desk.iter().filter(|p| !app.contains(p)).collect();
    assert!(missing.is_empty(), "battalion-android/Cargo.toml must list these phone add-ons directly (tauri-build wires only direct deps): {missing:?}");
}
