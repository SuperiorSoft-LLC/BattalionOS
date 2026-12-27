// SPDX-License-Identifier: MPL-2.0
//! WEB-3: the web session table (`docs/web-version.md` 3.3).
//!
//! - **The id** is `web.tokenBytes` random bytes, sent once as the cookie `bos_sid`; the table keeps only its SHA-256, in
//!   `state/web-sessions.json`, so a copy of the file signs nobody in.
//! - **The CSRF token** is derived from the id (`SHA-256("bos-csrf" | id)`): the server recomputes it from the cookie, so it is
//!   stored nowhere, and a page that does not hold the id cannot make it.
//! - **Lifetimes.** A session ends `web.sessionIdleMs` after its last request and `web.sessionMaxMs` after its sign-in, whatever
//!   happens. An ended row is dropped when it is next looked at.
//! - **The person.** A row names the user and the `created` stamp of their registry record: a person removed and added again
//!   under the same id is a new person, and the old cookie no longer signs them in.
//! - **Lock.** A locked row's calls answer `locked` until its person signs in again (`/v1/unlock`).
//!
//! The last-request time is kept in memory and written with the next change of the table: after a restart a session may end a
//! little earlier than it would have, never later.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::path::PathBuf;
use std::sync::Mutex;

/// One signed-in browser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    /// SHA-256 of the session id, hex.
    pub hash: String,
    pub uid: String,
    /// The `created` stamp of the user's registry record at sign-in.
    pub user_created: u64,
    /// The sign-in method (`password`, a redirect provider's id).
    pub method: String,
    pub created_ms: u64,
    pub last_ms: u64,
    #[serde(default)]
    pub locked: bool,
    /// PAIR-FIX-1: the paired computer's window this session was opened in: the one other origin that may frame this session's app
    /// pages ([`crate::apps`]). It goes with the row; and the row ends with the pairing or its `desktop` switch
    /// ([`crate::signin::invited`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opener: Option<battalion_host::peers::Opener>,
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    sessions: Vec<Row>,
}

/// The lifetimes and the cap, from the `web.*` settings.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub idle_ms: u64,
    pub max_ms: u64,
    pub max_sessions: usize,
    pub token_bytes: usize,
}

impl Limits {
    pub fn of(s: &crate::WebSettings) -> Limits {
        Limits { idle_ms: s.session_idle_ms, max_ms: s.session_max_ms, max_sessions: s.max_sessions.max(1), token_bytes: s.token_bytes.max(1) }
    }
}

pub struct Sessions {
    file: Option<PathBuf>,
    limits: Limits,
    rows: Mutex<Vec<Row>>,
    /// Milliseconds added to the wall clock; only a test moves it (`Gateway::advance_clock`), so idle time needs no sleep.
    skew: Arc<AtomicU64>,
}

/// `n` random bytes, base64url: a session id.
pub fn random_token(n: usize) -> Result<String, String> {
    let mut b = vec![0u8; n.max(1)];
    getrandom::getrandom(&mut b).map_err(|e| format!("no randomness: {e}"))?;
    Ok(URL_SAFE_NO_PAD.encode(&b))
}

pub fn hash_of(sid: &str) -> String {
    hex(&Sha256::digest(sid.as_bytes()))
}

/// The CSRF token of session id `sid`.
pub fn csrf_of(sid: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"bos-csrf\0");
    h.update(sid.as_bytes());
    URL_SAFE_NO_PAD.encode(h.finalize())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Byte strings equal, compared in time that depends on the length only.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

impl Sessions {
    /// The table kept in `file` (read now; a file that does not read starts empty and is replaced at the next change). `None`:
    /// in memory only (tests).
    /// SESSION-END-2: a session a paired computer opened that does not say which one (from before LAND-4) ends here: unpairing could
    /// not end it. Every one made since names its pairing, so a later start finds none.
    pub fn open(file: Option<PathBuf>, limits: Limits) -> Sessions {
        let mut rows = file.as_ref().and_then(|f| battalion_host::store::read_json::<File>(f).ok().flatten()).map(|f| f.sessions).unwrap_or_default();
        let before = rows.len();
        rows.retain(|r| r.method != crate::signin::PEER_METHOD || r.opener.is_some());
        let gone = before - rows.len();
        let t = Sessions { file, limits, rows: Mutex::new(rows), skew: Arc::new(AtomicU64::new(0)) };
        if gone > 0 {
            t.save(&t.rows());
            battalion_host::oslog::line(format!("web: {gone} session(s) ended that a paired computer opened before this version and that name no pairing"));
        }
        t
    }

    /// The sessions paired computers opened.
    pub fn opened(&self) -> Vec<Row> {
        self.rows().iter().filter(|r| r.opener.is_some()).cloned().collect()
    }

    /// This table's clock: the wall clock in ms plus the skew.
    pub fn now(&self) -> u64 {
        crate::signin::now_ms().saturating_add(self.skew.load(Ordering::Relaxed))
    }

