// SPDX-License-Identifier: MPL-2.0
//! The os_* command list and the window capabilities are the desktop's own (one source): the list is read from
//! battalion-desktop's build.rs, the capabilities from its folder.
fn main() {
    carried();
    carried_modules();
    let desk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../battalion-desktop");
    let text = std::fs::read_to_string(desk.join("build.rs")).expect("battalion-desktop/build.rs");
    println!("cargo:rerun-if-changed={}", desk.join("build.rs").display());
    let list = text.split("const COMMANDS: &[&str] = &[").nth(1).and_then(|r| r.split("];").next()).expect("COMMANDS list in battalion-desktop/build.rs");
    // AND-BUILD-FIX-1: the list may carry `//` comment lines (SVC-APP-2 added one); drop them before splitting, or the comment
    // sticks to the next name and tauri's acl refuses to autogenerate its permission.
    let list: String = list.lines().map(|l| l.split("//").next().unwrap_or("")).collect::<Vec<_>>().join("\n");
    let commands: Vec<&'static str> = list.split(',').map(|c| c.trim().trim_matches('"')).filter(|c| !c.is_empty()).map(|c| &*Box::leak(c.to_string().into_boxed_str())).collect();
    for c in &commands {
        assert!(c.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_'), "battalion-desktop/build.rs COMMANDS: not a command name: {c:?}");
    }
    let caps = format!("{}/capabilities/*.json", desk.display()).replace('\\', "/");
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .capabilities_path_pattern(Box::leak(caps.into_boxed_str()))
            .app_manifest(tauri_build::AppManifest::new().commands(Box::leak(commands.into_boxed_slice()))),
    )
    .expect("tauri build");
}

/// PHONE-ARMORY-1: the apps this build carries (the Armory, Files: packaging/bundled-apps.json), from the folder named by
/// BOS_BUNDLED_DIR at build time (android-release.yml fills it with packaging/fetch-bundled.ps1 -Platform android-aarch64).
/// Each `<id>-<version>-android-aarch64.bosapp` and its `.minisig` is compiled in (`$OUT_DIR/carried.rs`, the CARRIED list);
/// at start the OS writes them to its home and installs them like the desktop's `bundled/` folder. Unset: a dev build carries
/// none. Set to a folder without a signature for a package: the build fails (a package is never carried unsigned).
fn carried() {
    println!("cargo:rerun-if-env-changed=BOS_BUNDLED_DIR");
    let out = std::path::Path::new(&std::env::var("OUT_DIR").expect("OUT_DIR")).join("carried.rs");
    let mut items: Vec<(String, String)> = Vec::new();
    if let Some(dir) = std::env::var_os("BOS_BUNDLED_DIR").filter(|d| !d.is_empty()) {
        let dir = std::path::PathBuf::from(dir);
        println!("cargo:rerun-if-changed={}", dir.display());
        let rd = std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("BOS_BUNDLED_DIR {}: {e}", dir.display()));
        let mut names: Vec<String> = rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with("-android-aarch64.bosapp")).collect();
        names.sort();
        assert!(!names.is_empty(), "BOS_BUNDLED_DIR {} holds no *-android-aarch64.bosapp", dir.display());
        for n in names {
            let sig = format!("{n}.minisig");
            assert!(dir.join(&sig).is_file(), "BOS_BUNDLED_DIR: {n} has no {sig}");
            for f in [n, sig] {
                let p = dir.join(&f);
                println!("cargo:rerun-if-changed={}", p.display());
                items.push((f, p.to_string_lossy().into_owned()));
            }
        }
    }
    let mut code = String::from("/// The packages this build carries: (file name, bytes).\npub const CARRIED: &[(&str, &[u8])] = &[\n");
    for (name, path) in &items {
        code.push_str(&format!("    ({name:?}, include_bytes!({path:?})),\n"));
    }
    code.push_str("];\n");
    std::fs::write(&out, code).expect("write carried.rs");
}

/// OS-MODULES-1: the signed OS modules this build carries, from `BOS_MODULES_DIR/<id>/<version>/{module.json,module.wasm,module.wasm.minisig}`
/// (packaging/build-modules.ps1's `modules` folder; android-release.yml fills it when `wasm` is on). Compiled in as
/// `$OUT_DIR/carried_modules.rs` (CARRIED_MODULES: relative path, bytes); the OS lays them under `<home>/bundled/modules` and
/// verifies each under the OS key before it loads, so the phone serves the very file the desktop does. Unset: none.
fn carried_modules() {
    println!("cargo:rerun-if-env-changed=BOS_MODULES_DIR");
    let out = std::path::Path::new(&std::env::var("OUT_DIR").expect("OUT_DIR")).join("carried_modules.rs");
    let mut items: Vec<(String, String)> = Vec::new();
    if let Some(dir) = std::env::var_os("BOS_MODULES_DIR").filter(|d| !d.is_empty()) {
        let dir = std::path::PathBuf::from(dir);
        println!("cargo:rerun-if-changed={}", dir.display());
        for id in std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("BOS_MODULES_DIR {}: {e}", dir.display())).flatten().filter(|e| e.path().is_dir()) {
            for ver in std::fs::read_dir(id.path()).expect("module folder").flatten().filter(|e| e.path().is_dir()) {
                for f in ["module.json", "module.wasm", "module.wasm.minisig"] {
                    let p = ver.path().join(f);
                    assert!(p.is_file(), "BOS_MODULES_DIR: {} is missing", p.display());
                    println!("cargo:rerun-if-changed={}", p.display());
                    items.push((format!("{}/{}/{f}", id.file_name().to_string_lossy(), ver.file_name().to_string_lossy()), p.to_string_lossy().into_owned()));
                }
            }
        }
        items.sort();
    }
    let mut code = String::from("/// The OS modules this build carries: (`<id>/<version>/<file>`, bytes).\npub const CARRIED_MODULES: &[(&str, &[u8])] = &[\n");
    for (name, path) in &items {
        code.push_str(&format!("    ({name:?}, include_bytes!({path:?})),\n"));
    }
    code.push_str("];\n");
    std::fs::write(&out, code).expect("write carried_modules.rs");
}
