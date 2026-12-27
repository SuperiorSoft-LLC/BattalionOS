// SPDX-License-Identifier: MPL-2.0
//! FS-PRIVATE-1 (ticket 411d13fc): the phone app is built from this crate without its desktop-only modules (`src/lib.rs`:
//! `#[cfg(.. not(bos_mobile) ..)] pub mod x;`). Code that a phone build keeps may not name one of them: `cargo tauri android build`
//! failed on `crate::front::NO_BRIDGE` while every desktop test passed. Reads the sources as text, so it runs with the normal
//! tests and needs no phone tools. The full type-check is `scripts/phone-check.sh`.

use std::collections::BTreeSet;
use std::ops::Range;

/// `text` with comments and string contents blanked (same length, same lines), so braces and names in them do not count.
fn code_only(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = b.to_vec();
    let blank = |out: &mut Vec<u8>, r: Range<usize>| out[r].iter_mut().filter(|c| **c != b'\n').for_each(|c| *c = b' ');
    let mut i = 0;
    while i < b.len() {
        let rest = &b[i..];
        if rest.starts_with(b"//") {
            let end = rest.iter().position(|c| *c == b'\n').map_or(b.len(), |n| i + n);
            blank(&mut out, i..end);
            i = end;
        } else if rest.starts_with(b"/*") {
            let end = text[i..].find("*/").map_or(b.len(), |n| i + n + 2);
            blank(&mut out, i..end);
            i = end;
        } else if b[i] == b'r' && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_')) && rest[1..].iter().find(|c| **c != b'#') == Some(&b'"') {
            let hashes = rest[1..].iter().take_while(|c| **c == b'#').count();
            let close = format!("\"{}", "#".repeat(hashes));
            let from = i + hashes + 2;
            let end = text[from..].find(&close).map_or(b.len(), |n| from + n);
            blank(&mut out, from..end);
            i = (end + close.len()).min(b.len());
        } else if b[i] == b'"' {
            let mut j = i + 1;
            while j < b.len() && b[j] != b'"' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            blank(&mut out, i + 1..j.min(b.len()));
            i = j + 1;
        } else if b[i] == b'\'' && (rest.get(2) == Some(&b'\'') || rest.get(1) == Some(&b'\\')) {
            // A character, never a lifetime.
            let from = if rest[1] == b'\\' { i + 3 } else { i + 2 };
            let end = b[from.min(b.len())..].iter().position(|c| *c == b'\'').map_or(b.len(), |n| from + n);
            blank(&mut out, i + 1..end);
            i = end + 1;
        } else {
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

/// Does this `cfg(..)` leave the item out of a phone build? (`desktop` is Tauri's own name for "not a phone".)
fn not_on_a_phone(cfg: &str) -> bool {
    let c: String = cfg.chars().filter(|c| !c.is_whitespace()).collect();
    if c.contains("any(") {
        return false; // one of several: a phone may still have it
    }
    let word = |w: &str| c.split(|ch: char| !(ch.is_alphanumeric() || ch == '_')).any(|x| x == w);
    c.contains("not(bos_mobile)") || c.contains("not(mobile)") || (!c.contains("not(") && ["desktop", "windows", "test"].iter().any(|w| word(w)))
}

/// The end of the item (or statement, field, argument) that starts at `from`: its `;` or `,`, or the `}` that closes its body.
fn item_end(code: &str, from: usize) -> usize {
    let start = code[from..].trim_start();
    let to_semicolon = ["let ", "use ", "pub use ", "const ", "static ", "type "].iter().any(|k| start.starts_with(k));
    // A `,` ends a field or an argument, never a function (`-> Result<A, B>`) or another item with a body.
    let has_body = ["fn ", "async ", "unsafe ", "pub ", "pub(", "impl", "mod ", "struct ", "enum ", "trait "].iter().any(|k| start.starts_with(k));
    let mut depth = 0i32;
    for (n, c) in code[from..].char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' => depth -= 1,
            '}' => {
                depth -= 1;
                if depth == 0 && !to_semicolon {
                    return from + n + 1;
                }
            }
            ';' if depth == 0 => return from + n + 1,
            ',' if depth == 0 && !to_semicolon && !has_body => return from + n + 1,
            _ => {}
        }
        if depth < 0 {
            return from + n;
        }
    }
    code.len()
}

