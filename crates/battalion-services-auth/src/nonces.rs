// SPDX-License-Identifier: MPL-2.0
//! The nonce store `/state/nonces.json`: `{"<nonce>": keepUntil}` (design sections 3.2 and 4.3, check 6).
//!
//! A nonce is kept until `at + window + margin`, so a message whose nonce was pruned is already outside the time
//! window (check 5) and cannot be replayed. Every insert is written to disk before the command is let through: a crash
//! after acceptance can never forget a nonce. Nonces are global (not per device): stricter, and the same rule as
//! REMOTE-APPROVE-1.

use battalion_host::store;
use battalion_services_api::ids::valid_nonce;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

pub const NONCES_FILE: &str = "nonces.json";

#[derive(Debug)]
pub struct NonceStore {
    path: PathBuf,
    seen: BTreeMap<String, u64>,
}

impl NonceStore {
    pub fn open(dir: &Path) -> io::Result<NonceStore> {
        let path = dir.join(NONCES_FILE);
        let seen = store::read_json(&path)?.unwrap_or_default();
        Ok(NonceStore { path, seen })
    }

    /// Well formed and not seen. A malformed nonce counts as replayed (it can never be accepted).
    pub fn fresh(&self, nonce: &str) -> bool {
        valid_nonce(nonce) && !self.seen.contains_key(nonce)
    }

    /// Records `nonce` until `keep_until`, prunes what is past `now`, and writes the file.
    pub fn record(&mut self, nonce: &str, keep_until: u64, now: u64) -> io::Result<()> {
        self.seen.retain(|_, until| *until >= now);
        self.seen.insert(nonce.to_string(), keep_until);
        if let Err(e) = store::write_json(&self.path, &self.seen) {
            self.seen.remove(nonce);
            return Err(e);
        }
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.seen.len()
    }

    pub fn is_empty(&self) -> bool {
        self.seen.is_empty()
    }
}
