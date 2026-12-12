// SPDX-License-Identifier: MPL-2.0
//! WEB-1 guard: every Tauri command's body is in exactly one place: the transport-neutral shell table
//! (`battalion_host::shell::ShellApi::commands`, its Tauri command then a one-line adapter) or `shell_lists::DESKTOP_ONLY`, each
//! entry with its reason. WEB-1B emptied and removed the third list (NOT_YET_MOVED): a command that needs no window is in the
//! table. Reads the sources as text, so it runs without the GUI feature.

use battalion_desktop::shell_lists::DESKTOP_ONLY;
use battalion_host::shell::ShellApi;
use std::collections::{BTreeMap, BTreeSet};

/// Every `#[tauri::command]` of the crate's sources: name -> (file, the item's text up to the next command).
fn tauri_commands() -> BTreeMap<String, (String, String)> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut out = BTreeMap::new();
    for e in std::fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_none_or(|x| x != "rs") {
            continue;
        }
        // A checkout with `core.autocrlf` has CRLF files: read the text with LF, or a CRLF file's commands are not seen.
        let text = std::fs::read_to_string(&p).unwrap().replace("\r\n", "\n");
        for chunk in text.split("\n#[tauri::command]\n").skip(1) {
            let name = chunk.split("fn ").nth(1).unwrap().split('(').next().unwrap().trim().to_string();
            let item = chunk.split("\n}\n").next().unwrap().to_string();
            let file = p.file_name().unwrap().to_string_lossy().into_owned();
            assert!(out.insert(name.clone(), (file, item)).is_none(), "{name} is defined twice");
        }
    }
    out
}

#[test]
fn every_tauri_command_is_in_the_shell_table_or_on_one_list() {
    let commands = tauri_commands();
    assert!(commands.len() > 100, "the scan found only {} commands: did the sources move?", commands.len());
    let table: BTreeSet<&str> = ShellApi::commands().collect();
    let desktop: BTreeSet<&str> = DESKTOP_ONLY.iter().map(|(n, _)| *n).collect();
    assert_eq!(desktop.len(), DESKTOP_ONLY.len(), "a name is on DESKTOP_ONLY twice");
    let mut wrong = Vec::new();
    for name in commands.keys() {
        match (table.contains(name.as_str()), desktop.contains(name.as_str())) {
            (false, false) => wrong.push(format!("{name}: in neither the shell table (battalion_host::shell) nor shell_lists::DESKTOP_ONLY")),
            (true, true) => wrong.push(format!("{name}: in both the shell table and DESKTOP_ONLY")),
            _ => {}
        }
    }
    for name in table.iter().chain(&desktop) {
        if !commands.contains_key(*name) {
            wrong.push(format!("{name}: listed, but there is no such Tauri command"));
        }
    }
    for (name, why) in DESKTOP_ONLY {
        if why.trim().len() < 10 {
            wrong.push(format!("{name}: give the reason it is not in the shell table"));
        }
    }
    assert!(wrong.is_empty(), "WEB-1: {wrong:#?}");
}

#[test]
fn a_shell_table_command_is_a_one_line_adapter_over_its_own_name() {
    let commands = tauri_commands();
    for name in ShellApi::commands() {
        let (file, item) = &commands[name];
        let body: Vec<&str> = item.lines().skip(1).map(str::trim).filter(|l| !l.is_empty()).collect();
        assert_eq!(body.len(), 1, "{name} ({file}) is not a one-line adapter: {body:#?}");
        assert!(body[0].starts_with(&format!("shell_call(&window, &host, \"{name}\", ")), "{name} ({file}) does not call the shell table under its own name: {}", body[0]);
    }
}

#[test]
fn no_command_left_in_the_tauri_crate_reaches_a_moved_body() {
    // A desktop-only command calls the shell only through the shared helpers of the table, never another
    // command's adapter (`shell_call` with a different name would run that command's checks, not its own).
    let commands = tauri_commands();
    for (name, (file, item)) in &commands {
        if ShellApi::commands().any(|n| n == name) {
            continue;
        }
        assert!(!item.contains("shell_call("), "{name} ({file}) calls a shell table command; move it into the table instead");
    }
}

/// UNIFY-4 (`docs/unify.md` 2.1, 6): the lock, the sign-in screen's calls, the pickers, install from a folder, a linked repo, "open in
/// the browser" and `os_window_info` are the shell table's (their native step a `ShellHooks` method). DESKTOP_ONLY keeps the 15 that
/// are the native window or the page server (the 4 OS update commands moved to the table in UNIFY-7): exactly these 15.
#[test]
fn unify_4_left_only_the_native_window_the_page_server_and_the_updater_on_desktop_only() {
    let moved = ["os_window_info", "os_lock", "os_login_users", "os_login_submit", "os_login_guest", "os_frame_pick_file", "os_frame_pick_folder", "os_install_from_folder", "os_local_repo_link", "os_frame_open_external"];
    let table: BTreeSet<&str> = ShellApi::commands().collect();
    for name in moved {
        assert!(table.contains(name), "{name} must be a shell table command (UNIFY-4)");
        assert!(!DESKTOP_ONLY.iter().any(|(n, _)| *n == name), "{name} is back on DESKTOP_ONLY");
    }
    let expected: BTreeSet<&str> = ["os_main_inset", "os_exit", "os_show_desktop", "os_open_app_window", "os_close_app_window", "os_notice_click", "os_open_login", "os_login_done", "os_frame_login_open", "os_frame_login_close", "os_app_page", "os_terminal_open", "os_term_attach", "os_term_write", "os_term_resize"].into_iter().collect();
    let actual: BTreeSet<&str> = DESKTOP_ONLY.iter().map(|(n, _)| *n).collect();
    assert_eq!(DESKTOP_ONLY.len(), 15, "UNIFY-4/7 done-when: exactly the 15 native commands; a new one needs its reason and this count");
    assert_eq!(actual, expected, "DESKTOP_ONLY must be exactly docs/unify.md 2.1's 15 native commands");
}
