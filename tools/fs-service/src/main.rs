// SPDX-License-Identifier: MPL-2.0
//! FS-REMOTE-0 spike: one root folder served over HTTP with the os_fs_* calls of battalion-host::fs.
//!
//! The path rules, limits, result shapes and error codes are NOT re-implemented: every call goes to
//! `battalion_host::fs::Fs::call`, the same code the desktop shell runs for a page in a frame. This binary only adds
//! the transport: a bearer token, an origin allow-list (CORS), a body cap and a connection cap.
//!
//! API (docs/plans/FS-REMOTE-PLAN.md, section 1):
//!   POST /v1/call   {"cmd": "os_fs_list", "args": {...}} -> 200 {"ok": true, "result": ...}
//!                                                        | 4xx/5xx {"ok": false, "error": "<text> [<code>]", "code": "<code>"}
//!   POST /v1/watch  {"path": "..."} -> text/event-stream: `event: ready` {watch}, then `data:` {watch, path, change} per change.
//!                   Closing the stream is os_fs_unwatch.
//! Every request needs `Authorization: Bearer <token>`. There is no anonymous route.
//!
//! Environment:
//!   FS_SERVICE_ROOT        the served folder (default /data)
//!   FS_SERVICE_BIND        listen address (default 127.0.0.1:8080; the image sets 0.0.0.0:8080 INSIDE the container and the
//!                          compose file publishes it on 127.0.0.1 only)
//!   FS_SERVICE_TOKEN_FILE  a file holding the token (preferred), or FS_SERVICE_TOKEN; at least 32 characters; required
//!   FS_SERVICE_ORIGINS     comma list of browser origins allowed by CORS (default: none, so no browser page may call it)
//!   FS_SERVICE_SETTINGS    JSON of the `fs` settings of os.json (readMaxBytes, writeMaxBytes, listMax, watchMax, ...)
//!   FS_SERVICE_MAX_CONNS   the most requests handled at once, open watch streams included (default 32)

use battalion_host::fs::{Fs, FsError, Settings, COMMANDS, UNWATCH, WATCH, WRITE_COMMANDS};
use serde_json::{json, Value};
use std::io::{self, Read};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

const MIN_TOKEN_CHARS: usize = 32;

struct Svc {
    fs: Fs,
    token: String,
    origins: Vec<String>,
    max_body: u64,
    watches: AtomicUsize,
}

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn die(msg: &str) -> ! {
    eprintln!("fs-service: {msg}");
    std::process::exit(2)
}

fn load() -> (Svc, String, usize) {
    let token = match (env("FS_SERVICE_TOKEN_FILE"), env("FS_SERVICE_TOKEN")) {
        (Some(f), _) => std::fs::read_to_string(&f).unwrap_or_else(|_| die("FS_SERVICE_TOKEN_FILE cannot be read")).trim().to_string(),
        (None, Some(t)) => t,
        (None, None) => die("no token: set FS_SERVICE_TOKEN_FILE (or FS_SERVICE_TOKEN); there is no anonymous access"),
    };
    if token.chars().count() < MIN_TOKEN_CHARS || token.chars().any(|c| c.is_whitespace() || c.is_control()) {
        die("the token must be at least 32 characters with no spaces");
    }
    let settings: Settings = match env("FS_SERVICE_SETTINGS") {
        Some(j) => serde_json::from_str(&j).unwrap_or_else(|e| die(&format!("FS_SERVICE_SETTINGS is not valid: {e}"))),
        None => Settings::default(),
    };
    let root = env("FS_SERVICE_ROOT").unwrap_or_else(|| "/data".into());
    let fs = Fs::with_root(std::path::Path::new(&root), None, settings).unwrap_or_else(|e| die(&e.to_string()));
    // A base64 body is 4/3 of the bytes, plus the JSON around it.
    let max_body = fs.settings.write_max_bytes / 3 * 4 + 64 * 1024;
    let origins = env("FS_SERVICE_ORIGINS").map(|o| o.split(',').map(|s| s.trim().trim_end_matches('/').to_string()).filter(|s| !s.is_empty()).collect()).unwrap_or_default();
    let bind = env("FS_SERVICE_BIND").unwrap_or_else(|| "127.0.0.1:8080".into());
    let conns = env("FS_SERVICE_MAX_CONNS").and_then(|n| n.parse().ok()).unwrap_or(32);
    (Svc { fs, token, origins, max_body, watches: AtomicUsize::new(0) }, bind, conns)
}

