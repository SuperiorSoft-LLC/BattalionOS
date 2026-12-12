// SPDX-License-Identifier: MPL-2.0
//! UR-1: every path under the home is built in `battalion-host/src/paths.rs`, by a named method. A raw `root().join(..)`
//! on a `Paths` anywhere else in production code fails this test. (A `Fs` root is a different root: those two lines are
//! the only allowed ones.) Test modules and `tests/` folders may still build their own expectations.

use std::path::{Path, PathBuf};

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn no_raw_root_join_outside_paths_rs() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf();
    let mut files = vec![];
    for c in std::fs::read_dir(&crates).unwrap().flatten() {
        walk(&c.path().join("src"), &mut files);
        walk(&c.path().join("examples"), &mut files);
    }
    assert!(files.len() > 50, "the scan found the sources");
    let mut bad = vec![];
    for f in files {
        let norm = f.to_string_lossy().replace('\\', "/");
        if norm.ends_with("battalion-host/src/paths.rs") || norm.ends_with("/tests.rs") {
            continue;
        }
        let text = std::fs::read_to_string(&f).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (i, l) in lines.iter().enumerate() {
            if l.contains("#[cfg(test)]") && lines.get(i + 1).is_some_and(|n| n.trim_start().starts_with("mod ")) {
                break;
            }
            let t = l.trim_start();
            if t.starts_with("//") || !l.contains("root().join") && !l.contains("root()\n") {
                continue;
            }
            if l.contains("f.root().join(\"Collections\")") || l.contains("fs.root().join(\"Collections\")") {
                continue;
            }
            bad.push(format!("{norm}:{}: {}", i + 1, t.chars().take(110).collect::<String>()));
        }
    }
    assert!(bad.is_empty(), "raw root().join outside paths.rs (add a named method to SystemPaths/UserPaths):\n{}", bad.join("\n"));
}
