// SPDX-License-Identifier: Apache-2.0
//! The small text rules shared by the manifest, the messages and the commands.

/// A service id: `a-z0-9-`, 2 to 63 characters, first a letter or digit (the Armory id rule, reused).
pub fn valid_service_id(id: &str) -> bool {
    battalion_app_api::manifest::valid_id(id)
}

/// A name inside a manifest (port, secret, alias, capability, output key): `^[a-z][a-z0-9_]{0,62}$`.
pub fn valid_name(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=63).contains(&b.len()) && b[0].is_ascii_lowercase() && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

/// A volume name: `a-z0-9-`, 1 to 63, first a letter or digit (it becomes `bos-<id>-<name>`).
pub fn valid_volume_name(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=63).contains(&b.len()) && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit()) && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

/// A dependency `params` value, checked before it reaches a template: `^[a-z][a-z0-9_]{0,62}$`.
pub fn valid_param(s: &str) -> bool {
    valid_name(s)
}

/// An environment variable name: `^[A-Za-z_][A-Za-z0-9_]*$`, at most 255.
pub fn valid_env_name(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=255).contains(&b.len()) && (b[0].is_ascii_alphabetic() || b[0] == b'_') && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

/// A nonce: 16 to 64 of `[A-Za-z0-9_-]` (the REMOTE-APPROVE-1 rule).
pub fn valid_nonce(n: &str) -> bool {
    (16..=64).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Lower-case hex sha256: 64 of `[0-9a-f]`.
pub fn valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// An image digest: `sha256:` + lower-case hex sha256.
pub fn valid_digest(s: &str) -> bool {
    s.strip_prefix("sha256:").is_some_and(valid_sha256_hex)
}

/// A request id or device id: 1 to 64 of `[A-Za-z0-9_.:-]`. Never empty, never a newline.
pub fn valid_token(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

/// A subject (service id, container id, device id): 1 to 128 of `[A-Za-z0-9_.:-]`, and not only dots (CM-SEC2: `.` and
/// `..` are never a subject, so one can never climb out of a folder). This is the message rule only: code that turns a
/// subject into a name or a path checks it with the rule of what it names ([`crate::command::CommandRequest::service_subject`]).
pub fn valid_subject(s: &str) -> bool {
    (1..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':')) && !s.bytes().all(|b| b == b'.')
}

/// An absolute container path with no `..`, no NUL, no empty segment, not `/` itself.
/// The longest `web.path`.
pub const MAX_WEB_PATH: usize = 256;

/// A `web.path` (the edge route's path prefix, written into the Caddyfile): `/`, or `/` and segments of `A-Za-z0-9-._~`
/// with no empty or `..` segment. No space, brace, quote, `#`, `*` or newline, so the value can never end the
/// Caddyfile token it sits in and open a directive or a site block of its own (CM-SEC3).
pub fn valid_web_path(p: &str) -> bool {
    if p == "/" {
        return true;
    }
    let p = p.strip_suffix('/').unwrap_or(p);
    p.len() > 1
        && p.len() <= MAX_WEB_PATH
        && p.starts_with('/')
        && p[1..].split('/').all(|s| !s.is_empty() && s != ".." && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')))
}

pub fn valid_container_path(p: &str) -> bool {
    p.len() > 1 && p.starts_with('/') && !p.contains('\0') && !p.contains('\\') && !p[1..].split('/').any(|s| s.is_empty() || s == "..")
}
