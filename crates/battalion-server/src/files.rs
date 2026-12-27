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
//! - UNIFY-5: both routes take `root=<id>` (as `os_fs_*` do): a remote root (`fs.roots`) is read and written through its own
//!   `os_fs_*` calls in chunks, so the browser reaches it with the same two routes. An upload lands in a temp name beside the
//!   target and is renamed in (a failed one is deleted); a download streams chunk by chunk.
//! - PAIR-3: a peer root (one of the person's own paired computers) the same way, over its link.
//!
//! A person sees only their own Files: the root is looked up from the session's person on every request.

use crate::gateway::{percent_decode, speaks_for, Gated, Registered, Shared};
use crate::http::{self, Body, Reply, Request};
use crate::signin;
use battalion_host::fs::{Fs, FsError};
use battalion_host::roots::{RootError, Roots, Target};
use battalion_host::xfer::End;
use battalion_host::Paths;
use base64::Engine as _;
use serde_json::{json, Value};
use std::fmt::Write as _;
use std::io::Read;
use std::net::TcpStream;

/// Bytes in a megabyte (`fs.maxUploadMb` counts in them).
const BYTES_PER_MB: u64 = 1024 * 1024; // not-a-limit: the size of a megabyte, a unit

/// The person's Files: their scoped home, their `Fs` and (PAIR-3) their uid, or the reply that refuses the request. And the connection
/// `stream` as it speaks for their session (SESSION-END-2: a sign-out cuts the file under way, a lock holds a download).
fn files_of<'a>(stream: &TcpStream, req: &Request, shared: &'a Shared, post: bool) -> Result<(Paths, Fs, String, Option<Registered<'a>>), Reply> {
    let (principal, open) = if shared.gate() {
        let s = if post { signin::signed_post(req, shared)? } else { signin::signed(req, shared)? };
        if s.row.locked {
            return Err(Reply::error("locked", "the session is locked; unlock it with the password (POST /v1/unlock)"));
        }
        let open = speaks_for(shared, &s.row, stream)?;
        (s.who, Some(open))
    } else {
        (shared.shell.core.principal(), None)
    };
    let home = principal.scoped(&shared.shell.core.paths);
    let fs = battalion_host::fs::open_for(&home).map_err(refuse)?;
    Ok((home, fs, principal.uid.as_str().to_string(), open))
}

fn refuse(e: FsError) -> Reply {
    Reply::error(e.code(), e.to_string())
}

/// `POST /v1/upload`.
pub(crate) fn upload<'a>(stream: &mut TcpStream, req: &Request, shared: &'a Shared) -> (Reply, Option<Registered<'a>>) {
    let (home, fs, uid, open) = match files_of(stream, req, shared, true) {
        Ok(f) => f,
        Err(r) => return (r, None),
    };
    let gate = open.as_ref().map(|o| o.gate(&shared.settings)).unwrap_or_default();
    (upload_to(&mut Gated(stream, &gate), req, shared, (home, fs, uid)), open)
}

fn upload_to(stream: &mut impl Read, req: &Request, shared: &Shared, (home, fs, uid): (Paths, Fs, String)) -> Reply {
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
    let mut body = std::io::Cursor::new(&req.rest[..have]).chain(stream);
    match root_of(req, shared, &home, &uid) {
        Err(r) => return r,
        Ok(Some(remote)) => return upload_remote(&fs, remote.as_ref(), &path, &mut body, len, overwrite),
        Ok(None) => {}
    }
    match fs.write_stream(&path, &mut body, len, overwrite) {
        Ok(v) => Reply::json(http::OK, &json!({"ok": true, "value": v})),
        Err(e) => refuse(e),
    }
}

/// `GET /v1/files/<path>`: the file as an attachment, or a folder's entries.
pub(crate) fn download<'a>(stream: &TcpStream, req: &Request, shared: &'a Shared) -> (Reply, Option<Registered<'a>>) {
    match files_of(stream, req, shared, false) {
        Ok((home, fs, uid, open)) => (download_from(req, shared, (home, fs, uid)), open),
        Err(r) => (r, None),
    }
}

