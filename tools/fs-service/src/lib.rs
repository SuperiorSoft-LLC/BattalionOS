// SPDX-License-Identifier: MPL-2.0
//! FS-REMOTE-1: one root folder served over HTTP with the os_fs_* calls of `battalion-fs`.
//!
//! The path rules, limits, result shapes and error codes are NOT re-implemented: every call goes to
//! `battalion_fs::Fs::call`, the same code the desktop shell runs for a page in a frame. This crate only adds the
//! transport: a bearer token, an origin allow-list (CORS), a body cap and a connection cap, plus two things a root on
//! another machine needs: `stat.display` is root-relative (never the server's real path), and `os_fs_trash` is refused
//! with `unsupported` (a remote root is delete-only).
//!
//! API (docs/plans/FS-REMOTE-PLAN.md, section 1):
//!   POST /v1/call   {"cmd": "os_fs_list", "args": {...}} -> 200 {"ok": true, "result": ...}
//!                                                        | 4xx/5xx {"ok": false, "error": "<text> [<code>]", "code": "<code>"}
//!   POST /v1/watch  {"path": "..."} -> text/event-stream: `event: ready` {watch}, then `data:` {watch, path, change} per change.
//!                   Closing the stream is os_fs_unwatch.
//! Every request needs `Authorization: Bearer <token>`. There is no anonymous route (a CORS preflight carries no data).

use battalion_fs::{Fs, FsError, Settings, Watch, COMMANDS, STAT, TRASH, UNWATCH, WATCH, WRITE_COMMANDS};
use serde_json::{json, Value};
use std::io::{self, Read};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

/// The shortest token the service accepts.
pub const MIN_TOKEN_CHARS: usize = 32;
/// The JSON around a base64 body that the body cap allows on top of `writeMaxBytes`.
pub const BODY_SLACK_BYTES: u64 = 64 * 1024;
/// The default for `FS_SERVICE_MAX_CONNS`.
pub const DEFAULT_MAX_CONNS: usize = 32;
/// The default for `FS_SERVICE_LABEL`: the first segment of `stat.display`.
pub const DEFAULT_LABEL: &str = "remote";

/// Everything the service runs with. [`Config::from_env`] reads it from the environment; tests build it directly.
#[derive(Clone)]
pub struct Config {
    pub root: PathBuf,
    /// What `stat.display` starts with instead of the server path.
    pub label: String,
    pub token: String,
    pub origins: Vec<String>,
    pub settings: Settings,
    pub bind: String,
    pub max_conns: usize,
}

impl std::fmt::Debug for Config {
    // The token is never printed, not even by a Debug of the config.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config").field("root", &self.root).field("label", &self.label).field("origins", &self.origins).field("bind", &self.bind).field("max_conns", &self.max_conns).finish_non_exhaustive()
    }
}

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// A token is good when it is long enough and has no space or control character.
pub fn check_token(token: &str) -> Result<(), String> {
    if token.chars().count() < MIN_TOKEN_CHARS || token.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!("the token must be at least {MIN_TOKEN_CHARS} characters with no spaces"));
    }
    Ok(())
}

