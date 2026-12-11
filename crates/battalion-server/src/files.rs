// SPDX-License-Identifier: MPL-2.0
//! WEB-6: files in a browser. Two routes over the signed-in person's own Files (the same [`battalion_host::fs::open_for`] root and
//! the same path rules as `os_fs_*`, so a path that leaves the root is refused the same way):
//!
//! - `POST /v1/upload?path=<rel>[&overwrite=1]`: the body (`application/octet-stream`, a `Content-Length`) is streamed to a temp
//!   file beside the target and renamed in; at most `fs.maxUploadMb` (a larger one is refused before a byte is read). A session
//!   needs an allowed `Origin` and the CSRF header, as every POST does.
//! - `GET /v1/files/<path>`: a file is sent as an attachment (`Content-Disposition`); a folder answers its entries as JSON
//!   (`{ok, value: {entries, next?}}`, `?cursor=` and `?limit=`), which the in-page picker lists.
//!
//! A person sees only their own Files: the root is looked up from the session's person on every request.

use crate::gateway::{percent_decode, Shared};
use crate::http::{self, Body, Reply, Request};
use crate::signin;
use battalion_host::fs::{Fs, FsError};
use serde_json::json;
use std::fmt::Write as _;
use std::io::Read;
use std::net::TcpStream;

/// The person's Files: their `Fs`, or the reply that refuses the request.
fn files_of(req: &Request, shared: &Shared, post: bool) -> Result<Fs, Reply> {
    let principal = if shared.gate() {
        let s = if post { signin::signed_post(req, shared)? } else { signin::signed(req, shared)? };
        if s.row.locked {
            return Err(Reply::error("locked", "the session is locked; unlock it with the password (POST /v1/unlock)"));
        }
        s.who
    } else {
        shared.shell.core.principal()
    };
    let home = principal.scoped(&shared.shell.core.paths);
    battalion_host::fs::open_for(&home).map_err(refuse)
}

fn refuse(e: FsError) -> Reply {
    Reply::error(e.code(), e.to_string())
}

/// `POST /v1/upload`.
pub(crate) fn upload(stream: &mut TcpStream, req: &Request, shared: &Shared) -> Reply {
    let fs = match files_of(req, shared, true) {
        Ok(f) => f,
        Err(r) => return r,
    };
    if !req.header("content-type").is_some_and(|c| c.to_ascii_lowercase().starts_with("application/octet-stream")) {
        return Reply::error("unsupported_media_type", "send the file as application/octet-stream");
    }
    if req.header("transfer-encoding").is_some() {
        return Reply::error("length_required", "send the body with a Content-Length, not chunked");
    }
    let Some(len) = req.header("content-length").and_then(|v| v.parse::<u64>().ok()) else {
        return Reply::error("length_required", "a Content-Length is needed");
    };
    let Some(path) = req.query("path").and_then(percent_decode).filter(|p| !p.is_empty()) else {
        return Reply::error("bad_args", "'path' is needed: the file's place in your Files");
    };
    let overwrite = matches!(req.query("overwrite"), Some("1" | "true"));
    // The head's leftover bytes are the start of the body; the rest streams from the socket. Nothing is held in memory.
    let have = (req.rest.len() as u64).min(len) as usize;
    let mut body = std::io::Cursor::new(&req.rest[..have]).chain(&mut *stream);
    match fs.write_stream(&path, &mut body, len, overwrite) {
        Ok(v) => Reply::json(http::OK, &json!({"ok": true, "value": v})),
        Err(e) => refuse(e),
    }
}

/// `GET /v1/files/<path>`: the file as an attachment, or a folder's entries.
pub(crate) fn download(req: &Request, shared: &Shared) -> Reply {
    let fs = match files_of(req, shared, false) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let Some(path) = percent_decode(req.path.strip_prefix("/v1/files").unwrap_or("")) else { return Reply::error("bad_request", "the path does not decode") };
    let rel = path.trim_matches('/');
    let file = if rel.is_empty() { Err(FsError::NotAFile) } else { fs.open_file(rel) };
    match file {
        Ok((file, len, name)) => Reply { status: http::OK, content_type: "application/octet-stream", body: Body::File(file, len), headers: Vec::new() }.with_header("Content-Disposition", disposition(&name)),
        // A folder (or the root): its entries.
        Err(FsError::NotAFile) => {
            let limit = req.query("limit").and_then(|l| l.parse::<usize>().ok());
            let cursor = req.query("cursor").and_then(percent_decode);
            match fs.list(rel, cursor.as_deref(), limit) {
                Ok(v) => Reply::json(http::OK, &json!({"ok": true, "value": v})),
                Err(e) => refuse(e),
            }
        }
        Err(e) => refuse(e),
    }
}

/// `attachment; filename="<ascii>"; filename*=UTF-8''<percent-encoded>`: a quote, a backslash or a control character never
/// reaches the header unescaped.
fn disposition(name: &str) -> String {
    let ascii: String = name.chars().map(|c| if c.is_ascii_graphic() && !matches!(c, '"' | '\\' | '%' | ';') || c == ' ' { c } else { '_' }).collect();
    let mut enc = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_') {
            enc.push(b as char);
        } else {
            let _ = write!(enc, "%{b:02X}");
        }
    }
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{enc}")
}

#[cfg(test)]
mod tests {
    use super::disposition;

    #[test]
    fn the_filename_cannot_break_the_header() {
        let d = disposition("a\"b\\c\r\nd é.txt");
        assert!(!d.contains(['\r', '\n']));
        assert!(d.starts_with("attachment; filename=\"a_b_c__d __.txt\""), "{d}");
        assert!(d.ends_with("filename*=UTF-8''a%22b%5Cc%0D%0Ad%20%C3%A9.txt"), "{d}");
    }
}
