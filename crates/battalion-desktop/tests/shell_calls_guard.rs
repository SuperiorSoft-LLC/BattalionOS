// SPDX-License-Identifier: MPL-2.0
//! OS-INBOX-SIGN (bugs d95e21e0 and ee14df7d, found in the Sandbox on the signed dev.5): the shell UI (`ui/src/os.ts`) calls
//! Tauri commands by name. Two things broke without any test noticing, and both are checked here as text (no GUI feature):
//!  1. a command the UI calls had no `allow-...` in the window's capability file, so the call was refused at run time with
//!     "Command os_ask_reply not allowed by ACL" (the ask window could show a request but never answer it);
//!  2. an argument the UI sends was not a parameter of the Tauri command, so it was dropped before the host saw it
//!     (`os_keystore_unlock` lost `stayOpen`: the "stay open" box did nothing).

use std::collections::BTreeSet;

fn read(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)).unwrap().replace("\r\n", "\n")
}

/// Every `call("os_x", { a, b: c })` of the shell UI: the command and the top-level keys of its argument object.
fn ui_calls(src: &str) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(p) = src[from..].find("call") {
        let s = from + p;
        from = s + 4;
        let rest = &src[s..];
        let head = &rest[..rest.len().min(90)];
        let Some(par) = head.find('(') else { continue };
        let after = rest[par + 1..].trim_start();
        if !after.starts_with("\"os_") {
            continue;
        }
        let name: String = after[1..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        let tail = after[1 + name.len() + 1..].trim_start();
        let mut keys = Vec::new();
        if let Some(t) = tail.strip_prefix(',') {
            let t = t.trim_start();
            if t.starts_with('{') {
                let (mut depth, mut cur) = (0i32, String::new());
                let mut parts = Vec::new();
                for ch in t.chars() {
                    match ch {
                        '{' | '[' | '(' => {
                            depth += 1;
                            if depth > 1 {
                                cur.push(ch);
                            }
                        }
                        '}' | ']' | ')' => {
                            depth -= 1;
                            if depth == 0 {
                                parts.push(std::mem::take(&mut cur));
                                break;
                            }
                            cur.push(ch);
                        }
                        ',' if depth == 1 => parts.push(std::mem::take(&mut cur)),
                        _ => cur.push(ch),
                    }
                }
                for part in parts {
                    let part = part.trim();
                    if part.is_empty() || part.starts_with("...") {
                        continue;
                    }
                    let key: String = part.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
                    if !key.is_empty() {
                        keys.push(key);
                    }
                }
            }
        }
        out.push((name, keys));
    }
    out
}

fn snake(camel: &str) -> String {
    let mut s = String::new();
    for c in camel.chars() {
        if c.is_ascii_uppercase() {
            s.push('_');
            s.push(c.to_ascii_lowercase());
        } else {
            s.push(c);
        }
    }
    s
}

/// The parameter names of `fn name(` in `src` (None when the command is not defined there).
fn params_of(src: &str, name: &str) -> Option<BTreeSet<String>> {
    let sig = [format!("pub async fn {name}("), format!("pub fn {name}(")].iter().find_map(|s| src.find(s.as_str()).map(|i| i + s.len()))?;
    let mut depth = 1;
    let mut end = sig;
    for (i, ch) in src[sig..].char_indices() {
        match ch {
            '(' | '<' | '[' => depth += 1,
            ')' | '>' | ']' => {
                depth -= 1;
                if depth == 0 {
                    end = sig + i;
                    break;
                }
            }
            _ => {}
        }
    }
    let mut names = BTreeSet::new();
    let (mut d, mut cur) = (0i32, String::new());
    let mut parts = Vec::new();
    for ch in src[sig..end].chars() {
        match ch {
            '(' | '<' | '[' => {
                d += 1;
                cur.push(ch)
            }
            ')' | '>' | ']' => {
                d -= 1;
                cur.push(ch)
            }
            ',' if d == 0 => parts.push(std::mem::take(&mut cur)),
            _ => cur.push(ch),
        }
    }
    parts.push(cur);
    for p in parts {
        let p = p.trim();
        if let Some((n, ty)) = p.split_once(':') {
            names.insert(n.trim().to_string());
        }
    }
    Some(names)
}

#[test]
fn every_command_the_shell_ui_calls_is_allowed_to_the_window_that_calls_it() {
    let ui = read("ui/src/os.ts");
    let mut caps = String::new();
    for e in std::fs::read_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities")).unwrap().flatten() {
        if e.path().extension().is_some_and(|x| x == "json") {
            caps.push_str(&std::fs::read_to_string(e.path()).unwrap());
        }
    }
    let src = read("src/commands.rs");
    let mut missing = Vec::new();
    for (name, _) in ui_calls(&ui) {
        // only commands this crate defines as Tauri commands (the rest are answered by the shell table over the web socket)
        if !src.contains(&format!("fn {name}(")) {
            continue;
        }
        let perm = format!("allow-{}\"", name.replace('_', "-"));
        if !caps.contains(&perm) {
            missing.push(name);
        }
    }
    missing.sort();
    missing.dedup();
    assert!(missing.is_empty(), "the shell UI calls these Tauri commands but no capability file allows them (\"Command .. not allowed by ACL\" at run time): {missing:?}");
}

#[test]
fn every_argument_the_shell_ui_sends_is_a_parameter_of_the_tauri_command() {
    let ui = read("ui/src/os.ts");
    let src = read("src/commands.rs");
    let mut dropped = Vec::new();
    for (name, keys) in ui_calls(&ui) {
        let Some(params) = params_of(&src, &name) else { continue };
        for k in keys {
            if !params.contains(&snake(&k)) {
                dropped.push(format!("{name}: {k}"));
            }
        }
    }
    dropped.sort();
    dropped.dedup();
    assert!(dropped.is_empty(), "the UI sends arguments the Tauri command does not take, so Tauri drops them before the host: {dropped:?}");
}

#[test]
fn the_call_scanner_finds_what_it_must() {
    // The guard above is only worth something if it sees the calls it is about.
    let calls = ui_calls(&read("ui/src/os.ts"));
    assert!(calls.len() > 50, "found {} calls", calls.len());
    let unlock = calls.iter().find(|(n, _)| n == "os_keystore_unlock").expect("os_keystore_unlock call");
    assert!(unlock.1.contains(&"stayOpen".to_string()), "{:?}", unlock.1);
    assert!(calls.iter().any(|(n, _)| n == "os_ask_reply"));
    assert_eq!(params_of(&read("src/commands.rs"), "os_keystore_unlock").map(|p| p.contains("passphrase")), Some(true));
}
