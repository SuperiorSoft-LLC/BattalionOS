// SPDX-License-Identifier: Apache-2.0
use std::cmp::Ordering;

/// `major.minor.patch`, numeric. A `-pre` suffix sorts before the release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub parts: [u64; 3],
    pub pre: Option<String>,
}

impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
            Some(_) => return None,
            None => (s, None),
        };
        let mut it = core.split('.');
        let mut parts = [0u64; 3];
        for p in parts.iter_mut() {
            let seg = it.next()?;
            if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            *p = seg.parse().ok()?;
        }
        if it.next().is_some() {
            return None;
        }
        Some(Version { parts, pre })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Version {
    fn cmp(&self, o: &Self) -> Ordering {
        self.parts.cmp(&o.parts).then_with(|| match (&self.pre, &o.pre) {
            (None, None) => Ordering::Equal,
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (Some(a), Some(b)) => cmp_pre(a, b),
        })
    }
}

/// Semver precedence of two pre-release tags: dot parts left to right; numeric parts as numbers (so `-10` is after `-9`),
/// a numeric part before a text part, text parts as ASCII; when one is a prefix of the other, the shorter comes first.
fn cmp_pre(a: &str, b: &str) -> Ordering {
    fn num(s: &str) -> Option<&str> {
        if !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()) { Some(s.trim_start_matches('0')) } else { None }
    }
    let (mut x, mut y) = (a.split('.'), b.split('.'));
    loop {
        let o = match (x.next(), y.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(p), Some(q)) => match (num(p), num(q)) {
                (Some(m), Some(n)) => m.len().cmp(&n.len()).then_with(|| m.cmp(n)),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => p.cmp(q),
            },
        };
        if o != Ordering::Equal {
            return o;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_and_orders() {
        assert!(Version::parse("1.2").is_none());
        assert!(Version::parse("1.2.x").is_none());
        assert!(Version::parse("1.2.3.4").is_none());
        assert!(Version::parse("1.2.3-").is_none());
        assert!(Version::parse("0.9.0").unwrap() < Version::parse("0.10.0").unwrap());
        assert!(Version::parse("1.0.0-rc1").unwrap() < Version::parse("1.0.0").unwrap());
    }

    /// BOS-UPDATE-GATE-1: numeric pre-release tags compare as numbers (semver 11.4), not as text.
    #[test]
    fn numeric_prerelease_parts_order_as_numbers() {
        let v = |s| Version::parse(s).unwrap();
        assert!(v("0.2.5-9") < v("0.2.5-10"));
        assert!(v("0.2.5-12345") < v("0.2.5-12346"));
        assert!(v("0.2.5-12345") < v("0.2.5"));
        assert!(v("1.0.0-rc.9") < v("1.0.0-rc.10"));
        assert!(v("1.0.0-alpha") < v("1.0.0-alpha.1"));
        assert!(v("1.0.0-1") < v("1.0.0-alpha"));
        assert!(v("1.0.0-alpha.beta") < v("1.0.0-beta"));
        assert_eq!(v("1.0.0-007").cmp(&v("1.0.0-7")), Ordering::Equal);
    }
}
