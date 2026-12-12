// SPDX-License-Identifier: MPL-2.0
//! WEB-FIX-13: a test's Files never reach the person's real `BattalionOS Files`. Shared by the integration tests of
//! battalion-host (`tests/common` includes this file by path) and battalion-server (its tests include it the same way).
//!
//! Two layers, both for tests only (product code is unchanged):
//! 1. [`pin_files_root`]: a test home's `fs.root` points inside the test's own temp dir, so the owner's Files root is never
//!    the default (`<USERPROFILE>/BattalionOS Files`, the real one; 2026-12-11 a.txt and parity-wire.txt landed there).
//! 2. [`pin_user_home`]: once per test process, `USERPROFILE` and `HOME` point at a folder in the cargo target's test temp
//!    dir. A home that still misses `fs.root` then falls back there, never into the person's real home folder. A child
//!    the test spawns inherits it.
//!
//! The guard `tests/test_home_guard.rs` (battalion-host) fails when a test file starts a shell, a gateway or the file API
//! without this helper.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The variables a default Files root is read from (`battalion_fs::user_home`); both are set so a child on any OS sees it.
pub const HOME_VARS: [&str; 2] = ["USERPROFILE", "HOME"];

/// Point `USERPROFILE` and `HOME` at `<CARGO_TARGET_TMPDIR>/user-home/<test binary>` (made when missing), once per process,
/// and return that folder. It lives in the cargo target (removed by `cargo clean`), never in TMP and never in the real home.
pub fn pin_user_home() -> &'static Path {
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    HOME.get_or_init(|| {
        let exe = std::env::current_exe().ok();
        let name = exe.as_deref().and_then(Path::file_stem).map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "tests".into());
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("user-home").join(name);
        std::fs::create_dir_all(&dir).expect("create the test user home in the cargo target");
        for var in HOME_VARS {
            // SAFETY (edition 2024 marks it unsafe): set once, inside the OnceLock, before this process's test reads it.
            #[allow(unused_unsafe)]
            unsafe {
                std::env::set_var(var, &dir)
            };
        }
        dir
    })
}

/// Pin the owner's Files root of the home whose settings file is `os_json` to `root` (made when missing), keeping every other
/// key (and every other `fs` key) as it was, and pin the user home ([`pin_user_home`]). Returns `root`.
pub fn pin_files_root(os_json: &Path, root: &Path) -> PathBuf {
    pin_user_home();
    std::fs::create_dir_all(root).expect("create the test Files root");
    let mut doc: serde_json::Value = std::fs::read(os_json).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_else(|| serde_json::json!({}));
    if !doc.is_object() {
        doc = serde_json::json!({});
    }
    if !doc["fs"].is_object() {
        doc["fs"] = serde_json::json!({});
    }
    doc["fs"]["root"] = serde_json::Value::String(root.to_string_lossy().to_string());
    if let Some(parent) = os_json.parent() {
        std::fs::create_dir_all(parent).expect("create the test home");
    }
    std::fs::write(os_json, serde_json::to_vec_pretty(&doc).unwrap()).expect("write the test home's os.json");
    root.to_path_buf()
}
