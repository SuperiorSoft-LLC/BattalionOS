// SPDX-License-Identifier: MPL-2.0
//! The hash-chained audit log `/state/audit.jsonl` (design section 4.8).
//!
//! One [`AuditLine`] per accepted or refused command, recovery and device change.
//! `hash = sha256(prevHash || canonical(line without hash))` ([`AuditLine::compute_hash`]); the first line's `prevHash`
//! is empty. A deleted, reordered or edited line breaks the chain and [`verify`] names the first bad `seq`.
//! Root can rewrite the whole chain; phase D forwards each line off the box.

use battalion_services_api::command::AuditLine;
use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

pub const AUDIT_FILE: &str = "audit.jsonl";

/// What an audit line records, before `seq`, `prevHash` and `hash` are filled in.
#[derive(Debug, Clone, Default)]
pub struct Entry {
    pub at: u64,
    pub actor: String,
    pub op: String,
    pub subject: String,
    pub rid: Option<String>,
    pub plan_sha256: Option<String>,
    pub outcome: String,
    pub refusal: Option<String>,
}

/// Outcome words.
pub const AUTHORIZED: &str = "authorized";
pub const REFUSED: &str = "refused";
pub const DONE: &str = "done";

/// The appender. Holds the last `seq` and `hash` so each append is O(1).
#[derive(Debug)]
pub struct AuditLog {
    path: PathBuf,
    last_seq: u64,
    last_hash: String,
}

impl AuditLog {
    /// Opens (or starts) `<dir>/audit.jsonl` and resumes after its last line. A broken chain does not stop appends
    /// (the log must keep recording); [`verify`] reports it.
    pub fn open(dir: &Path) -> io::Result<AuditLog> {
        let path = dir.join(AUDIT_FILE);
        let (mut last_seq, mut last_hash) = (0, String::new());
        if path.exists() {
            for line in BufReader::new(std::fs::File::open(&path)?).lines() {
                let line = line?;
                if let Ok(l) = serde_json::from_str::<AuditLine>(&line) {
                    last_seq = l.seq;
                    last_hash = l.hash;
                }
            }
        }
        Ok(AuditLog { path, last_seq, last_hash })
    }

    /// Appends one line and syncs it to disk before returning.
    pub fn append(&mut self, e: Entry) -> io::Result<AuditLine> {
        let mut line = AuditLine {
            seq: self.last_seq + 1,
            at: e.at,
            actor: e.actor,
            op: e.op,
            subject: e.subject,
            rid: e.rid,
            plan_sha256: e.plan_sha256,
            outcome: e.outcome,
            refusal: e.refusal,
            prev_hash: self.last_hash.clone(),
            hash: String::new(),
        };
        line.hash = line.compute_hash();
        let mut text = serde_json::to_string(&line).map_err(io::Error::other)?;
        text.push('\n');
        let mut f = OpenOptions::new().create(true).append(true).open(&self.path)?;
        f.write_all(text.as_bytes())?;
        f.sync_data()?;
        self.last_seq = line.seq;
        self.last_hash = line.hash.clone();
        Ok(line)
    }

    /// The newest `limit` lines, oldest first (`audit.list`).
    pub fn tail(&self, limit: usize) -> io::Result<Vec<AuditLine>> {
        let mut all = read_all(&self.path)?;
        let skip = all.len().saturating_sub(limit);
        Ok(all.split_off(skip))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn read_all(path: &Path) -> io::Result<Vec<AuditLine>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for line in BufReader::new(std::fs::File::open(path)?).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        out.push(serde_json::from_str(&line).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?);
    }
    Ok(out)
}

/// Why a chain does not hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChainError {
    /// A line is not an audit line (the 1-based line number).
    Unreadable(usize),
    /// The line with this `seq` (or the line after it) breaks the chain: wrong `seq`, wrong `prevHash` or wrong `hash`.
    Broken(u64),
}

/// Checks the whole chain of `<dir>/audit.jsonl`. `Ok(n)` is the number of lines.
pub fn verify(dir: &Path) -> Result<u64, ChainError> {
    let path = dir.join(AUDIT_FILE);
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let (mut prev, mut seq) = (String::new(), 0u64);
    for (i, raw) in text.lines().enumerate() {
        if raw.trim().is_empty() {
            continue;
        }
        let l: AuditLine = serde_json::from_str(raw).map_err(|_| ChainError::Unreadable(i + 1))?;
        if l.seq != seq + 1 || l.prev_hash != prev || l.hash != l.compute_hash() {
            return Err(ChainError::Broken(seq + 1));
        }
        prev = l.hash;
        seq = l.seq;
    }
    Ok(seq)
}
