// SPDX-License-Identifier: MPL-2.0
//! SESSION-END-2: the paired computers' desktops people opened from here, so a sign-out here ends them there (docs/pairing.md
//! section 10). A desktop opened at its own address has a session of its own on that computer, which nothing here holds.
//!
//! Both computers know an opening by one name without another message: the SHA-256 of the one-time ticket it began with
//! ([`crate::peers::Opener::opening`] there). The ticket is spent or expired by the time the name is any use, and the name signs
//! nobody in. The list is kept on disk: an opening whose person signed out while the other computer was off is still **owed** to it
//! after a restart, and goes with the next contact.

use crate::store;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;

/// The list's file, beside `peers.json`.
pub const FILE: &str = "openings.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Opening {
    /// SHA-256 of its ticket, hex.
    pub id: String,
    /// The pairing it was opened over.
    pub peer: String,
    /// The person here who opened it.
    pub uid: String,
    /// Their browser session here (its hash); `None`: the desktop's own window, or login off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    pub at: u64,
    /// The sign-in here it belongs to is over: the other computer is owed the news.
    #[serde(default)]
    pub over: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    openings: Vec<Opening>,
}

pub struct Openings {
    file: PathBuf,
    list: Mutex<Vec<Opening>>,
}

impl Openings {
    pub fn open(file: PathBuf) -> Openings {
        let list = store::read_json::<Saved>(&file).ok().flatten().unwrap_or_default().openings;
        Openings { file, list: Mutex::new(list) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Opening>> {
        self.list.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn save(&self, list: &[Opening]) {
        if let Err(e) = store::write_json(&self.file, &Saved { openings: list.to_vec() }) {
            crate::oslog::line(format!("peers: the list of opened desktops could not be written: {e}"));
        }
    }

    /// Keep `o`. One older than `keep_ms` is dropped: its session over there has run out by itself.
    pub fn add(&self, o: Opening, keep_ms: u64) {
        let mut l = self.lock();
        l.retain(|x| o.at.saturating_sub(x.at) < keep_ms);
        l.push(o);
        self.save(&l);
    }

    /// The browser sessions with an opening that is not over.
    pub fn sessions(&self) -> Vec<String> {
        let mut s: Vec<String> = self.lock().iter().filter(|o| !o.over).filter_map(|o| o.session.clone()).collect();
        s.sort();
        s.dedup();
        s
    }

    /// The openings `which` picks are over. The pairings that are owed the news now.
    pub fn end(&self, which: impl Fn(&Opening) -> bool) -> Vec<String> {
        let mut l = self.lock();
        let mut peers = Vec::new();
        for o in l.iter_mut().filter(|o| !o.over) {
            if which(o) {
                o.over = true;
                peers.push(o.peer.clone());
            }
        }
        if !peers.is_empty() {
            self.save(&l);
        }
        peers.sort();
        peers.dedup();
        peers
    }

    /// What pairing `peer`'s other computer is still to be told: the openings that are over.
    pub fn owed(&self, peer: &str) -> Vec<String> {
        self.lock().iter().filter(|o| o.over && o.peer == peer).map(|o| o.id.clone()).collect()
    }

    /// The other computer was told of `ids` (or they mean nothing to it any more).
    pub fn told(&self, ids: &[String]) {
        self.drop_where(|o| ids.contains(&o.id));
    }

    /// Pairing `peer` is gone, and with it every session it opened over there.
    pub fn forget_peer(&self, peer: &str) {
        self.drop_where(|o| o.peer == peer);
    }

    fn drop_where(&self, which: impl Fn(&Opening) -> bool) {
        let mut l = self.lock();
        let n = l.len();
        l.retain(|o| !which(o));
        if l.len() != n {
            self.save(&l);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn o(id: &str, peer: &str, session: Option<&str>, at: u64) -> Opening {
        Opening { id: id.into(), peer: peer.into(), uid: "owner".into(), session: session.map(String::from), at, over: false }
    }

    #[test]
    fn an_ended_opening_is_owed_until_told_also_after_a_restart() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("peers").join(FILE);
        let l = Openings::open(f.clone());
        l.add(o("a", "p", Some("s1"), 10), 100);
        l.add(o("b", "p", Some("s2"), 10), 100);
        l.add(o("c", "q", Some("s1"), 10), 100);
        assert_eq!(l.sessions(), ["s1", "s2"]);
        assert_eq!(l.end(|x| x.session.as_deref() == Some("s1")), ["p", "q"]);
        assert!(l.end(|x| x.session.as_deref() == Some("s1")).is_empty(), "once");
        let l = Openings::open(f);
        assert_eq!((l.owed("p"), l.sessions()), (vec!["a".to_string()], vec!["s2".to_string()]));
        l.told(&["a".into()]);
        assert!(l.owed("p").is_empty());
        l.forget_peer("q");
        assert!(l.owed("q").is_empty());
        // One whose session has run out over there goes when the next is made.
        l.add(o("d", "p", Some("s3"), 110), 100);
        assert_eq!(l.sessions(), ["s3"]);
    }
}
