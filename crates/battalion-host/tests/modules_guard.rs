// SPDX-License-Identifier: MPL-2.0
//! MOD-BASE-1 guard: modules never import each other; they meet only on the bus (`Slot::call` / `Dispatch`, by prefix string).
//! A module's own file (its non-test code) names no other module's Rust path. Add a module here when it gets a slot.
use std::path::Path;

/// (file under `src/`, the Rust path tokens that name THIS module in code).
const MODULES: &[(&str, &[&str])] = &[
    ("modules/notices.rs", &["modules::notices", "notices::Notices"]),
    ("modules/openwith.rs", &["modules::openwith", "openwith::OpenWith", "openwith_logic::"]),
    ("modules/schedule.rs", &["modules::schedule", "schedule::Schedule", "schedule_logic::"]),
    ("collsync/module.rs", &["collsync::module", "module::Sync"]),
    ("armory/catalogmod.rs", &["armory::catalogmod", "catalogmod::"]),
    ("armory/pcrepo/noticebus.rs", &["pcrepo::noticebus", "noticebus::"]),
    ("armory/pcnotices.rs", &["pcnotices::"]),
];

/// The tokens of other modules found in `code` (the part before a `#[cfg(test)]` block; tests may wire modules together).
fn violations(code: &str, own: &[&str], all: &[(&str, &[&str])]) -> Vec<String> {
    let code = code.split("#[cfg(test)]").next().unwrap_or("");
    let mut out = Vec::new();
    for (line_no, line) in code.lines().enumerate() {
        let t = line.trim_start();
        if t.starts_with("//") {
            continue;
        }
        for (_, toks) in all {
            if toks.as_ptr() == own.as_ptr() {
                continue;
            }
            for tok in *toks {
                if line.contains(tok) {
                    out.push(format!("line {}: `{tok}`", line_no + 1));
                }
            }
        }
    }
    out
}

#[test]
fn modules_never_import_each_other() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for (file, own) in MODULES {
        let text = std::fs::read_to_string(src.join(file)).unwrap_or_else(|e| panic!("{file}: {e} (a renamed module file: update modules_guard.rs)"));
        assert!(!text.is_empty(), "{file} is empty");
        let v = violations(&text, own, MODULES);
        assert!(v.is_empty(), "{file} names another module's path (use the bus, not an import): {v:?}");
    }
}

#[test]
fn the_guard_catches_an_import_and_ignores_comments_and_tests() {
    let own = MODULES[0].1;
    assert!(violations("use crate::armory::pcnotices::slot;\n", own, MODULES).len() == 1);
    assert!(violations("// see pcnotices::slot\nfn f() {}\n", own, MODULES).is_empty());
    assert!(violations("fn f() {}\n#[cfg(test)]\nmod t { use super::pcnotices::x; }\n", own, MODULES).is_empty());
    assert!(violations("use crate::modules::notices::Notices;\n", own, MODULES).is_empty(), "its own path is fine");
}
