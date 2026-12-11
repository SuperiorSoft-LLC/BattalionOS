// SPDX-License-Identifier: MPL-2.0
//! WEB-3: the sign-in rate limit (`docs/web-version.md` 3.3 "Login abuse"). Keyed by (client address, user as typed): at most
//! `web.loginMaxPerMin` failures per `web.loginWindowMs`; past it the key waits `web.loginBackoffMs`, doubled with each further
//! failure up to `web.loginBackoffMaxMs`. A success forgets the key. Each refusal is one line in the OS log (the address, never a
//! credential). At most `web.loginTrackMax` keys are kept; past it the one seen longest ago is forgotten.

use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Debug, Clone, Copy)]
pub struct Rules {
    pub max: u32,
    pub window_ms: u64,
    pub backoff_ms: u64,
    pub backoff_max_ms: u64,
    pub track_max: usize,
}

impl Rules {
    pub fn of(s: &crate::WebSettings) -> Rules {
        Rules { max: s.login_max_per_min.max(1), window_ms: s.login_window_ms, backoff_ms: s.login_backoff_ms, backoff_max_ms: s.login_backoff_max_ms, track_max: s.login_track_max.max(1) }
    }
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    window_start: u64,
    fails: u32,
    until: u64,
    seen: u64,
}

pub struct Limiter {
    rules: Rules,
    keys: Mutex<HashMap<(String, String), Entry>>,
}

impl Limiter {
    pub fn new(rules: Rules) -> Limiter {
        Limiter { rules, keys: Mutex::new(HashMap::new()) }
    }

    fn key(ip: &str, user: &str) -> (String, String) {
        (ip.to_string(), user.trim().to_ascii_lowercase())
    }

    /// `Err(wait_ms)` while (`ip`, `user`) must wait; logged once per refusal.
    pub fn check(&self, ip: &str, user: &str, now: u64) -> Result<(), u64> {
        let keys = self.keys.lock().unwrap_or_else(|p| p.into_inner());
        match keys.get(&Self::key(ip, user)) {
            Some(e) if e.until > now => {
                let wait = e.until - now;
                battalion_host::oslog::line(format!("web: sign-in from {ip} refused, too many failed tries (wait {wait} ms)"));
                Err(wait)
            }
            _ => Ok(()),
        }
    }

    /// A failed sign-in of (`ip`, `user`).
    pub fn failed(&self, ip: &str, user: &str, now: u64) {
        let r = self.rules;
        let mut keys = self.keys.lock().unwrap_or_else(|p| p.into_inner());
        if keys.len() >= r.track_max && !keys.contains_key(&Self::key(ip, user)) {
            if let Some(oldest) = keys.iter().min_by_key(|(_, e)| e.seen).map(|(k, _)| k.clone()) {
                keys.remove(&oldest);
            }
        }
        let e = keys.entry(Self::key(ip, user)).or_insert(Entry { window_start: now, fails: 0, until: 0, seen: now });
        if now.saturating_sub(e.window_start) >= r.window_ms && e.until <= now {
            *e = Entry { window_start: now, fails: 0, until: 0, seen: now };
        }
        e.fails += 1;
        e.seen = now;
        if e.fails >= r.max {
            let doublings = (e.fails - r.max).min(u64::BITS - 1);
            let wait = r.backoff_ms.saturating_mul(1u64 << doublings).min(r.backoff_max_ms);
            e.until = now.saturating_add(wait);
        }
    }

    /// A successful sign-in: the key is forgotten.
    pub fn succeeded(&self, ip: &str, user: &str) {
        self.keys.lock().unwrap_or_else(|p| p.into_inner()).remove(&Self::key(ip, user));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> Rules {
        Rules { max: 5, window_ms: 60_000, backoff_ms: 1_000, backoff_max_ms: 8_000, track_max: 3 }
    }

    #[test]
    fn five_failures_a_minute_then_a_doubling_wait() {
        let l = Limiter::new(rules());
        for i in 0..4 {
            assert!(l.check("1.2.3.4", "sam", i).is_ok());
            l.failed("1.2.3.4", "sam", i);
        }
        assert!(l.check("1.2.3.4", "sam", 4).is_ok());
        l.failed("1.2.3.4", "sam", 4);
        assert_eq!(l.check("1.2.3.4", "Sam ", 5), Err(999), "the fifth failure: wait 1 s (user as typed, case and spaces aside)");
        assert!(l.check("1.2.3.5", "sam", 5).is_ok(), "another address is its own key");
        assert!(l.check("1.2.3.4", "ann", 5).is_ok(), "another user is its own key");
        assert!(l.check("1.2.3.4", "sam", 1_004).is_ok());
        l.failed("1.2.3.4", "sam", 1_004);
        assert_eq!(l.check("1.2.3.4", "sam", 1_004), Err(2_000), "doubled");
        for t in [3_004, 5_004, 7_004, 9_004] {
            l.failed("1.2.3.4", "sam", t);
        }
        assert_eq!(l.check("1.2.3.4", "sam", 9_004), Err(8_000), "capped at loginBackoffMaxMs");
        l.succeeded("1.2.3.4", "sam");
        assert!(l.check("1.2.3.4", "sam", 9_005).is_ok(), "a success forgets the key");
    }

    #[test]
    fn a_new_window_starts_the_count_again_and_the_table_is_bounded() {
        let l = Limiter::new(rules());
        for i in 0..4 {
            l.failed("ip", "sam", i);
        }
        l.failed("ip", "sam", 60_000);
        assert!(l.check("ip", "sam", 60_000).is_ok(), "the old window's four do not count");
        for (i, ip) in ["a", "b", "c", "d"].iter().enumerate() {
            l.failed(ip, "x", 70_000 + i as u64);
        }
        assert!(l.keys.lock().unwrap().len() <= 3);
    }
}
