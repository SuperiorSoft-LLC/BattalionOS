// SPDX-License-Identifier: Apache-2.0
//! Version ranges of `depends[].version`: comparators separated by spaces, all must hold (`>=16 <18`).
//! Comparators: `>=`, `>`, `<=`, `<`, `=` and a bare version (equal). A partial version (`16`, `16.2`) is padded with zeros.

use battalion_app_api::Version;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmp {
    Ge,
    Gt,
    Le,
    Lt,
    Eq,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionRange {
    pub parts: Vec<(Cmp, Version)>,
}

/// A full or partial version (`16`, `16.2`, `16.2.1`, `1.0.0-rc.1`).
pub fn parse_partial(s: &str) -> Option<Version> {
    if let Some(v) = Version::parse(s) {
        return Some(v);
    }
    let dots = s.bytes().filter(|b| *b == b'.').count();
    if s.contains('-') || dots > 1 {
        return None;
    }
    Version::parse(&format!("{s}{}", ".0".repeat(2 - dots)))
}

impl VersionRange {
    pub fn parse(s: &str) -> Option<VersionRange> {
        let mut parts = Vec::new();
        for tok in s.split_whitespace() {
            let (cmp, rest) = if let Some(r) = tok.strip_prefix(">=") {
                (Cmp::Ge, r)
            } else if let Some(r) = tok.strip_prefix("<=") {
                (Cmp::Le, r)
            } else if let Some(r) = tok.strip_prefix('>') {
                (Cmp::Gt, r)
            } else if let Some(r) = tok.strip_prefix('<') {
                (Cmp::Lt, r)
            } else if let Some(r) = tok.strip_prefix('=') {
                (Cmp::Eq, r)
            } else {
                (Cmp::Eq, tok)
            };
            parts.push((cmp, parse_partial(rest)?));
        }
        (!parts.is_empty()).then_some(VersionRange { parts })
    }

    pub fn matches(&self, v: &Version) -> bool {
        self.parts.iter().all(|(c, w)| match c {
            Cmp::Ge => v >= w,
            Cmp::Gt => v > w,
            Cmp::Le => v <= w,
            Cmp::Lt => v < w,
            Cmp::Eq => v == w,
        })
    }
}