    pub(crate) fn skew(&self) -> Arc<AtomicU64> {
        self.skew.clone()
    }

    fn rows(&self) -> std::sync::MutexGuard<'_, Vec<Row>> {
        self.rows.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn save(&self, rows: &[Row]) {
        if let Some(f) = &self.file {
            if let Err(e) = battalion_host::store::write_json(f, &File { sessions: rows.to_vec() }) {
                battalion_host::oslog::line(format!("web: the session table could not be written: {e}"));
            }
        }
    }

    fn alive(&self, r: &Row, now: u64) -> bool {
        now.saturating_sub(r.last_ms) < self.limits.idle_ms && now.saturating_sub(r.created_ms) < self.limits.max_ms
    }

    /// Sign `uid` in: a new session. Returns its id (the cookie value; never kept) and its row.
    pub fn create(&self, uid: &str, user_created: u64, method: &str, now: u64) -> Result<(String, Row), String> {
        self.create_in(uid, user_created, method, None, now)
    }

    /// [`Sessions::create`] for a session opened in a paired computer's window.
    pub fn create_in(&self, uid: &str, user_created: u64, method: &str, opener: Option<battalion_host::peers::Opener>, now: u64) -> Result<(String, Row), String> {
        let sid = random_token(self.limits.token_bytes)?;
        let row = Row { hash: hash_of(&sid), uid: uid.to_string(), user_created, method: method.to_string(), created_ms: now, last_ms: now, locked: false, opener };
        let mut rows = self.rows();
        rows.retain(|r| self.alive(r, now));
        while rows.len() >= self.limits.max_sessions {
            // The least recently used session ends.
            let Some(i) = rows.iter().enumerate().min_by_key(|(_, r)| r.last_ms).map(|(i, _)| i) else { break };
            rows.remove(i);
        }
        rows.push(row.clone());
        self.save(&rows);
        Ok((sid, row))
    }

    /// The live session of id `sid`, its last-request time set to `now`. An ended one is dropped and answers `None`.
    pub fn touch(&self, sid: &str, now: u64) -> Option<Row> {
        self.touch_hash(&hash_of(sid), now)
    }

    /// [`Sessions::touch`] by the id's hash (an open socket holds the hash, never the id).
    pub fn touch_hash(&self, hash: &str, now: u64) -> Option<Row> {
        let mut rows = self.rows();
        let i = rows.iter().position(|r| same(r.hash.as_bytes(), hash.as_bytes()))?;
        if !self.alive(&rows[i], now) {
            rows.remove(i);
            self.save(&rows);
            return None;
        }
        rows[i].last_ms = now;
        Some(rows[i].clone())
    }

    /// The live session of `hash` without counting it as a request (an open socket's check between calls).
    pub fn peek_hash(&self, hash: &str, now: u64) -> Option<Row> {
        self.rows().iter().find(|r| r.hash == hash).filter(|r| self.alive(r, now)).cloned()
    }

    /// The live, unlocked sessions (not counted as a request).
    pub fn unlocked(&self, now: u64) -> Vec<Row> {
        self.rows().iter().filter(|r| !r.locked && self.alive(r, now)).cloned().collect()
    }

    /// The live sessions, locked ones too (not counted as a request).
    pub fn live(&self, now: u64) -> Vec<Row> {
        self.rows().iter().filter(|r| self.alive(r, now)).cloned().collect()
    }

    /// Sign-out: the row goes. Whether there was one.
    pub fn remove_hash(&self, hash: &str) -> bool {
        let mut rows = self.rows();
        let before = rows.len();
        rows.retain(|r| r.hash != hash);
        let gone = rows.len() != before;
        if gone {
            self.save(&rows);
        }
        gone
    }

    /// Every session of `uid` ends (the person was removed). The hashes that ended.
    pub fn remove_user(&self, uid: &str) -> Vec<String> {
        let mut rows = self.rows();
        let gone: Vec<String> = rows.iter().filter(|r| r.uid == uid).map(|r| r.hash.clone()).collect();
        if !gone.is_empty() {
            rows.retain(|r| r.uid != uid);
            self.save(&rows);
        }
        gone
    }

    /// Lock or unlock the session of `hash`. Whether it exists.
    pub fn set_locked(&self, hash: &str, locked: bool) -> bool {
        let mut rows = self.rows();
        let Some(r) = rows.iter_mut().find(|r| r.hash == hash) else { return false };
        r.locked = locked;
        self.save(&rows);
        true
    }

    /// WEB-7: (live sessions, those that made a request within `window_ms`): counts only, never who.
    pub fn counts(&self, now: u64, window_ms: u64) -> (usize, usize) {
        let rows = self.rows();
        let live: Vec<&Row> = rows.iter().filter(|r| self.alive(r, now)).collect();
        (live.len(), live.iter().filter(|r| now.saturating_sub(r.last_ms) < window_ms).count())
    }