/// The parts of `code` a phone build leaves out: every item under a `#[cfg(..)]` that says so.
fn desktop_parts(code: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    for (at, _) in code.match_indices("#[cfg(") {
        let Some(len) = code[at..].find(")]") else { continue };
        if !not_on_a_phone(&code[at + 6..at + len]) {
            continue;
        }
        // Further attributes belong to the same item.
        let mut from = at + len + 2;
        while code[from..].trim_start().starts_with("#[") {
            let skip = code[from..].len() - code[from..].trim_start().len();
            let Some(end) = code[from..].find(']') else { break };
            from += end.max(skip) + 1;
        }
        out.push(at..item_end(code, from));
    }
    out
}

/// The modules of `lib.rs` (its code) that a phone build does not have.
fn desktop_modules(lib: &str) -> BTreeSet<String> {
    desktop_parts(lib).into_iter().filter_map(|r| lib[r].split("pub mod ").nth(1).and_then(|m| m.split(';').next()).map(|m| m.trim().to_string())).collect()
}

/// `(line, module)` of every use of a desktop-only module in code a phone build keeps.
fn wrong_uses(code: &str, modules: &BTreeSet<String>) -> Vec<(usize, String)> {
    let skip = desktop_parts(code);
    let mut out = Vec::new();
    for (at, _) in code.match_indices("crate::") {
        let name: String = code[at + 7..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        if modules.contains(&name) && !skip.iter().any(|r| r.contains(&at)) {
            out.push((code[..at].matches('\n').count() + 1, name));
        }
    }
    out
}

#[test]
fn code_a_phone_keeps_names_no_desktop_only_module() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let read = |p: &std::path::Path| code_only(&std::fs::read_to_string(p).unwrap().replace("\r\n", "\n"));
    let modules = desktop_modules(&read(&src.join("lib.rs")));
    assert!(modules.contains("front") && modules.contains("ssh_caps"), "the desktop-only modules of lib.rs: {modules:?}");
    let mut wrong = Vec::new();
    for e in std::fs::read_dir(&src).unwrap() {
        let p = e.unwrap().path();
        let stem = p.file_stem().unwrap().to_string_lossy().to_string();
        // main.rs is the desktop program; a desktop-only module may use the others.
        if p.extension().is_none_or(|x| x != "rs") || stem == "main" || modules.contains(&stem) {
            continue;
        }
        wrong.extend(wrong_uses(&read(&p), &modules).into_iter().map(|(line, m)| format!("src/{stem}.rs:{line} uses crate::{m}")));
    }
    assert!(wrong.is_empty(), "the phone app would not compile: these modules are not built for a phone (src/lib.rs). Move what both need to a module both have, or put #[cfg(desktop)] on the use:\n{}", wrong.join("\n"));
}

#[test]
fn the_guard_sees_the_fault_it_is_for() {
    let lib = "#[cfg(feature = \"gui\")]\npub mod commands;\n#[cfg(all(feature = \"gui\", not(bos_mobile)))]\npub mod front;\npub mod x;\n";
    let modules = desktop_modules(&code_only(lib));
    assert_eq!(modules.iter().collect::<Vec<_>>(), ["front"]);
    // The line that broke the phone build (5c7a7cb).
    let bad = "fn a() {\n    let w = w\n        .initialization_script(crate::front::NO_BRIDGE)\n        .build();\n}\n";
    assert_eq!(wrong_uses(bad, &modules), [(3, "front".to_string())]);
    let good = "// crate::front::x\n#[cfg(desktop)]\nfn a() { crate::front::x(); }\nfn b() {\n    #[cfg(not(bos_mobile))]\n    let y = { 1 } + crate::front::y();\n    #[cfg(not(bos_mobile))]\n    crate::front::z();\n}\n";
    assert_eq!(wrong_uses(&code_only(good), &modules), []);
    let generics = "#[cfg(not(bos_mobile))]\nfn a() -> Result<A, B> {\n    crate::front::x()\n}\n";
    assert_eq!(wrong_uses(generics, &modules), []);
    // The item after a desktop-only one counts again.
    let after = "#[cfg(desktop)]\nfn a() { crate::front::x(); }\nfn b() { crate::front::x(); }\n";
    assert_eq!(wrong_uses(after, &modules), [(3, "front".to_string())]);
}