/// Constant time in the token's length: no early exit on the first wrong byte.
fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn hdr(rq: &Request, name: &str) -> Option<String> {
    rq.headers().iter().find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name)).map(|h| h.value.as_str().to_string())
}

fn header(k: &str, v: &str) -> Header {
    Header::from_bytes(k.as_bytes(), v.as_bytes()).expect("a fixed ASCII header")
}

fn status_of(code: &str) -> u16 {
    match code {
        "bad_path" | "bad_args" | "not_text" => 400,
        "unauthorized" => 401,
        "leaves_root" | "origin" => 403,
        "not_found" | "no_such_watch" | "no_route" => 404,
        "not_a_folder" | "not_a_file" | "exists" | "not_empty" | "is_root" => 409,
        "too_large" => 413,
        "too_many_watches" | "busy" => 429,
        _ => 500,
    }
}

type Resp = Response<Box<dyn Read + Send>>;

fn json_resp(status: u16, v: &Value, cors: &[Header]) -> Resp {
    let body = v.to_string().into_bytes();
    let len = body.len();
    let mut r = Response::new(StatusCode(status), vec![header("Content-Type", "application/json")], Box::new(io::Cursor::new(body)) as Box<dyn Read + Send>, Some(len), None);
    for h in cors {
        r.add_header(h.clone());
    }
    r
}

/// A refusal in the OS's own form: `<text> [<code>]`, so app-api's `toError` makes the same typed error as under the OS.
fn refuse(code: &str, text: &str, cors: &[Header]) -> Resp {
    json_resp(status_of(code), &json!({"ok": false, "error": format!("{text} [{code}]"), "code": code}), cors)
}

fn fs_refuse(e: &FsError, cors: &[Header]) -> Resp {
    refuse(e.code(), &e.to_string(), cors)
}

/// The JSON body, refused over the cap before it is read (Content-Length) or while it is read (no length).
fn body(rq: &mut Request, max: u64) -> Result<Value, (&'static str, String)> {
    if rq.body_length().is_some_and(|n| n as u64 > max) {
        return Err(("too_large", format!("too large: a body of more than {max} bytes")));
    }
    let mut buf = Vec::new();
    rq.as_reader().take(max + 1).read_to_end(&mut buf).map_err(|_| ("bad_args", "the body could not be read".to_string()))?;
    if buf.len() as u64 > max {
        return Err(("too_large", format!("too large: a body of more than {max} bytes")));
    }
    serde_json::from_slice(&buf).map_err(|_| ("bad_args", "the body is not JSON".to_string()))
}

/// A watch that passed its checks: streamed by [`stream`] on the request's own thread.
struct Started {
    w: battalion_host::fs::Watch,
    id: String,
}

fn watch_start(svc: &Arc<Svc>, path: &str, cors: &[Header]) -> Result<Started, Resp> {
    let max = svc.fs.settings.watch_max;
    if svc.watches.fetch_add(1, Ordering::SeqCst) >= max {
        svc.watches.fetch_sub(1, Ordering::SeqCst);
        return Err(fs_refuse(&FsError::TooManyWatches(max), cors));
    }
    match svc.fs.watch_start(path) {
        Ok(w) => {
            static N: AtomicUsize = AtomicUsize::new(0);
            Ok(Started { w, id: format!("w-{}", N.fetch_add(1, Ordering::Relaxed) + 1) })
        }
        Err(e) => {
            svc.watches.fetch_sub(1, Ordering::SeqCst);
            Err(fs_refuse(&e, cors))
        }
    }
}

