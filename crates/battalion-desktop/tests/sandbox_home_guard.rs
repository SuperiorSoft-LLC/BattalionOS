// SPDX-License-Identifier: MPL-2.0
//! QA-SANDBOX-HOME-1: the desktop start checks `home_guard::check` (a test identifier or a sandbox program never opens the
//! person's own home) BEFORE anything opens, creates or logs into a home, and before the single-instance hand-off. Reads
//! main.rs as text, so it runs without the GUI: `cargo test -p battalion-desktop --no-default-features --test sandbox_home_guard`.

use std::path::Path;

fn main_rs() -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/main.rs")).expect("read src/main.rs").replace("\r\n", "\n")
}

/// The GUI `main` only (the non-GUI `main` below it opens no home).
fn gui_main(src: &str) -> &str {
    let start = src.find("#[cfg(feature = \"gui\")]\nfn main()").expect("the gui main");
    let end = src[start..].find("#[cfg(not(feature = \"gui\"))]").map(|e| start + e).unwrap_or(src.len());
    &src[start..end]
}

fn pos(body: &str, needle: &str) -> usize {
    body.find(needle).unwrap_or_else(|| panic!("main.rs no longer has `{needle}`: update this guard with the start order"))
}

#[test]
fn the_home_guard_runs_before_any_home_is_touched_or_handed_off() {
    let src = main_rs();
    let body = gui_main(&src);
    let guard = pos(body, "home_guard::check(");
    for later in ["Paths::from_env()", "paths.ensure()", "oslog::init(", "instance::guard(", "boot::begin(", "Host::new("] {
        assert!(guard < pos(body, later), "home_guard::check must come before `{later}` in the GUI main");
    }
    // A refusal ends the start: it does not fall through to the home.
    let after = &body[guard..pos(body, "Paths::from_env()")];
    assert!(after.contains("std::process::exit("), "a refused start must exit before the home is resolved");
}

#[test]
fn the_home_guard_is_given_the_built_identifier_not_the_per_home_one() {
    let src = main_rs();
    let body = gui_main(&src);
    // built_id is read from the context before instance_id adds a per-home suffix; the guard must see the build's own identifier.
    assert!(pos(body, "let built_id = context.config().identifier.clone()") < pos(body, "home_guard::check("));
    assert!(pos(body, "home_guard::check(") < pos(body, "instance::instance_id("));
}
