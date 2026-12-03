// SPDX-License-Identifier: MPL-2.0
//! The checks of a page's `bos.services.fetch`: pure, tested without a network.

/// The methods a page may use.
pub const METHODS: &[&str] = &["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"];

/// The headers the OS owns: a page's copy is dropped (the OS adds its own credential; framing is the transport's).
const OS_HEADERS: &[&str] = &["authorization", "proxy-authorization", "cookie", "host", "content-length", "transfer-encoding", "connection", "upgrade", "te", "trailer", "keep-alive", "forwarded"];

/// The method, upper case, or why it is refused.
pub fn check_method(m: &str) -> Result<String, String> {
    let up = m.trim().to_ascii_uppercase();
    if METHODS.contains(&up.as_str()) {
        Ok(up)
    } else {
        Err(format!("method '{m}' is not allowed ({})", METHODS.join(", ")))
    }
}

/// A path on the service: starts with one `/`, at most `max` bytes, no spaces or control characters, no backslash, no `..`
/// segment (also percent-encoded), no `@`, `#` or scheme. The query is kept. The page names a path, never a host.
pub fn check_path(p: &str, max: usize) -> Result<String, String> {
    if p.is_empty() || p.len() > max {
        return Err(format!("the path must be 1 to {max} bytes"));
    }
    if !p.starts_with('/') || p.starts_with("//") {
        return Err(format!("'{p}' is not a path on the service (it must start with one '/')"));
    }
    if p.chars().any(|c| c.is_control() || c.is_whitespace() || matches!(c, '\\' | '@' | '#')) {
        return Err("the path has a character that is not allowed (space, control, '\\', '@' or '#')".into());
    }
    let route = p.split('?').next().unwrap_or("");
    let lower = route.to_ascii_lowercase();
    // CM-SEC2: double encoding (`%252e` is `%2e` once a server decodes it again) is refused outright in the route.
    if lower.contains("%25") {
        return Err("the path may not be encoded twice ('%25')".into());
    }
    let lower = lower.replace("%2e", ".").replace("%2f", "/").replace("%5c", "/").replace("%3b", ";");
    // A segment's path parameters (`..;x`, `..;`) do not hide a climb: Tomcat and others read `..;` as `..`.
    if lower.split('/').map(|seg| seg.split(';').next().unwrap_or("")).any(|seg| seg == ".." || seg == ".") {
        return Err("the path may not climb out ('..')".into());
    }
    Ok(p.to_string())
}

fn token(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c))
}

/// A page's header: `Ok(Some)` kept (name lower case), `Ok(None)` dropped (one the OS owns, or any `x-forwarded-*`), `Err` a
/// bad name or value (a control byte other than HTAB, or over 4096 bytes).
pub fn check_header(name: &str, value: &str) -> Result<Option<(String, String)>, String> {
    if !token(name) {
        return Err(format!("'{name}' is not a header name"));
    }
    // CM-SEC1: every control byte but HTAB is refused (CR, LF and NUL split or end a header; the others, DEL included, are
    // not legal field content and some servers and proxies treat them as separators).
    if value.len() > 4096 || value.bytes().any(|c| (c < 0x20 && c != b'\t') || c == 0x7f) {
        return Err(format!("the value of header '{name}' is not allowed"));
    }
    let n = name.to_ascii_lowercase();
    if OS_HEADERS.contains(&n.as_str()) || n.starts_with("x-forwarded-") || n.starts_with("proxy-") {
        return Ok(None);
    }
    Ok(Some((n, value.to_string())))
}

/// `body` with every copy of `secret` replaced by `[redacted]` (a service that echoes the key must not hand it to the page).
///
/// CM-SEC2: also the common encodings of an echo. A run whose percent-escapes (`%73`), JSON escapes (`\u0062`, `\/`,
/// `\\`, `\"`) or a mix of them decode to the secret is redacted whole; so is a base64 run (standard or url-safe, padded
/// or not, at any alignment) whose decoded bytes contain the secret (`Bearer <key>` encoded together, for one).
pub fn redact(body: &[u8], secret: &[u8]) -> Vec<u8> {
    if secret.is_empty() {
        return body.to_vec();
    }
    let out = redact_escaped(body, secret);
    redact_base64(&out, secret)
}