/// The SSE stream, written straight to the socket and flushed per event (tiny_http's chunked writer would hold small
/// events back). `Connection: close` ends the body, so no chunking is needed. A failed write (the client went away) is
/// the unwatch: the loop ends and the watch is dropped.
fn stream(svc: &Arc<Svc>, rq: Request, mut s: Started, cors: &[Header]) {
    use std::io::Write;
    let mut out = rq.into_writer();
    let mut head = String::from("HTTP/1.1 200 OK
Content-Type: text/event-stream
Cache-Control: no-store
Connection: close
");
    for h in cors {
        head.push_str(&format!("{}: {}
", h.field, h.value));
    }
    head.push_str(&format!("
event: ready
data: {}

", json!({"watch": s.id})));
    let every = Duration::from_millis(svc.fs.settings.watch_poll_ms.max(100));
    let mut chunk = head;
    while out.write_all(chunk.as_bytes()).and_then(|_| out.flush()).is_ok() {
        std::thread::sleep(every);
        chunk = String::from(": ping

"); // a write per poll: a closed client is noticed
        for mut ev in svc.fs.watch_poll(&mut s.w) {
            ev["watch"] = Value::from(s.id.clone());
            chunk.push_str(&format!("data: {ev}

"));
        }
    }
    svc.watches.fetch_sub(1, Ordering::SeqCst);
}

fn handle(svc: &Arc<Svc>, mut rq: Request) {
    let origin = hdr(&rq, "Origin");
    // A browser page from an origin not on the list gets nothing, not even a refusal it can read.
    let cors: Vec<Header> = match &origin {
        Some(o) if svc.origins.iter().any(|a| a == o) => vec![header("Access-Control-Allow-Origin", o), header("Vary", "Origin")],
        _ => vec![],
    };
    let route = rq.url().split('?').next().unwrap_or("").to_string();
    let resp = if origin.is_some() && cors.is_empty() {
        refuse("origin", "this origin is not allowed (FS_SERVICE_ORIGINS)", &[])
    } else if *rq.method() == Method::Options {
        let mut r = json_resp(204, &Value::Null, &cors);
        r.add_header(header("Access-Control-Allow-Methods", "POST"));
        r.add_header(header("Access-Control-Allow-Headers", "authorization, content-type"));
        r.add_header(header("Access-Control-Max-Age", "600"));
        r
    } else if !hdr(&rq, "Authorization").and_then(|a| a.strip_prefix("Bearer ").map(str::to_string)).is_some_and(|t| same(&t, &svc.token)) {
        refuse("unauthorized", "a valid bearer token is required", &cors)
    } else if *rq.method() != Method::Post {
        refuse("no_route", "only POST /v1/call and POST /v1/watch", &cors)
    } else {
        match (route.as_str(), body(&mut rq, svc.max_body)) {
            (_, Err((code, text))) => refuse(code, &text, &cors),
            ("/v1/call", Ok(b)) => {
                let cmd = b.get("cmd").and_then(Value::as_str).unwrap_or("");
                let args = b.get("args").cloned().unwrap_or(Value::Null);
                if cmd == WATCH || cmd == UNWATCH {
                    refuse("bad_args", "watches are POST /v1/watch (closing the stream is the unwatch)", &cors)
                } else if !COMMANDS.iter().chain(WRITE_COMMANDS).any(|c| *c == cmd) {
                    refuse("bad_args", &format!("'{cmd}' is not a file call"), &cors)
                } else {
                    match svc.fs.call(cmd, &args) {
                        Ok(v) => json_resp(200, &json!({"ok": true, "result": v}), &cors),
                        Err(e) => fs_refuse(&e, &cors),
                    }
                }
            }
            ("/v1/watch", Ok(b)) => {
                let started = match b.get("path") {
                    None | Some(Value::Null) => watch_start(svc, "", &cors),
                    Some(Value::String(p)) => watch_start(svc, p, &cors),
                    Some(_) => Err(refuse("bad_args", "path must be a string", &cors)),
                };
                match started {
                    Ok(st) => {
                        eprintln!("fs-service: POST {route} -> 200 (stream {})", st.id);
                        return stream(svc, rq, st, &cors);
                    }
                    Err(r) => r,
                }
            }
            _ => refuse("no_route", "only POST /v1/call and POST /v1/watch", &cors),
        }
    };
    let status = resp.status_code().0;
    eprintln!("fs-service: {} {route} -> {status}", rq.method());
    let _ = rq.respond(resp);
}

fn main() {
    let (svc, bind, max_conns) = load();
    let server = Server::http(&bind).unwrap_or_else(|e| die(&format!("cannot listen on {bind}: {e}")));
    eprintln!("fs-service: serving {} on {bind} (origins: {})", svc.fs.root().display(), if svc.origins.is_empty() { "none".into() } else { svc.origins.join(", ") });
    let svc = Arc::new(svc);
    let busy = Arc::new(AtomicUsize::new(0));
    for rq in server.incoming_requests() {
        if busy.fetch_add(1, Ordering::SeqCst) >= max_conns {
            busy.fetch_sub(1, Ordering::SeqCst);
            let _ = rq.respond(refuse("busy", "too many requests at once (FS_SERVICE_MAX_CONNS)", &[]));
            continue;
        }
        let (svc, busy) = (svc.clone(), busy.clone());
        std::thread::spawn(move || {
            handle(&svc, rq);
            busy.fetch_sub(1, Ordering::SeqCst);
        });
    }
}