    pub fn len(&self) -> usize {
        self.rows().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: u64 = 60 * 60 * 1000;

    fn limits() -> Limits {
        Limits { idle_ms: 12 * H, max_ms: 7 * 24 * H, max_sessions: 3, token_bytes: 32 }
    }

    #[test]
    fn a_session_ends_after_its_idle_time_and_after_its_lifetime_however_busy() {
        let t = Sessions::open(None, limits());
        let (sid, row) = t.create("sam", 1, "password", 0).unwrap();
        assert_eq!(sid.len(), 43, "32 bytes, base64url");
        assert_ne!(row.hash, sid, "only the hash is kept");
        // Idle: just under 12 h keeps it, and each request moves the clock.
        assert!(t.touch(&sid, 12 * H - 1).is_some());
        assert!(t.touch(&sid, 24 * H - 2).is_some());
        assert!(t.touch(&sid, 36 * H - 2).is_none(), "12 h without a request ends it");
        assert!(t.is_empty(), "an ended row is dropped");
        // Absolute: a request every hour still ends at 7 days.
        let (sid, _) = t.create("sam", 1, "password", 0).unwrap();
        let mut now = 0;
        while now + H < 7 * 24 * H {
            now += H;
            assert!(t.touch(&sid, now).is_some(), "at {now}");
        }
        assert!(t.touch(&sid, 7 * 24 * H).is_none(), "7 days after the sign-in it ends");
        assert!(t.touch("not-a-session", 0).is_none());
    }

    #[test]
    fn the_table_keeps_hashes_only_and_survives_a_restart() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("state").join("web-sessions.json");
        let t = Sessions::open(Some(f.clone()), limits());
        let (sid, _) = t.create("sam", 1, "password", 5).unwrap();
        let text = std::fs::read_to_string(&f).unwrap();
        assert!(!text.contains(&sid) && text.contains(&hash_of(&sid)));
        assert!(!text.contains(&csrf_of(&sid)), "the CSRF token is stored nowhere");
        let again = Sessions::open(Some(f.clone()), limits());
        assert_eq!(again.touch(&sid, 6).unwrap().uid, "sam");
        assert!(again.set_locked(&hash_of(&sid), true));
        assert!(Sessions::open(Some(f), limits()).peek_hash(&hash_of(&sid), 7).unwrap().locked);
    }

    /// SESSION-END-2: what a paired computer opened before LAND-4 names no pairing, so nothing could end it: it ends at the first start.
    #[test]
    fn a_paired_session_that_names_no_pairing_ends_at_the_start_and_no_other() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("web-sessions.json");
        let row = |hash: &str, method: &str, opener: Option<serde_json::Value>| {
            let mut v = serde_json::json!({"hash": hash, "uid": "sam", "userCreated": 1, "method": method, "createdMs": 1, "lastMs": 1});
            if let Some(o) = opener {
                v["opener"] = o;
            }
            v
        };
        let rows = serde_json::json!({"sessions": [row("old", "peer", None), row("own", "password", None), row("named", "peer", Some(serde_json::json!({"peer": "p1"})))]});
        std::fs::write(&f, rows.to_string()).unwrap();
        for _ in 0..2 {
            let t = Sessions::open(Some(f.clone()), limits());
            assert_eq!(["old", "own", "named"].map(|h| t.peek_hash(h, 2).is_some()), [false, true, true]);
        }
        assert!(!std::fs::read_to_string(&f).unwrap().contains("\"old\""), "gone from the file too");
    }

    #[test]
    fn sign_out_and_removal_end_sessions_and_the_cap_ends_the_least_recent() {
        let t = Sessions::open(None, limits());
        let (a, _) = t.create("sam", 1, "password", 1).unwrap();
        let (b, _) = t.create("sam", 1, "password", 2).unwrap();
        let (c, _) = t.create("ann", 1, "password", 3).unwrap();
        assert!(t.touch(&a, 4).is_some());
        // A fourth: the cap is 3, and b is the least recently used.
        let (d, _) = t.create("ann", 1, "password", 5).unwrap();
        assert!(t.touch(&b, 6).is_none());
        assert_eq!(t.remove_user("ann").len(), 2);
        assert!(t.touch(&c, 7).is_none() && t.touch(&d, 7).is_none());
        assert!(t.remove_hash(&hash_of(&a)));
        assert!(!t.remove_hash(&hash_of(&a)));
        assert!(t.is_empty());
    }

    #[test]
    fn csrf_tokens_differ_per_session_and_compare_whole() {
        assert_ne!(csrf_of("a"), csrf_of("b"));
        assert!(same(b"abc", b"abc"));
        assert!(!same(b"abc", b"abd") && !same(b"abc", b"ab") && !same(b"", b"a"));
    }
}
