// SPDX-License-Identifier: MPL-2.0
//! FS-REMOTE-3: copy and move between two roots (the local root and a remote one, or two remotes). The host does it with the
//! same page calls each root already answers, so each end keeps its own path rules: a source is listed, stat'ed and read in
//! chunks, the copy is written to a hidden temp name beside the target (first chunk `overwrite: false`, then `append: true`),
//! checked, then renamed into place on its own root. A failed or cancelled copy removes the temp and leaves the source as it
//! was; a move deletes the source only after the copy is in place and checked.
//!
//! - Chunks are at most `fs.readMaxBytes` and `fs.writeMaxBytes` (the OS's settings), at most `fs.copyMaxEntries` entries
//!   and `fs.crossCopyMaxBytes` bytes a call, all checked BEFORE anything is written.
//! - Check: every file's written size must equal its source size; a file of one chunk is also read back and its sha-256
//!   compared (the cheap case). A larger file is checked by size only (reading it back would double the traffic).
//! - Progress: `on_progress` after every chunk. Cancel: the `cancel` flag, looked at before every call.
//!
//! Same-root copy and rename never come here: they stay the root's own one-step call.

use crate::fs::{FsError, Settings, COPY, DELETE, LIST, READ, RENAME, STAT, WRITE};
use crate::roots::{Remote, RootError};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// The error code of a cancelled copy or move.
pub const CANCELLED: &str = "cancelled";

/// One end of a transfer: a root that answers page calls.
pub trait End {
    fn call(&self, cmd: &str, args: &Value) -> Result<Value, RootError>;
}

/// The local root.
pub struct LocalEnd<'a>(pub &'a crate::fs::Fs);

impl End for LocalEnd<'_> {
    fn call(&self, cmd: &str, args: &Value) -> Result<Value, RootError> {
        self.0.call(cmd, args).map_err(|e: FsError| RootError::new(e.code(), e.to_string()))
    }
}

impl End for Remote {
    fn call(&self, cmd: &str, args: &Value) -> Result<Value, RootError> {
        Remote::call(self, cmd, args)
    }
}

/// PAIR-3: a paired computer's Files.
impl End for crate::roots::Peer {
    fn call(&self, cmd: &str, args: &Value) -> Result<Value, RootError> {
        crate::roots::Peer::call(self, cmd, args)
    }
}

/// The bounds of one transfer (from the OS's `fs` settings).
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub chunk: u64,
    pub max_entries: usize,
    pub max_bytes: u64,
}

impl Limits {
    pub fn from_settings(s: &Settings) -> Limits {
        Limits { chunk: s.read_max_bytes.min(s.write_max_bytes).max(1), max_entries: s.copy_max_entries, max_bytes: s.cross_copy_max_bytes }
    }
}

/// Where a transfer is: entries and bytes done of the planned totals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Progress {
    pub entries: usize,
    pub total_entries: usize,
    pub bytes: u64,
    pub total_bytes: u64,
}

impl Progress {
    pub fn to_json(&self) -> Value {
        json!({"entries": self.entries, "totalEntries": self.total_entries, "bytes": self.bytes, "totalBytes": self.total_bytes})
    }
}

fn join(a: &str, b: &str) -> String {
    if a.is_empty() {
        b.to_string()
    } else if b.is_empty() {
        a.to_string()
    } else {
        format!("{a}/{b}")
    }
}

/// A fresh hidden name beside `to` (same folder) for the copy being built.
fn temp_beside(to: &str) -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let (parent, name) = match to.rsplit_once('/') {
        Some((p, n)) => (p, n),
        None => ("", to),
    };
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    join(parent, &format!(".{name}.bos-xfer-{}-{nanos}-{}.tmp", std::process::id(), N.fetch_add(1, Ordering::Relaxed)))
}

struct Job<'a> {
    src: &'a dyn End,
    dst: &'a dyn End,
    limits: Limits,
    cancel: &'a AtomicBool,
    progress: Progress,
    on_progress: &'a mut dyn FnMut(&Progress),
}