fn hex(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

/// One decoded unit at `body[i..]`: (bytes, encoded length). Percent and JSON escapes are decoded; anything else is itself.
fn unit(body: &[u8], i: usize) -> (Vec<u8>, usize) {
    let b = body[i];
    if b == b'%' && i + 2 < body.len() {
        if let (Some(h), Some(l)) = (hex(body[i + 1]), hex(body[i + 2])) {
            return (vec![h * 16 + l], 3);
        }
    }
    if b == b'\\' && i + 1 < body.len() {
        match body[i + 1] {
            b'u' if i + 5 < body.len() => {
                let code = body[i + 2..i + 6].iter().try_fold(0u32, |acc, &c| hex(c).map(|d| acc * 16 + d as u32));
                if let Some(ch) = code.and_then(char::from_u32) {
                    let mut buf = [0u8; 4];
                    return (ch.encode_utf8(&mut buf).as_bytes().to_vec(), 6);
                }
            }
            c @ (b'/' | b'\\' | b'"') => return (vec![c], 2),
            _ => {}
        }
    }
    (vec![b], 1)
}

/// Exact and escaped copies: decode the body unit by unit, keeping where each decoded byte came from, and redact the
/// original span of every match.
fn redact_escaped(body: &[u8], secret: &[u8]) -> Vec<u8> {
    if !body.iter().any(|&c| c == b'%' || c == b'\\') {
        return redact_exact(body, secret);
    }
    let (mut decoded, mut from) = (Vec::with_capacity(body.len()), Vec::with_capacity(body.len() + 1));
    let mut i = 0;
    while i < body.len() {
        let (bytes, len) = unit(body, i);
        for b in bytes {
            decoded.push(b);
            from.push(i);
        }
        i += len;
    }
    from.push(body.len());
    let mut spans = Vec::new();
    let mut j = 0;
    while j + secret.len() <= decoded.len() {
        if decoded[j..].starts_with(secret) {
            // The end is the start of the unit after the last matched byte.
            let last = from[j + secret.len() - 1];
            let end = from[j + secret.len()..].iter().copied().find(|&e| e > last).unwrap_or(body.len());
            spans.push((from[j], end));
            j += secret.len();
        } else {
            j += 1;
        }
    }
    replace_spans(body, &spans)
}

fn redact_exact(body: &[u8], secret: &[u8]) -> Vec<u8> {
    let mut spans = Vec::new();
    let mut i = 0;
    while i + secret.len() <= body.len() {
        if body[i..].starts_with(secret) {
            spans.push((i, i + secret.len()));
            i += secret.len();
        } else {
            i += 1;
        }
    }
    replace_spans(body, &spans)
}

fn replace_spans(body: &[u8], spans: &[(usize, usize)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len());
    let mut at = 0;
    for &(s, e) in spans {
        if s < at {
            continue;
        }
        out.extend_from_slice(&body[at..s]);
        out.extend_from_slice(b"[redacted]");
        at = e;
    }
    out.extend_from_slice(&body[at..]);
    out
}

fn b64_value(c: u8) -> Option<u32> {
    Some(match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' | b'-' => 62,
        b'/' | b'_' => 63,
        _ => return None,
    } as u32)
}