impl Config {
    /// Environment:
    ///   FS_SERVICE_ROOT        the served folder (default /data)
    ///   FS_SERVICE_LABEL       the root's name in `stat.display` (default "remote")
    ///   FS_SERVICE_BIND        listen address (default 127.0.0.1:8080; the image sets 0.0.0.0:8080 INSIDE the container and
    ///                          the compose file publishes it on 127.0.0.1 only)
    ///   FS_SERVICE_TOKEN_FILE  a file holding the token (preferred), or FS_SERVICE_TOKEN; at least 32 characters; required
    ///   FS_SERVICE_ORIGINS     comma list of browser origins allowed by CORS (default: none, so no browser page may call it)
    ///   FS_SERVICE_SETTINGS    JSON of the `fs` settings of os.json (readMaxBytes, writeMaxBytes, listMax, watchMax, ...);
    ///                          `private`: folders to hide (default: none)
    ///   FS_SERVICE_MAX_CONNS   the most requests handled at once, open watch streams included (default 32)
    pub fn from_env() -> Result<Config, String> {
        let token = match (env("FS_SERVICE_TOKEN_FILE"), env("FS_SERVICE_TOKEN")) {
            (Some(f), _) => std::fs::read_to_string(&f).map_err(|_| "FS_SERVICE_TOKEN_FILE cannot be read".to_string())?.trim().to_string(),
            (None, Some(t)) => t,
            (None, None) => return Err("no token: set FS_SERVICE_TOKEN_FILE (or FS_SERVICE_TOKEN); there is no anonymous access".into()),
        };
        check_token(&token)?;
        let settings = settings_from(env("FS_SERVICE_SETTINGS").as_deref())?;
        let max_conns = match env("FS_SERVICE_MAX_CONNS") {
            Some(n) => n.parse().ok().filter(|n| *n > 0).ok_or("FS_SERVICE_MAX_CONNS must be a whole number above 0")?,
            None => DEFAULT_MAX_CONNS,
        };
        Ok(Config {
            root: PathBuf::from(env("FS_SERVICE_ROOT").unwrap_or_else(|| "/data".into())),
            label: env("FS_SERVICE_LABEL").unwrap_or_else(|| DEFAULT_LABEL.into()),
            token,
            origins: env("FS_SERVICE_ORIGINS").map(|o| parse_origins(&o)).unwrap_or_default(),
            settings,
            bind: env("FS_SERVICE_BIND").unwrap_or_else(|| "127.0.0.1:8080".into()),
            max_conns,
        })
    }
}

/// `FS_SERVICE_SETTINGS`. FS-PRIVATE-1: the OS's default `private` folders are places in BattalionOS Files; a served folder hides
/// only what its own settings name.
pub fn settings_from(json: Option<&str>) -> Result<Settings, String> {
    let bad = |e: serde_json::Error| format!("FS_SERVICE_SETTINGS is not valid: {e}");
    let given: Value = json.map_or(Ok(json!({})), serde_json::from_str).map_err(bad)?;
    let named = given.get("private").is_some();
    let mut s: Settings = serde_json::from_value(given).map_err(bad)?;
    if !named {
        s.private.clear();
    }
    s.private = s.private.iter().map(|p| battalion_fs::private::clean(p, s.max_path_chars).map_err(|e| format!("FS_SERVICE_SETTINGS private '{p}': {e}"))).collect::<Result<_, _>>()?;
    Ok(s)
}

/// `a, b/` -> `["a", "b"]`: an origin never has a trailing slash.
pub fn parse_origins(s: &str) -> Vec<String> {
    s.split(',').map(|s| s.trim().trim_end_matches('/').to_string()).filter(|s| !s.is_empty()).collect()
}

/// The running service's state, shared by the request threads.
pub struct Svc {
    fs: Fs,
    label: String,
    token: String,
    origins: Vec<String>,
    max_body: u64,
    max_conns: usize,
    watches: AtomicUsize,
    busy: AtomicUsize,
    next_watch: AtomicUsize,
}

impl Svc {
    pub fn new(cfg: &Config) -> Result<Svc, String> {
        check_token(&cfg.token)?;
        let fs = Fs::with_root(&cfg.root, None, cfg.settings.clone()).map_err(|e| e.to_string())?;
        // A base64 body is 4/3 of the bytes, plus the JSON around it.
        let max_body = fs.settings.write_max_bytes.div_ceil(3) * 4 + BODY_SLACK_BYTES;
        let label = cfg.label.trim().trim_matches('/').to_string();
        Ok(Svc {
            fs,
            label: if label.is_empty() { DEFAULT_LABEL.into() } else { label },
            token: cfg.token.clone(),
            origins: cfg.origins.clone(),
            max_body,
            max_conns: cfg.max_conns.max(1),
            watches: AtomicUsize::new(0),
            busy: AtomicUsize::new(0),
            next_watch: AtomicUsize::new(0),
        })
    }

