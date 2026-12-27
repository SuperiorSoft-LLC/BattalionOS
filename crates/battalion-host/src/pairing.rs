// SPDX-License-Identifier: MPL-2.0
//! PAIR-1: the pairing pieces shared by phone pairing (PCREPO-2, `armory::pcrepo::pairing`) and OS-to-OS pairing
//! ([`crate::peers`]). Moved from `armory/pcrepo/pairing.rs` with no change of behaviour: the same formats, the same rules, the
//! same error texts for the phone.
//!
//! - A pair code is 16 symbols of Crockford-style base32 (80 bits, shown `XXXX-XXXX-XXXX-XXXX`). It lives a set time and is
//!   spent by the first attempt, right or wrong. Attempts are also limited per minute for all callers together.
//! - A secret is 32 lower-case symbols (160 bits). A bearer is `<id>.<secret>`. Only `sha256(secret)` is ever stored, so a copy
//!   of the store is not a credential. CRYPTO-TAG-1: a record names the hash in `alg` (`sha256`); no `alg` = SHA-256, and an
//!   unknown `alg` never authenticates.

use sha2::{Digest, Sha256};
use std::collections::VecDeque;

const CODE_ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const CODE_SIZE: usize = 16;
const GROUP: usize = 4;
pub(crate) const SECRET_ALPHABET: &[u8] = b"0123456789abcdefghjkmnpqrstvwxyz";
pub const SECRET_SIZE: usize = 32;
pub(crate) const ID_SIZE: usize = 12;
const MINUTE_MS: u64 = 60_000;
/// CRYPTO-TAG-1: the `alg` of a stored secret hash, and what an absent `alg` means.
pub const HASH_ALG_SHA256: &str = "sha256";

pub(crate) fn random_symbols(alphabet: &[u8], n: usize) -> String {
    let mut b = vec![0u8; n];
    getrandom::getrandom(&mut b).expect("OS random source");
    b.iter().map(|x| alphabet[(x & 31) as usize] as char).collect()
}

pub(crate) fn sha256(s: &str) -> [u8; 32] {
    Sha256::digest(s.as_bytes()).into()
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Constant-time equality.
pub(crate) fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// A new id: `prefix` then random symbols, `ID_SIZE` long in all.
pub(crate) fn new_id(prefix: char) -> String {
    format!("{prefix}{}", random_symbols(SECRET_ALPHABET, ID_SIZE - 1))
}

/// A new secret and the hash to store for it (`(secret, hex sha256)`).
pub(crate) fn new_secret() -> (String, String) {
    let secret = random_symbols(SECRET_ALPHABET, SECRET_SIZE);
    let hash = hex(&sha256(&secret));
    (secret, hash)
}

/// Whether `secret` has the secret format (so a bad bearer is refused before any hashing).
pub(crate) fn secret_shaped(secret: &str) -> bool {
    secret.len() == SECRET_SIZE && secret.bytes().all(|c| SECRET_ALPHABET.contains(&c))
}

/// Whether `secret` matches the stored `hash` made with `alg` (absent = SHA-256; an unknown alg never matches). Constant time.
pub(crate) fn secret_matches(secret: &str, hash: &str, alg: Option<&str>) -> bool {
    let want = match alg.unwrap_or(HASH_ALG_SHA256) {
        HASH_ALG_SHA256 => hex(&sha256(secret)),
        _ => return false, // a hash this build cannot make: never a match
    };
    same(want.as_bytes(), hash.as_bytes())
}

/// A display name: at most 64 characters, no control characters; `fallback` when nothing is left.
pub fn clean_name_or(name: &str, fallback: &str) -> String {
    let n: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
    let n = n.trim().to_string();
    if n.is_empty() { fallback.into() } else { n }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairError {
    NoLiveCode,
    Expired,
    Wrong,
    TooMany,
}

impl PairError {
    /// The phone's wording (PCREPO-2), unchanged.
    pub fn message(&self) -> &'static str {
        match self {
            PairError::NoLiveCode => "no pairing code is live on this PC: it was already used or has expired; open Pair a phone again",
            PairError::Expired => "the pairing code expired; open Pair a phone again",
            PairError::Wrong => "wrong pairing code; open Pair a phone again for a new one",
            PairError::TooMany => "too many pairing attempts; wait a minute and open Pair a phone again",
        }
    }

    /// PAIR-1: the same refusal worded for pairing two computers.
    pub fn peer_message(&self) -> &'static str {
        match self {
            PairError::NoLiveCode => "no pairing code is live on that computer: it was already used or has expired; open Pair a computer there again",
            PairError::Expired => "the pairing code expired; open Pair a computer there again",
            PairError::Wrong => "wrong pairing code; open Pair a computer there again for a new one",
            PairError::TooMany => "too many pairing attempts; wait a minute and open Pair a computer there again",
        }
    }
}

