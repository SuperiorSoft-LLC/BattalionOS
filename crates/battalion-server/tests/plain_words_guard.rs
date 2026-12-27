// SPDX-License-Identifier: MPL-2.0
//! BUG-HUNT-2: what a person reads names no setting and no call of the OS ("web.requestsMaxPerPerson", "os_fs_delete"): they mean
//! nothing to them. This reads the string literals of the code that answers people and fails on one that carries such a name; the
//! setting itself belongs in a comment beside the message, or in docs/.

use regex::Regex;
use std::path::{Path, PathBuf};

/// The folders whose messages reach a person.
const SOURCES: [&str; 4] = ["battalion-server/src", "battalion-host/src", "battalion-fs/src", "battalion-desktop/ui/src"];

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs" || x == "ts" || x == "tsx") && !p.ends_with("tests.rs") && !p.ends_with("test_home.rs") {
            out.push(p);
        }
    }
}

/// The lines of `text` that show a setting's name in a message: in brackets after the words, or as "set x.y".
fn shown(text: &str) -> Vec<String> {
    let setting = Regex::new(r"\((os\.json )?(web|fs|peers|armory|terminal)\.[a-z]+[A-Z]\w*(: \w+)?\)|[Ss]et (web|fs|peers|armory)\.\w+").unwrap();
    // Not "use os_fs_delete": battalion-fs says that where a phone has no recycle bin, and apps already built know it by those words
    // (packages/crud/src/stores.ts) and delete instead; nobody reads it.
    let developer = Regex::new(r"developer setting \w+\.\w+|remove it with os_[a-z_]+").unwrap();
    let body = text.split("#[cfg(test)]").next().unwrap();
    body.lines()
        .filter(|l| !l.trim_start().starts_with("//") && !l.trim_start().starts_with('*'))
        .filter(|l| l.contains(['"', '`', '>']) && (setting.is_match(l) || developer.is_match(l)))
        .map(|l| l.trim().chars().take(160).collect())
        .collect()
}

#[test]
fn no_message_shows_the_name_of_a_setting_or_a_call() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf();
    let mut all = Vec::new();
    for s in SOURCES {
        files(&crates.join(s), &mut all);
    }
    assert!(all.len() > 100, "the sources were found");
    let mut bad = Vec::new();
    for f in all {
        let name = f.strip_prefix(&crates).unwrap().to_string_lossy().replace('\\', "/");
        bad.extend(shown(&std::fs::read_to_string(&f).unwrap()).into_iter().map(|l| format!("{name}: {l}")));
    }
    assert!(bad.is_empty(), "say it in plain words, what happened and what to do:\n{}", bad.join("\n"));
}

#[test]
fn the_guard_sees_such_a_message() {
    assert_eq!(shown(r#"err("busy", "too many (web.requestsMaxPerPerson); wait")"#).len(), 1);
    assert_eq!(shown(r#"err("no trash; remove it with os_fs_delete")"#).len(), 1);
    assert!(shown("/// the limit (`web.requestsMaxPerPerson`)\nlet n = s.max;").is_empty());
}