fn download_from(req: &Request, shared: &Shared, (home, fs, uid): (Paths, Fs, String)) -> Reply {
    let Some(path) = percent_decode(req.path.strip_prefix("/v1/files").unwrap_or("")) else { return Reply::error("bad_request", "the path does not decode") };
    let rel = path.trim_matches('/');
    match root_of(req, shared, &home, &uid) {
        Err(r) => return r,
        Ok(Some(remote)) => return download_remote(req, &fs, remote, rel),
        Ok(None) => {}
    }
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

/// A root other than the local one, as the routes use it.
type OtherRoot = Box<dyn End + Send>;

/// The remote (or PAIR-3: peer) root `?root=` names; `None` for the local root (missing or `local`). Only person `uid`'s own
/// paired computers are roots here.
fn root_of(req: &Request, shared: &Shared, home: &Paths, uid: &str) -> Result<Option<OtherRoot>, Reply> {
    let Some(id) = req.query("root").and_then(percent_decode).filter(|r| r != battalion_host::roots::LOCAL) else { return Ok(None) };
    let core = &shared.shell.core;
    let roots = Roots::load(home).with_peers(&core.peers, &core.peer_links, uid);
    match roots.target(&json!({"root": id})) {
        Ok(Target::Local) => return Ok(None),
        Ok(_) => {}
        Err(e) => return Err(refuse_root(e)),
    }
    // A root is not `Clone`: take the one the id names out of the loaded set.
    let Roots { remotes, peers, .. } = roots;
    if let Some(r) = remotes.into_iter().find(|r| r.id == id) {
        return Ok(Some(Box::new(r)));
    }
    Ok(peers.into_iter().find(|p| p.id == id).map(|p| Box::new(p) as OtherRoot))
}

fn refuse_root(e: RootError) -> Reply {
    Reply::error(&e.code, e.to_string())
}

/// The bytes one call to a remote root moves: what the local Files read in one call, never more than it writes in one call.
fn chunk_bytes(fs: &Fs) -> usize {
    fs.settings.read_max_bytes.min(fs.settings.write_max_bytes).max(1) as usize
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// `POST /v1/upload?root=<remote>`: chunks into a temp name beside the target, then renamed in.
fn upload_remote(fs: &Fs, remote: &dyn End, path: &str, body: &mut dyn Read, len: u64, overwrite: bool) -> Reply {
    let max = fs.settings.max_upload_mb.saturating_mul(BYTES_PER_MB);
    if len > max {
        return Reply::error("too_large", format!("the file is larger than the {} MB this computer takes", fs.settings.max_upload_mb));
    }
    let exists = remote.call("os_fs_stat", &json!({"path": path})).is_ok();
    if exists && !overwrite {
        return Reply::error("exists", "the target exists; send overwrite=1 to replace it");
    }
    let tmp = format!("{path}.upload-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    let result = (|| -> Result<(), RootError> {
        let mut buf = vec![0u8; chunk_bytes(fs)];
        let (mut sent, mut first) = (0u64, true);
        while sent < len || first {
            let want = (len - sent).min(buf.len() as u64) as usize;
            body.read_exact(&mut buf[..want]).map_err(|_| RootError::new("io", "the upload ended before its Content-Length"))?;
            remote.call("os_fs_write", &json!({"path": tmp, "data": b64().encode(&buf[..want]), "as": "base64", "overwrite": false, "append": !first}))?;
            sent += want as u64;
            first = false;
        }
        if exists {
            remote.call("os_fs_delete", &json!({"path": path}))?;
        }
        remote.call("os_fs_rename", &json!({"from": tmp, "to": path}))?;
        Ok(())
    })();
    match result {
        Ok(()) => Reply::json(http::OK, &json!({"ok": true, "value": {"path": path, "size": len}})),
        Err(e) => {
            let _ = remote.call("os_fs_delete", &json!({"path": tmp}));
            refuse_root(e)
        }
    }
}

/// A remote file as an attachment (read in chunks while it is sent), or a remote folder's entries.
fn download_remote(req: &Request, fs: &Fs, remote: OtherRoot, rel: &str) -> Reply {
    let stat = match remote.call("os_fs_stat", &json!({"path": rel})) {
        Ok(v) => v,
        Err(e) => return refuse_root(e),
    };
    if stat.get("target").and_then(Value::as_str) == Some("dir") || rel.is_empty() {
        let mut args = json!({"path": rel});
        if let Some(l) = req.query("limit").and_then(|l| l.parse::<usize>().ok()) {
            args["limit"] = json!(l);
        }
        if let Some(c) = req.query("cursor").and_then(percent_decode) {
            args["cursor"] = json!(c);
        }
        return match remote.call("os_fs_list", &args) {
            Ok(v) => Reply::json(http::OK, &json!({"ok": true, "value": v})),
            Err(e) => refuse_root(e),
        };
    }
    let size = stat.get("size").and_then(Value::as_u64).unwrap_or(0);
    let name = stat.get("name").and_then(Value::as_str).unwrap_or("download").to_string();
    let reader = RemoteReader { remote, path: rel.to_string(), offset: 0, size, chunk: chunk_bytes(fs), buf: Vec::new(), at: 0 };
    Reply { status: http::OK, content_type: "application/octet-stream", body: Body::Stream(Box::new(reader), size), headers: Vec::new() }.with_header("Content-Disposition", disposition(&name))
}

/// Reads a remote file through `os_fs_read` one chunk at a time.
struct RemoteReader {
    remote: OtherRoot,
    path: String,
    offset: u64,
    size: u64,
    chunk: usize,
    buf: Vec<u8>,
    at: usize,
}

impl Read for RemoteReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.at >= self.buf.len() {
            if self.offset >= self.size {
                return Ok(0);
            }
            let v = self.remote.call("os_fs_read", &json!({"path": self.path, "offset": self.offset, "length": self.chunk, "as": "base64"})).map_err(|e| std::io::Error::other(e.to_string()))?;
            let data = v.get("data").and_then(Value::as_str).unwrap_or("");
            self.buf = b64().decode(data).map_err(|e| std::io::Error::other(e.to_string()))?;
            self.at = 0;
            if self.buf.is_empty() {
                return Ok(0);
            }
            self.offset += self.buf.len() as u64;
        }
        let n = out.len().min(self.buf.len() - self.at);
        out[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
        self.at += n;
        Ok(n)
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
        assert!(d.starts_with("attachment; filename=\"a_b_c__d _.txt\""), "{d}");
        assert!(d.ends_with("filename*=UTF-8''a%22b%5Cc%0D%0Ad%20%C3%A9.txt"), "{d}");
    }
}