/// The one live pair code (a new one replaces it) and the attempt window. `T` is what the code carries to the redeemer (phone
/// pairing carries nothing; a peer code carries the person who opened it).
pub struct PairCodes<T = ()> {
    ttl_ms: u64,
    per_minute: usize,
    live: Option<([u8; 32], u64, T)>,
    attempts: VecDeque<u64>,
}

impl PairCodes<()> {
    pub fn new(ttl_ms: u64, per_minute: usize) -> PairCodes<()> {
        PairCodes::with_ttl(ttl_ms, per_minute)
    }

    /// A new code (replacing any live one) and its expiry time.
    pub fn issue(&mut self, now: u64) -> (String, u64) {
        self.issue_for((), now)
    }

    /// `Ok` spends the code; every attempt spends it.
    pub fn redeem(&mut self, code: &str, now: u64) -> Result<(), PairError> {
        self.redeem_for(code, now)
    }
}

impl<T: Clone> PairCodes<T> {
    pub fn with_ttl(ttl_ms: u64, per_minute: usize) -> PairCodes<T> {
        PairCodes { ttl_ms, per_minute, live: None, attempts: VecDeque::new() }
    }

    /// A new code carrying `tag` (replacing any live one) and its expiry time.
    pub fn issue_for(&mut self, tag: T, now: u64) -> (String, u64) {
        let raw = random_symbols(CODE_ALPHABET, CODE_SIZE);
        let expires = now + self.ttl_ms;
        self.live = Some((sha256(&raw), expires, tag));
        (raw.as_bytes().chunks(GROUP).map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join("-"), expires)
    }

    /// Drops the live code (the dialog closed, or sharing was turned off).
    pub fn cancel(&mut self) {
        self.live = None;
    }

    pub fn live_until(&self, now: u64) -> Option<u64> {
        self.live.as_ref().filter(|(_, e, _)| now < *e).map(|(_, e, _)| *e)
    }

    /// `Ok(tag)` spends the code; every attempt spends it.
    pub fn redeem_for(&mut self, code: &str, now: u64) -> Result<T, PairError> {
        while self.attempts.front().is_some_and(|t| *t + MINUTE_MS <= now) {
            self.attempts.pop_front();
        }
        if self.attempts.len() >= self.per_minute {
            self.live = None;
            return Err(PairError::TooMany);
        }
        self.attempts.push_back(now);
        let Some((digest, expires, tag)) = self.live.take() else { return Err(PairError::NoLiveCode) };
        if now >= expires {
            return Err(PairError::Expired);
        }
        let normal: String = code.to_ascii_uppercase().chars().filter(|c| c.is_ascii() && CODE_ALPHABET.contains(&(*c as u8))).collect();
        if !same(&sha256(&normal), &digest) {
            return Err(PairError::Wrong);
        }
        Ok(tag)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tagged_code_hands_its_tag_to_the_one_right_attempt() {
        let mut c: PairCodes<String> = PairCodes::with_ttl(1000, 10);
        let (code, _) = c.issue_for("owner".into(), 0);
        assert_eq!(c.redeem_for(&code, 1), Ok("owner".to_string()));
        assert_eq!(c.redeem_for(&code, 2), Err(PairError::NoLiveCode));
    }

    #[test]
    fn secrets_match_only_their_hash_and_a_known_alg() {
        let (s, h) = new_secret();
        assert!(secret_shaped(&s) && secret_matches(&s, &h, None) && secret_matches(&s, &h, Some("sha256")));
        assert!(!secret_matches(&s, &h, Some("sha3-512")));
        assert!(!secret_matches(&"0".repeat(32), &h, None));
        assert!(!secret_shaped("short") && !secret_shaped(&"A".repeat(32)));
        assert_eq!(new_id('p').len(), ID_SIZE);
    }
}
