// SPDX-License-Identifier: MPL-2.0
//! SYNC-LIVE-1: the sync activity log, `<home>/logs/sync.log`: one JSON line per pull, push, conflict or error, newest last,
//! cut to the last `sync.logLines` lines. Settings > Sync shows it. Names no app and no collection.

use crate::paths::Paths;
use serde_json::{json, Value};
use std::sync::Mutex;

static LOCK: Mutex<()> = Mutex::new(());

pub const FILE: &str = "sync.log";
pub const PULL: &str = "pull";
pub const PUSH: &str = "push";
pub const CONFLICT: &str = "conflict";
pub const ERROR: &str = "error";

fn path(paths: &Paths) -> std::path::PathBuf {
    paths.logs().join(FILE)
}

/// Add one line. `device` is the other side's id (the phone on a PC, the PC on a phone). A failure to write is ignored: a
/// log never stops a sync.
pub fn append(paths: &Paths, keep: usize, device: &str, slug: &str, kind: &str, detail: &str) {
    let _g = LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let p = path(paths);
    let line = json!({"at": super::now_ms(), "device": device, "slug": slug, "kind": kind, "detail": detail.chars().take(200).collect::<String>()}).to_string();
    let mut lines: Vec<String> = std::fs::read_to_string(&p).map(|t| t.lines().map(str::to_string).collect()).unwrap_or_default();
    lines.push(line);
    if lines.len() > keep {
        lines.drain(..lines.len() - keep);
    }
    let _ = std::fs::create_dir_all(paths.logs());
    let _ = crate::store::write_atomic(&p, (lines.join("\n") + "\n").as_bytes());
}

/// The log, oldest first.
pub fn read(paths: &Paths) -> Vec<Value> {
    let _g = LOCK.lock().unwrap_or_else(|p| p.into_inner());
    std::fs::read_to_string(path(paths)).map(|t| t.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_the_last_lines() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path());
        for i in 0..5 {
            append(&paths, 3, "d1", "events", PULL, &format!("n{i}"));
        }
        let got = read(&paths);
        assert_eq!(got.len(), 3);
        assert_eq!(got[0]["detail"], "n2");
        assert_eq!(got[2]["kind"], "pull");
    }
}