    /// The largest request body accepted (bytes).
    pub fn max_body(&self) -> u64 {
        self.max_body
    }

    /// `stat.display` for `rel`: `<label>/<rel>`, never the server's real path.
    pub fn display(&self, rel: &str) -> String {
        if rel.is_empty() {
            self.label.clone()
        } else {
            format!("{}/{rel}", self.label)
        }
    }
}

/// Constant time in the longer length: every byte is looked at, a length difference is folded in, no early exit.
pub fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut d = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        d |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    d == 0
}

fn hdr(rq: &Request, name: &str) -> Option<String> {
    rq.headers().iter().find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name)).map(|h| h.value.as_str().to_string())
}

fn header(k: &str, v: &str) -> Header {
    Header::from_bytes(k.as_bytes(), v.as_bytes()).expect("a fixed ASCII header")
}

/// The HTTP status of a refusal code (docs/plans/FS-REMOTE-PLAN.md, 1.1).
pub fn status_of(code: &str) -> u16 {
    match code {
        "bad_path" | "bad_args" | "not_text" => 400,
        "unauthorized" => 401,
        "leaves_root" | "private" | "origin" => 403,
        "not_found" | "no_such_watch" | "no_route" => 404,
        "not_a_folder" | "not_a_file" | "exists" | "not_empty" | "is_root" => 409,
        "too_large" => 413,
        "too_many_watches" | "busy" => 429,
        "unsupported" => 501,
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

/// One `/v1/call`: the OS's call, with the two remote-root rules on top.
fn call(svc: &Svc, cmd: &str, args: &Value) -> Result<Value, (String, String)> {
    let fs_err = |e: FsError| (e.code().to_string(), e.to_string());
    if cmd == WATCH || cmd == UNWATCH {
        return Err(("bad_args".into(), "watches are POST /v1/watch (closing the stream is the unwatch)".into()));
    }
    if !COMMANDS.iter().chain(WRITE_COMMANDS).any(|c| *c == cmd) {
        return Err(("bad_args".into(), format!("'{cmd}' is not a file call")));
    }
    if cmd == TRASH {
        // Delete-only on a remote root (owner default, FS-REMOTE-1): no recycle bin here, and none is faked.
        return Err(("unsupported".into(), "there is no recycle bin there; use Delete instead".into()));
    }
    let mut v = svc.fs.call(cmd, args).map_err(fs_err)?;
    if cmd == STAT {
        // The server's real path (/data/...) never leaves the service.
        let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
        v["display"] = Value::from(svc.display(rel));
    }
    Ok(v)
}

/// A watch that passed its checks: streamed by [`stream`] on the request's own thread.
struct Started {
    w: Watch,
    id: String,
}

fn watch_start(svc: &Svc, path: &str) -> Result<Started, FsError> {
    let max = svc.fs.settings.watch_max;
    if svc.watches.fetch_add(1, Ordering::SeqCst) >= max {
        svc.watches.fetch_sub(1, Ordering::SeqCst);
        return Err(FsError::TooManyWatches(max));
    }
    match svc.fs.watch_start(path) {
        Ok(w) => Ok(Started { w, id: format!("w-{}", svc.next_watch.fetch_add(1, Ordering::Relaxed) + 1) }),
        Err(e) => {
            svc.watches.fetch_sub(1, Ordering::SeqCst);
            Err(e)
        }
    }
}

/// The SSE stream, written straight to the socket and flushed per event (tiny_http's chunked writer would hold small
/// events back). `Connection: close` ends the body, so no chunking is needed. A failed write (the client went away) is
/// the unwatch: the loop ends and the watch is dropped.
fn stream(svc: &Svc, rq: Request, mut s: Started, cors: &[Header]) {
    use std::io::Write;
    let mut out = rq.into_writer();
    let mut chunk = String::from("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\n");
    for h in cors {
        chunk.push_str(&format!("{}: {}\r\n", h.field, h.value));
    }
    chunk.push_str(&format!("\r\nevent: ready\ndata: {}\n\n", json!({"watch": s.id})));
    let every = Duration::from_millis(svc.fs.settings.watch_poll_ms.max(1));
    while out.write_all(chunk.as_bytes()).and_then(|_| out.flush()).is_ok() {
        std::thread::sleep(every);
        chunk = String::from(": ping\n\n"); // a write per poll: a closed client is noticed
        for mut ev in svc.fs.watch_poll(&mut s.w) {
            ev["watch"] = Value::from(s.id.clone());
            chunk.push_str(&format!("data: {ev}\n\n"));
        }
    }
    svc.watches.fetch_sub(1, Ordering::SeqCst);
}

/// One request, start to end (a watch stream included).
pub fn handle(svc: &Svc, mut rq: Request) {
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
    } else if *rq.method() != Method::Post || (route != "/v1/call" && route != "/v1/watch") {
        refuse("no_route", "only POST /v1/call and POST /v1/watch", &cors)
    } else {
        match (route.as_str(), body(&mut rq, svc.max_body)) {
            (_, Err((code, text))) => refuse(code, &text, &cors),
            ("/v1/call", Ok(b)) => {
                let cmd = b.get("cmd").and_then(Value::as_str).unwrap_or("");
                let args = b.get("args").cloned().unwrap_or(Value::Null);
                match call(svc, cmd, &args) {
                    Ok(v) => json_resp(200, &json!({"ok": true, "result": v}), &cors),
                    Err((code, text)) => refuse(&code, &text, &cors),
                }
            }
            (_, Ok(b)) => {
                let started = match b.get("path") {
                    None | Some(Value::Null) => watch_start(svc, "").map_err(|e| fs_refuse(&e, &cors)),
                    Some(Value::String(p)) => watch_start(svc, p).map_err(|e| fs_refuse(&e, &cors)),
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
        }
    };
    // The log line names the method, route and status only: never a header (the token) or a body.
    eprintln!("fs-service: {} {route} -> {}", rq.method(), resp.status_code().0);
    let _ = rq.respond(resp);
}

/// Answer requests from `server` until it is closed, at most `max_conns` at once (each on its own thread).
pub fn serve(server: Arc<Server>, svc: Arc<Svc>) {
    for rq in server.incoming_requests() {
        if svc.busy.fetch_add(1, Ordering::SeqCst) >= svc.max_conns {
            svc.busy.fetch_sub(1, Ordering::SeqCst);
            let _ = rq.respond(refuse("busy", "too many requests at once (FS_SERVICE_MAX_CONNS)", &[]));
            continue;
        }
        let svc = svc.clone();
        std::thread::spawn(move || {
            handle(&svc, rq);
            svc.busy.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

/// Bind `cfg.bind` and serve on a background thread: the bound address and the server (drop all clones and call
/// `unblock` to stop it). Used by `main` and by the tests (bind `127.0.0.1:0`).
pub fn start(cfg: &Config) -> Result<(SocketAddr, Arc<Server>), String> {
    let svc = Arc::new(Svc::new(cfg)?);
    let server = Arc::new(Server::http(&cfg.bind).map_err(|e| format!("cannot listen on {}: {e}", cfg.bind))?);
    let addr = server.server_addr().to_ip().ok_or("the service did not bind an IP address")?;
    eprintln!("fs-service: serving {} as '{}' on {addr} (origins: {})", cfg.root.display(), svc.label, if cfg.origins.is_empty() { "none".into() } else { cfg.origins.join(", ") });
    let s = server.clone();
    std::thread::spawn(move || serve(s, svc));
    Ok((addr, server))
}
