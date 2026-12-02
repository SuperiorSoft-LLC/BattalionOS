// SPDX-License-Identifier: MPL-2.0
//! Docker's RFC 3339 timestamps (`2026-12-02T17:16:05.123456789Z`) to ms since the epoch, without a date crate.

/// Split a `timestamps=true` log line into (ms, text). A line without a readable stamp answers (0, the whole line).
pub fn split_timestamp(line: &str) -> (u64, &str) {
    match line.split_once(' ') {
        Some((stamp, rest)) => match parse_rfc3339_ms(stamp) {
            Some(ms) => (ms, rest),
            None => (0, line),
        },
        None => match parse_rfc3339_ms(line) {
            Some(ms) => (ms, ""),
            None => (0, line),
        },
    }
}

/// `YYYY-MM-DDTHH:MM:SS[.fraction](Z|±HH:MM)` to ms since the epoch.
pub fn parse_rfc3339_ms(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b't') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, se) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 60 {
        return None;
    }
    let mut i = 19;
    let mut ms = 0i64;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        let frac = &s[start..i];
        if frac.is_empty() {
            return None;
        }
        let mut digits: String = frac.chars().take(3).collect();
        while digits.len() < 3 {
            digits.push('0');
        }
        ms = digits.parse().ok()?;
    }
    let offset_s = match b.get(i)? {
        b'Z' | b'z' if i + 1 == b.len() => 0,
        sign @ (b'+' | b'-') if i + 6 == b.len() && b[i + 3] == b':' => {
            let oh = num(i + 1..i + 3)?;
            let om = num(i + 4..i + 6)?;
            let v = oh * 3600 + om * 60;
            if *sign == b'+' { v } else { -v }
        }
        _ => return None,
    };
    let days = days_from_civil(y, mo, d);
    let secs = days * 86_400 + h * 3600 + mi * 60 + se - offset_s;
    u64::try_from(secs * 1000 + ms).ok()
}

/// Days since 1970-01-01 (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_docker_stamps() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:01.5Z"), Some(1500));
        // 2026-12-02T17:16:05.123456789Z
        assert_eq!(parse_rfc3339_ms("2026-12-02T17:16:05.123456789Z"), Some(1_796_231_765_123));
        assert_eq!(parse_rfc3339_ms("2026-12-02T18:16:05.123+01:00"), Some(1_796_231_765_123));
        assert_eq!(parse_rfc3339_ms("2000-02-29T00:00:00Z"), Some(951_782_400_000));
        assert_eq!(parse_rfc3339_ms("not a stamp"), None);
        assert_eq!(parse_rfc3339_ms("2026-13-02T17:16:05Z"), None);
    }

    #[test]
    fn splits_log_lines() {
        assert_eq!(split_timestamp("1970-01-01T00:00:02Z hello world"), (2000, "hello world"));
        assert_eq!(split_timestamp("plain line"), (0, "plain line"));
        assert_eq!(split_timestamp("1970-01-01T00:00:02Z"), (2000, ""));
    }
}