impl Job<'_> {
    fn check(&self) -> Result<(), RootError> {
        if self.cancel.load(Ordering::SeqCst) {
            Err(RootError::new(CANCELLED, "the copy was cancelled; nothing was changed"))
        } else {
            Ok(())
        }
    }

    /// One file, `from` on the source to the new `to` on the target, in chunks; checked when written.
    fn file(&mut self, from: &str, to: &str, size: u64) -> Result<(), RootError> {
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD;
        let mut offset = 0u64;
        let mut hash = Sha256::new();
        let mut first = true;
        loop {
            self.check()?;
            let r = self.src.call(READ, &json!({"path": from, "offset": offset, "length": self.limits.chunk, "as": "base64"}))?;
            let data = r.get("data").and_then(Value::as_str).unwrap_or("");
            let len = r.get("length").and_then(Value::as_u64).unwrap_or(0);
            let eof = r.get("eof").and_then(Value::as_bool).unwrap_or(true);
            if len == 0 && !eof {
                return Err(RootError::new("io", "the source gave an empty chunk before its end"));
            }
            if len > 0 || first {
                hash.update(b64.decode(data).map_err(|_| RootError::new("io", "the source gave a chunk that is not base64"))?);
                self.check()?;
                let args = if first { json!({"path": to, "data": data, "as": "base64", "overwrite": false}) } else { json!({"path": to, "data": data, "as": "base64", "append": true}) };
                self.dst.call(WRITE, &args)?;
                first = false;
            }
            offset += len;
            self.progress.bytes += len;
            (self.on_progress)(&self.progress);
            if eof {
                break;
            }
        }
        // The check: the size written is the size read and the size the source had.
        let got = self.dst.call(STAT, &json!({"path": to}))?.get("size").and_then(Value::as_u64).unwrap_or(u64::MAX);
        if got != offset || offset != size {
            return Err(RootError::new("io", format!("the copy of '{from}' did not check out ({got} bytes written of {size})")));
        }
        if offset <= self.limits.chunk {
            let back = self.dst.call(READ, &json!({"path": to, "offset": 0, "length": self.limits.chunk, "as": "base64"}))?;
            let bytes = b64.decode(back.get("data").and_then(Value::as_str).unwrap_or("")).unwrap_or_default();
            if Sha256::digest(&bytes) != hash.finalize() {
                return Err(RootError::new("io", format!("the copy of '{from}' did not check out (its bytes differ)")));
            }
        }
        Ok(())
    }
}

/// Every entry of folder `rel` on `end`, following the pages.
fn list_all(end: &dyn End, rel: &str, cancel: &AtomicBool) -> Result<Vec<Value>, RootError> {
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(RootError::new(CANCELLED, "the copy was cancelled; nothing was changed"));
        }
        let page = end.call(LIST, &json!({"path": rel, "cursor": cursor}))?;
        // FS-PRIVATE-1: a copy with a part missing is no copy, and a move would have to leave that part behind.
        if page.get("hidden").and_then(Value::as_u64).unwrap_or(0) > 0 {
            return Err(RootError::new(FsError::HoldsPrivate.code(), FsError::HoldsPrivate.to_string()));
        }
        out.extend(page.get("entries").and_then(Value::as_array).cloned().unwrap_or_default());
        match page.get("cursor").and_then(Value::as_str) {
            Some(c) => cursor = Some(c.to_string()),
            None => return Ok(out),
        }
    }
}

