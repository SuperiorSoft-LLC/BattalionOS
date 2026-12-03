// SPDX-License-Identifier: MPL-2.0
//! The rate limit on unauthenticated refusals (CM-SEC2; design section 4.2 "attempts are rate-limited", T14).
//!
//! Counted per source (whatever the transport names the caller: an SSH user, a peer address) in a fixed window:
//! every `pair` attempt, and every refused `session` or signed command. Once a source has used its budget, further
//! requests from it are refused `rate-limited` before any work (no pairing file read or spent, no signature checked),
//! and the audit log gets ONE line for that source in that window, not one per request: a loopback user cannot flood
//! the log. The map is bounded; when full, the source with the oldest window is dropped.

use std::collections::HashMap;

struct Bucket {
    window_start: u64,
    used: u32,
    /// Whether the window's one `rate-limited` audit line was written.
    logged: bool,
}

/// What the caller does with a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Within budget: run it.
    Go,
    /// Over budget, first time this window: refuse and write one audit line.
    RefuseAndLog,
    /// Over budget again: refuse, write nothing.
    RefuseQuiet,
}

pub struct Limiter {
    max: u32,
    window_ms: u64,
    max_sources: usize,
    buckets: HashMap<String, Bucket>,
}

impl Limiter {
    pub fn new(max: u32, window_ms: u64, max_sources: usize) -> Limiter {
        Limiter { max: max.max(1), window_ms: window_ms.max(1), max_sources: max_sources.max(1), buckets: HashMap::new() }
    }

    fn bucket(&mut self, source: &str, now: u64) -> &mut Bucket {
        if !self.buckets.contains_key(source) && self.buckets.len() >= self.max_sources {
            let window_ms = self.window_ms;
            self.buckets.retain(|_, b| now.saturating_sub(b.window_start) < window_ms);
            if self.buckets.len() >= self.max_sources {
                if let Some(oldest) = self.buckets.iter().min_by_key(|(_, b)| b.window_start).map(|(k, _)| k.clone()) {
                    self.buckets.remove(&oldest);
                }
            }
        }
        let b = self.buckets.entry(source.to_string()).or_insert(Bucket { window_start: now, used: 0, logged: false });
        if now.saturating_sub(b.window_start) >= self.window_ms {
            *b = Bucket { window_start: now, used: 0, logged: false };
        }
        b
    }

    /// Asked before a request runs.
    pub fn check(&mut self, source: &str, now: u64) -> Verdict {
        let max = self.max;
        let b = self.bucket(source, now);
        if b.used < max {
            return Verdict::Go;
        }
        if b.logged {
            Verdict::RefuseQuiet
        } else {
            b.logged = true;
            Verdict::RefuseAndLog
        }
    }

    /// Spends one unit of the source's budget (an attempt, or a refusal).
    pub fn spend(&mut self, source: &str, now: u64) {
        let b = self.bucket(source, now);
        b.used = b.used.saturating_add(1);
    }

    #[cfg(test)]
    pub fn sources(&self) -> usize {
        self.buckets.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_then_one_logged_refusal_then_quiet_then_new_window() {
        let mut l = Limiter::new(2, 1000, 8);
        for _ in 0..2 {
            assert_eq!(l.check("a", 0), Verdict::Go);
            l.spend("a", 0);
        }
        assert_eq!(l.check("a", 10), Verdict::RefuseAndLog);
        assert_eq!(l.check("a", 20), Verdict::RefuseQuiet);
        assert_eq!(l.check("b", 20), Verdict::Go, "per source");
        assert_eq!(l.check("a", 1000), Verdict::Go, "a new window");
    }

    #[test]
    fn the_map_is_bounded() {
        let mut l = Limiter::new(1, 1_000_000, 4);
        for i in 0..100 {
            l.spend(&format!("s{i}"), i);
        }
        assert!(l.sources() <= 4);
    }
}
