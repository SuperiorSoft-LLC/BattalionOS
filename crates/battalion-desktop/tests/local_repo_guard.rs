// SPDX-License-Identifier: MPL-2.0
//! BOS-LOCALREPO-1: a release build never trusts the local repo's test key, never reads its feed and never carries its test
//! identity. The local repo (scripts/local-os-repo.ps1, docs/local-repo.md) reaches a test build only through the
//! `test-update` feature's environment doors (osupdate.rs; `commands_frozen.rs` checks they sit behind the feature). These tests
//! read files as text, so they run without the GUI feature:
//! `cargo test -p battalion-desktop --no-default-features --test local_repo_guard`.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}
fn read(p: &str) -> String {
    std::fs::read_to_string(root().join(p)).unwrap_or_else(|e| panic!("{p}: {e}"))
}

/// What the local repo uses and a release must never name: its address, its key folder and key file, its test identity.
fn local_markers() -> Vec<String> {
    let id: serde_json::Value = serde_json::from_str(&read("scripts/local-repo/identity.json")).unwrap();
    let mut m = vec!["127.0.0.1:18981".to_string(), "localhost:18981".into(), "local-repo/keys".into(), "local-repo\\keys".into(), "local-test.key".into()];
    m.push(id["productName"].as_str().unwrap().to_string());
    m.push(id["identifier"].as_str().unwrap().to_string());
    m.push(id["bundle"]["windows"]["wix"]["upgradeCode"].as_str().unwrap().to_string());
    m
}

#[test]
fn the_shipped_config_trusts_only_the_pinned_key_and_the_github_feed() {
    let conf: serde_json::Value = serde_json::from_str(&read("crates/battalion-desktop/tauri.conf.json")).unwrap();
    let up = &conf["plugins"]["updater"];
    let ends = up["endpoints"].as_array().unwrap();
    assert_eq!(ends.len(), 1, "one feed");
    let url = ends[0].as_str().unwrap();
    assert!(url.starts_with("https://github.com/SuperiorSoft-LLC/BattalionOS/"), "the release feed is GitHub over https: {url}");
    let pk = b64_text(up["pubkey"].as_str().unwrap());
    assert!(pk.contains("6F8ADF0B3874237E"), "the pinned OS key is key id 6F8ADF0B3874237E, never the local test key");
    assert_eq!(conf["identifier"], "org.battalionos.desktop", "the shipped identity is the real one");
}

const HIDING_TESTS: [&str; 2] = ["crates/battalion-host/tests/fs_private.rs", "crates/battalion-host/tests/local_repo.rs"];
/// The default of `fs.private` (battalion-fs), word for word.
const HIDDEN_FROM_APPS: &str = r#"pub const DEFAULT: &[&str] = &["Dev/work", "Dev/local-repo/keys", "Dev/local-repo/test-keys"];"#;

#[test]
fn no_shipped_source_or_config_names_the_local_repo() {
    let markers = local_markers();
    let mut files = Vec::new();
    for dir in ["crates", "packaging", ".github"] {
        walk(&root().join(dir), &mut files);
    }
    assert!(files.len() > 20, "the walk found the sources");
    for f in files {
        let rel = f.strip_prefix(root()).unwrap().to_string_lossy().replace('\\', "/");
        // This guard names the markers itself.
        if rel.ends_with("tests/local_repo_guard.rs") {
            continue;
        }
        let Ok(mut text) = std::fs::read_to_string(&f) else { continue };
        // FS-PRIVATE-1: the one line that HIDES the key folders from apps. It trusts and reads nothing there; the rest of the file is checked.
        if rel == "crates/battalion-fs/src/private.rs" {
            assert_eq!(text.matches(HIDDEN_FROM_APPS).count(), 1, "{rel}: the hide list changed, look at it again");
            text = text.replace(HIDDEN_FROM_APPS, "");
        }
        // The tests that prove apps cannot reach that folder have to name it (no test ships); every other marker is checked there too.
        if HIDING_TESTS.contains(&rel.as_str()) {
            text = text.replace("local-repo/keys", "");
        }
        for m in &markers {
            assert!(!text.contains(m.as_str()), "{rel} names the local repo ({m}): a release build must never carry it");
        }
    }
}