/// Copy (`mv` false) or move (`mv` true) `from` on `src` to a new `to` on `dst`. Answers `{entries, bytes}` like a copy.
#[allow(clippy::too_many_arguments)]
pub fn transfer(src: &dyn End, from: &str, dst: &dyn End, to: &str, mv: bool, limits: Limits, cancel: &AtomicBool, on_progress: &mut dyn FnMut(&Progress)) -> Result<Value, RootError> {
    if to.is_empty() || mv && from.is_empty() {
        return Err(RootError::new("is_root", FsError::IsRoot.to_string()));
    }
    // The source: a file, or a folder walked now (every entry checked by its root) and bounded before anything is written.
    let top = src.call(STAT, &json!({"path": from}))?;
    let is_dir = top.get("target").and_then(Value::as_str) == Some("dir");
    match dst.call(STAT, &json!({"path": to})) {
        Ok(_) => return Err(RootError::new("exists", FsError::Exists.to_string())),
        Err(e) if e.code == "not_found" => {}
        Err(e) => return Err(e),
    }
    let mut plan: Vec<(String, bool, u64)> = Vec::new();
    let mut total = if is_dir { 0 } else { top.get("size").and_then(Value::as_u64).unwrap_or(0) };
    if is_dir {
        let mut stack = vec![String::new()];
        while let Some(sub) = stack.pop() {
            for e in list_all(src, &join(from, &sub), cancel)? {
                let name = e.get("name").and_then(Value::as_str).unwrap_or_default();
                let child = join(&sub, name);
                // A link is followed by its root (inside only); stat says what it leads to.
                let (dir, size) = if e.get("kind").and_then(Value::as_str) == Some("link") {
                    let s = src.call(STAT, &json!({"path": join(from, &child)}))?;
                    (s.get("target").and_then(Value::as_str) == Some("dir"), s.get("size").and_then(Value::as_u64).unwrap_or(0))
                } else {
                    (e.get("kind").and_then(Value::as_str) == Some("dir"), e.get("size").and_then(Value::as_u64).unwrap_or(0))
                };
                plan.push((child.clone(), dir, if dir { 0 } else { size }));
                total += if dir { 0 } else { size };
                if plan.len() > limits.max_entries {
                    return Err(RootError::new("too_large", FsError::TooLarge(format!("more than {} files and folders at once; copy a part at a time", limits.max_entries)).to_string()));
                }
                if dir {
                    stack.push(child);
                }
            }
        }
    }
    if total > limits.max_bytes {
        return Err(RootError::new("too_large", FsError::TooLarge(format!("more than {} bytes at once; copy a part at a time", limits.max_bytes)).to_string()));
    }
    let mut job = Job { src, dst, limits, cancel, progress: Progress { entries: 0, total_entries: plan.len() + 1, bytes: 0, total_bytes: total }, on_progress };
    let tmp = temp_beside(to);
    let built = (|| -> Result<(), RootError> {
        if !is_dir {
            job.file(from, &tmp, total)?;
            job.progress.entries = 1;
            return Ok(());
        }
        job.check()?;
        dst.call(crate::fs::MKDIR, &json!({"path": tmp}))?;
        job.progress.entries = 1;
        for (sub, dir, size) in &plan {
            if *dir {
                job.check()?;
                dst.call(crate::fs::MKDIR, &json!({"path": join(&tmp, sub)}))?;
            } else {
                job.file(&join(from, sub), &join(&tmp, sub), *size)?;
            }
            job.progress.entries += 1;
            (job.on_progress)(&job.progress);
        }
        Ok(())
    })();
    let cleanup = || {
        let _ = dst.call(DELETE, &json!({"path": tmp, "recursive": true}));
    };
    if let Err(e) = built {
        cleanup();
        return Err(e);
    }
    if let Err(e) = job.check().and_then(|_| dst.call(RENAME, &json!({"from": tmp, "to": to}))) {
        cleanup();
        return Err(e);
    }
    let out = json!({"entries": plan.len() + 1, "bytes": total});
    if mv {
        // Only now, with the copy in place and checked, is the source removed.
        src.call(DELETE, &json!({"path": from, "recursive": true})).map_err(|e| RootError::new(&e.code, format!("copied to the other root, but the source could not be removed: {}", e.text)))?;
    }
    Ok(out)
}

/// The page's `os_fs_copy` / `os_fs_rename` with `toRoot`: copy or move.
pub fn is_move(cmd: &str) -> Option<bool> {
    match cmd {
        COPY => Some(false),
        RENAME => Some(true),
        _ => None,
    }
}