/// Decodes base64 (either alphabet), dropping a trailing partial group.
fn b64_decode(run: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(run.len() * 3 / 4);
    for chunk in run.chunks(4) {
        let v: Vec<u32> = chunk.iter().filter_map(|&c| b64_value(c)).collect();
        if v.len() < 2 {
            break;
        }
        let n = v.iter().enumerate().fold(0u32, |acc, (k, x)| acc | (x << (18 - 6 * k)));
        out.push((n >> 16) as u8);
        if v.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if v.len() > 3 {
            out.push(n as u8);
        }
    }
    out
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// Base64 runs whose decoded bytes hold the secret, tried at the four alignments (a run may start mid-group).
fn redact_base64(body: &[u8], secret: &[u8]) -> Vec<u8> {
    // The shortest run that can hold the secret's bytes.
    let min = secret.len().div_ceil(3) * 4;
    let mut spans = Vec::new();
    let mut i = 0;
    while i < body.len() {
        if b64_value(body[i]).is_none() {
            i += 1;
            continue;
        }
        let start = i;
        while i < body.len() && b64_value(body[i]).is_some() {
            i += 1;
        }
        let mut end = i;
        while end < body.len() && body[end] == b'=' && end - i < 2 {
            end += 1;
        }
        if i - start >= min && (0..4).any(|k| start + k < i && contains(&b64_decode(&body[start + k..i]), secret)) {
            spans.push((start, end));
        }
        i = end.max(i);
    }
    replace_spans(body, &spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        for ok in ["/api/posts", "/api/posts?limit=5&q=a%20b", "/", "/a;v=1/b", "/a/...b", "/x?q=100%25"] {
            assert!(check_path(ok, 2048).is_ok(), "{ok}");
        }
        for bad in ["", "api", "//evil.example/x", "http://x/y", "/a/../b", "/a/%2E%2E/b", "/a/..%2fb", "/a/..;/b", "/a/..;x/b", "/..;", "/a/.;/b", "/a/..%3b/b", "/a/%252e%252e/b", "/a/%252E./b", "/a%252fb", "/a b", "/a\\b", "/u@h", "/a#f", "/a\n"] {
            assert!(check_path(bad, 2048).is_err(), "{bad:?}");
        }
        assert!(check_path("/abc", 3).is_err());
    }

    #[test]
    fn methods_and_headers() {
        assert_eq!(check_method("post").unwrap(), "POST");
        assert!(check_method("CONNECT").is_err() && check_method("TRACE").is_err());
        assert_eq!(check_header("Accept", "application/json").unwrap(), Some(("accept".into(), "application/json".into())));
        for dropped in ["Authorization", "cookie", "Host", "X-Forwarded-For", "Proxy-Authorization", "Content-Length"] {
            assert_eq!(check_header(dropped, "x").unwrap(), None, "{dropped}");
        }
        assert!(check_header("Bad Name", "x").is_err());
        assert!(check_header("x-a", "v\r\nInjected: 1").is_err());
    }

    #[test]
    fn redacts_every_copy() {
        assert_eq!(redact(b"k=SECRET;SECRET", b"SECRET"), b"k=[redacted];[redacted]".to_vec());
        assert_eq!(redact(b"none", b"SECRET"), b"none".to_vec());
    }

    #[test]
    fn redacts_encoded_copies() {
        let key = b"sb-admin-7f3c9d2e4a1b";
        let cases: &[&[u8]] = &[
            br#"{"esc":"sb-admin-7f3c9d2e4a1\u0062"}"#,
            br#"{"esc":"\u0073\u0062-admin-7f3c9d2e4a1b"}"#,
            b"q=%73%62%2D%61%64%6D%69%6E%2D7f3c9d2e4a1b&x=1",
            b"q=sb-admin%2d7f3c9d2e4a1b",
            br#"{"b64":"QmVhcmVyIHNiLWFkbWluLTdmM2M5ZDJlNGExYg=="}"#,
            br#"{"b64":"c2ItYWRtaW4tN2YzYzlkMmU0YTFi"}"#,
            br#"{"b64url":"QmVhcmVyIHNiLWFkbWluLTdmM2M5ZDJlNGExYg"}"#,
            // base64 of "xBearer sb-admin-..." (the key at another alignment)
            br#"{"b64":"eEJlYXJlciBzYi1hZG1pbi03ZjNjOWQyZTRhMWI="}"#,
        ];
        for c in cases {
            let out = redact(c, key);
            let text = String::from_utf8_lossy(&out);
            assert!(text.contains("[redacted]"), "{} -> {text}", String::from_utf8_lossy(c));
        }
        // Text that only looks encoded is kept as it was.
        for keep in [&b"100% done \\ path\\to"[..], b"aGVsbG8gd29ybGQ=", b"%zz \\u12"] {
            assert_eq!(redact(keep, key), keep.to_vec());
        }
    }
}
