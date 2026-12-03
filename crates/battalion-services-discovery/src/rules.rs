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
    let lower = route.to_ascii_lowercase().replace("%2e", ".").replace("%2f", "/").replace("%5c", "/");
    if lower.split('/').any(|seg| seg == ".." || seg == ".") {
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
pub fn redact(body: &[u8], secret: &[u8]) -> Vec<u8> {
    if secret.is_empty() || body.len() < secret.len() {
        return body.to_vec();
    }
    let mut out = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        if body[i..].starts_with(secret) {
            out.extend_from_slice(b"[redacted]");
            i += secret.len();
        } else {
            out.push(body[i]);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        for ok in ["/api/posts", "/api/posts?limit=5&q=a%20b", "/"] {
            assert!(check_path(ok, 2048).is_ok(), "{ok}");
        }
        for bad in ["", "api", "//evil.example/x", "http://x/y", "/a/../b", "/a/%2E%2E/b", "/a/..%2fb", "/a b", "/a\\b", "/u@h", "/a#f", "/a\n"] {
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
}
