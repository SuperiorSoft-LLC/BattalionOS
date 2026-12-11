// SPDX-License-Identifier: MPL-2.0
//! UNIFY-2 guard: ONE command list for the desktop program and the phone app (`src/handlers.rs`, `bos_handlers!`). Every
//! `#[tauri::command]` of this crate is in it exactly once; the desktop-only arm holds exactly `shell_lists::NOT_ON_MOBILE` (each
//! with its reason); both programs register through the macro and keep no list of their own; the phone's own extra commands are
//! only its OS updater. Reads the sources as text, so it runs without the GUI feature. Design: `docs/unify.md` 3.2.

use battalion_desktop::shell_lists::NOT_ON_MOBILE;
use std::collections::BTreeSet;

fn read(rel: &str) -> String {
    // A checkout with `core.autocrlf` has CRLF files: read the text with LF.
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)).unwrap().replace("\r\n", "\n")
}

/// Every `#[tauri::command]` fn name of `src/`.
fn tauri_commands() -> BTreeSet<String> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut out = BTreeSet::new();
    for e in std::fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_none_or(|x| x != "rs") {
            continue;
        }
        let text = std::fs::read_to_string(&p).unwrap().replace("\r\n", "\n");
        for chunk in text.split("\n#[tauri::command]\n").skip(1) {
            let name = chunk.split("fn ").nth(1).unwrap().split('(').next().unwrap().trim().to_string();
            assert!(out.insert(name.clone()), "{name} is defined twice");
        }
    }
    out
}

/// The `$crate::...::name` entries of a block of the macro file: the command names, in order.
fn entries(block: &str) -> Vec<String> {
    // A command line is `$crate::<module>::os_<name>,`; the arm's own `$crate::__bos_handlers!(` is not one.
    block.lines().map(str::trim).filter_map(|l| l.strip_prefix("$crate::")).filter(|l| l.ends_with(',')).map(|l| l.trim_end_matches(',').rsplit("::").next().unwrap().to_string()).collect()
}

/// (shared list, desktop-only arm) of `src/handlers.rs`.
fn macro_lists() -> (Vec<String>, Vec<String>) {
    let src = read("src/handlers.rs");
    let desktop = src.split("(desktop) => {").nth(1).and_then(|r| r.split("(mobile").next()).expect("the desktop arm of bos_handlers!");
    let shared = src.split("::tauri::generate_handler![").nth(1).and_then(|r| r.split(']').next()).expect("the shared list in __bos_handlers!");
    (entries(shared), entries(desktop))
}

#[test]
fn every_command_is_in_the_one_list_exactly_once() {
    let (shared, desktop) = macro_lists();
    let all: Vec<&String> = shared.iter().chain(&desktop).collect();
    let set: BTreeSet<String> = all.iter().map(|s| s.to_string()).collect();
    assert_eq!(set.len(), all.len(), "a command is in bos_handlers! twice: {all:?}");
    let commands = tauri_commands();
    let missing: Vec<&String> = commands.difference(&set).collect();
    let extra: Vec<&String> = set.difference(&commands).collect();
    assert!(missing.is_empty(), "UNIFY-2: Tauri commands not registered by bos_handlers! (src/handlers.rs): {missing:?}");
    assert!(extra.is_empty(), "UNIFY-2: bos_handlers! names commands that do not exist: {extra:?}");
}

#[test]
fn the_desktop_only_arm_is_exactly_not_on_mobile_each_with_its_reason() {
    let (shared, desktop) = macro_lists();
    let listed: BTreeSet<&str> = NOT_ON_MOBILE.iter().map(|(n, _)| *n).collect();
    assert_eq!(listed.len(), NOT_ON_MOBILE.len(), "a name is on NOT_ON_MOBILE twice");
    let arm: BTreeSet<&str> = desktop.iter().map(String::as_str).collect();
    assert_eq!(arm, listed, "UNIFY-2: the desktop-only arm of bos_handlers! must be exactly shell_lists::NOT_ON_MOBILE");
    for (name, why) in NOT_ON_MOBILE {
        assert!(why.trim().len() >= 10, "{name}: give the reason the phone does not register it");
        assert!(!shared.iter().any(|s| s == name), "{name} is on NOT_ON_MOBILE but in the shared list");
    }
    // The shell table's commands are transport-neutral: the phone registers every one but the feature- or role-gated ones.
    for name in battalion_host::shell::ShellApi::commands() {
        if listed.contains(name) {
            let why = NOT_ON_MOBILE.iter().find(|(n, _)| *n == name).unwrap().1;
            assert!(why.contains("feature") || why.contains("role"), "{name} is a shell table command left off the phone without a feature or role: {why}");
        } else {
            assert!(shared.iter().any(|s| s == name), "{name} (shell table) is not in the shared list");
        }
    }
    // os_platform is the host's answer for every client, the phone included.
    assert!(shared.iter().any(|s| s == "os_platform"));
}

#[test]
fn both_programs_register_through_the_macro_and_keep_no_list_of_their_own() {
    let main = read("src/main.rs");
    assert!(main.contains("battalion_desktop::bos_handlers!(desktop)"), "the desktop program registers bos_handlers!(desktop)");
    assert!(main.contains("battalion_desktop::boot::setup("), "the desktop program runs the shared setup");
    assert!(!main.contains("generate_handler!"), "the desktop program has a command list of its own again");
    let phone = read("../battalion-android/src/lib.rs");
    assert!(!phone.contains("generate_handler!"), "the phone app has a command list of its own again");
    assert!(phone.contains("battalion_desktop::boot::setup("), "the phone app runs the shared setup");
    let call = phone.split("battalion_desktop::bos_handlers!(").nth(1).and_then(|r| r.split("))").next()).expect("the phone app registers bos_handlers!(mobile, ..)");
    let mut parts = call.split(',').map(str::trim).filter(|p| !p.is_empty());
    assert_eq!(parts.next(), Some("mobile"));
    let extras: Vec<&str> = parts.collect();
    // Only the phone's own OS updater (until UNIFY-7); nothing that duplicates a shared command.
    let (shared, _) = macro_lists();
    for e in &extras {
        assert!(e.starts_with("selfupdate::os_update_"), "the phone's extra command {e} is not its OS updater");
        let name = e.rsplit("::").next().unwrap();
        assert!(!shared.iter().any(|s| s == name), "{name} is registered twice on the phone");
    }
    let phone_updater: BTreeSet<String> = read("../battalion-android/src/selfupdate.rs")
        .split("\n#[tauri::command]\n")
        .skip(1)
        .map(|c| c.split("fn ").nth(1).unwrap().split('(').next().unwrap().trim().to_string())
        .collect();
    let named: BTreeSet<String> = extras.iter().map(|e| e.rsplit("::").next().unwrap().to_string()).collect();
    assert_eq!(named, phone_updater, "every command of selfupdate.rs is registered, and only those");
}