/// The key is base64 of a `.pub` text file (a tiny reader: the crate has no base64 dependency).
fn b64_text(s: &str) -> String {
    let t = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u32, 0);
    for c in s.bytes().filter(|c| *c != b'=') {
        acc = acc << 6 | t.iter().position(|x| *x == c).expect("base64") as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if p.is_dir() {
            if !matches!(name.as_str(), "target" | "node_modules" | "dist" | "gen" | ".bundled") {
                walk(&p, out);
            }
        } else if [".rs", ".json", ".toml", ".yml", ".yaml", ".ps1", ".wxs", ".ts", ".tsx", ".js", ".mjs"].iter().any(|x| name.ends_with(x)) {
            out.push(p);
        }
    }
}

#[test]
fn the_unattended_update_poll_is_a_test_build_door_only() {
    // The local repo's scenario installs N+1 with no click: BATTALION_OS_UPDATE_POLL_SECS, read only under `test-update`.
    let src = read("crates/battalion-desktop/src/osupdate.rs");
    let code = src.split("#[cfg(test)]").next().unwrap();
    let at = code.find("\"BATTALION_OS_UPDATE_POLL_SECS\"").expect("the poll door is there");
    assert!(code[..at].rfind("#[cfg(feature = \"test-update\")]").is_some_and(|f| at - f < 200), "the poll must sit behind test-update");
    assert_eq!(code.matches("BATTALION_OS_UPDATE_POLL_SECS\")").count(), 1, "read in one place");
    // Nothing turns WebView2 DevTools on for any build.
    for f in ["crates/battalion-desktop/Cargo.toml", "crates/battalion-desktop/src/os_window.rs", "crates/battalion-desktop/tauri.conf.json"] {
        assert!(!read(f).contains("devtools"), "{f} turns devtools on");
    }
}

#[test]
fn the_release_workflow_builds_no_test_build() {
    let wf = read(".github/workflows/os-desktop-release.yml");
    for bad in ["test-update", "-TestBuild", "-NoSign", "-Overlay", "local-os-repo", "BATTALION_OS_UPDATE_"] {
        assert!(!wf.contains(bad), "the release workflow names {bad}");
    }
    assert!(wf.contains("release-os.ps1"), "the release workflow runs release-os.ps1");
}

#[test]
fn release_os_keeps_the_test_doors_for_test_builds_only() {
    let s = read("packaging/release-os.ps1");
    for door in [
        "if ($Overlay -and -not $TestBuild) { throw",
        "if ($NoSign -and -not $TestBuild) { throw",
        "if ($TestBuild -eq $false -and -not $BaseUrl.StartsWith('https://')) { throw",
        "if ($TestBuild) { $tauriArgs += @('--features', 'test-update') }",
    ] {
        assert!(s.contains(door), "release-os.ps1 must keep: {door}");
    }
}

#[test]
fn the_local_repo_builds_only_test_builds_with_its_own_key() {
    let s = read("scripts/local-os-repo.ps1");
    assert!(s.contains("-TestBuild -NoSign -FirstRun $plan -Overlay"), "every local build is a test build with the test identity");
    assert!(s.contains("'battalionos-signing', '.infantry-keys'"), "the real signing key folders are refused");
    let serve = read("scripts/local-repo/serve.py");
    assert!(serve.contains("(\"127.0.0.1\", port)"), "the server is loopback only");
    assert!(serve.contains("PREFIXES = (\"/os/\", \"/apps/\")"), "the server serves the feed and apps only, never keys/");
}

#[test]
fn a_failed_app_build_skips_that_app_only() {
    // BOS-PACK-PLATFORMS-1: `catalog -BuildApps` keeps the failed app's old entry, goes on, and exits 1 naming it.
    let s = read("scripts/local-os-repo.ps1");
    let build = s.find("Invoke-Native pnpm build").expect("the app build");
    let catch = &s[build..][..s[build..].find("if (-not (Test-Path (Join-Path $dist 'app.json')))").expect("the packing step")];
    for step in ["} catch {", "$plan += @{ id = $k.id; kept = $k }", "$failed += $name", "continue"] {
        assert!(catch.contains(step), "a failed build must keep: {step}");
    }
    assert!(s.contains("if ($x.kept) { $entries += $x.kept; continue }"), "the kept entry goes into the new catalog");
    assert!(s.contains("if ($failed) { Fail \"not packed: "), "the failures are reported at the end with exit 1");
}
