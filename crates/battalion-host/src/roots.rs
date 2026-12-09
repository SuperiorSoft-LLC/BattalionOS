// SPDX-License-Identifier: MPL-2.0
//! FS-REMOTE-2: the file roots a page may name. `local` is the OS root (`fs.root`, [`crate::fs::Fs`]), unchanged. A remote
//! root is a `bos-fs-service` (tools/fs-service) the OS calls over HTTP; it is configured in `os.json`:
//!
//! ```json
//! {"fs": {"roots": [{"id": "nas", "label": "Home NAS", "url": "http://127.0.0.1:47310", "tokenFile": "secrets/nas.token"}]}}
//! ```
//!
//! - Every `os_fs_*` call takes an optional `root`. Missing, `null` or `"local"` is the local root: the call is exactly what it
//!   was before roots existed. Any other id names a remote root here, or is refused with `no_root`.
//! - The token is read from `tokenFile` (relative = beside `os.json`) by the host at each call. It is never put in an answer, an
//!   error or an event: a page sees only the root id. Error text from the service is scrubbed of it all the same.
//! - Only `http://127.0.0.1:<port>` or `http://[::1]:<port>` for now. Any other url is refused (off loopback, TLS, is a later
//!   owner call: docs/plans/FS-REMOTE-PLAN.md, FS-REMOTE-6).
//! - A refusal from the service keeps its `<text> [<code>]` form, so the page gets the same typed error as from the local root.
//!   A service that cannot be reached is `unreachable`.
//! - A remote watch is one `POST /v1/watch` stream (SSE); each `data:` event is handed on as the same frame event, with `root`.
//!
//! Knows no app and no root by name; `local` is the reserved id of the OS root.

use crate::fs::{OsPaths, ROOTS, TRASH, UNWATCH, WATCH};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// The reserved id of the OS's own root.
pub const LOCAL: &str = "local";
/// What `os_fs_roots` calls the local root.
pub const LOCAL_LABEL: &str = "This device";
/// The longest root id.
pub const MAX_ID_CHARS: usize = 32;
/// The default of a remote root's `timeoutMs`: how long one call may take.
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;

/// The error codes a service refusal may carry and that a page knows (`FsErrorCode` in fs.schema.json). Any other is `io`.
pub const KNOWN_CODES: &[&str] = &[
    "no_root", "bad_path", "leaves_root", "not_found", "not_a_folder", "not_a_file", "not_text", "too_many_watches", "no_such_watch", "bad_args", "io", "is_root", "exists",
    "too_large", "not_empty", "unauthorized", "origin", "busy", "no_route", "unsupported", "unreachable", "cancelled", "permission", "not_available", "timeout",
];

/// One entry of `os.json` `fs.roots`.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteConfig {
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    pub url: String,
    pub token_file: String,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

impl std::fmt::Debug for RemoteConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteConfig").field("id", &self.id).field("label", &self.label).field("url", &self.url).finish_non_exhaustive()
    }
}

/// A refusal in the page's form: the text and the code (`{text} [{code}]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootError {
    pub code: String,
    pub text: String,
}

impl RootError {
    pub fn new(code: &str, text: impl Into<String>) -> RootError {
        RootError { code: code.to_string(), text: text.into() }
    }
}

impl std::fmt::Display for RootError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} [{}]", self.text, self.code)
    }
}
impl std::error::Error for RootError {}

/// A root id: `^[a-z0-9][a-z0-9-]{0,31}$`.
pub fn valid_id(id: &str) -> bool {
    let b = id.as_bytes();
    !b.is_empty() && b.len() <= MAX_ID_CHARS && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit()) && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

/// The base url of a remote root, or why it is refused: `http://127.0.0.1:<port>` or `http://[::1]:<port>`, nothing else
/// (no other host, no `https` yet, no user info, no path, query or fragment).
pub fn check_url(url: &str) -> Result<String, RootError> {
    let refuse = || RootError::new("bad_args", "a remote root url must be http://127.0.0.1:<port> (off-loopback roots are not allowed yet)");
    let rest = url.trim().strip_prefix("http://").ok_or_else(refuse)?;
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let port = rest.strip_prefix("127.0.0.1:").or_else(|| rest.strip_prefix("[::1]:")).ok_or_else(refuse)?;
    match port.parse::<u16>() {
        Ok(p) if p > 0 && port.bytes().all(|c| c.is_ascii_digit()) => Ok(format!("http://{}", rest)),
        _ => Err(refuse()),
    }
}

/// A configured remote root.
pub struct Remote {
    pub id: String,
    pub label: String,
    base: String,
    token_file: PathBuf,
    timeout: Duration,
}

impl std::fmt::Debug for Remote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Remote").field("id", &self.id).field("label", &self.label).field("base", &self.base).finish_non_exhaustive()
    }
}

impl Remote {
    /// Check one `fs.roots` entry; `dir` is the folder of `os.json` (a relative `tokenFile` is under it).
    pub fn new(cfg: &RemoteConfig, dir: &Path) -> Result<Remote, RootError> {
        if !valid_id(&cfg.id) || cfg.id == LOCAL {
            return Err(RootError::new("bad_args", format!("'{}' is not a root id (a-z, 0-9 and '-', at most {MAX_ID_CHARS}; 'local' is the OS root)", cfg.id)));
        }
        let base = check_url(&cfg.url)?;
        if cfg.token_file.trim().is_empty() {
            return Err(RootError::new("bad_args", format!("root '{}' has no tokenFile", cfg.id)));
        }
        let label = cfg.label.as_deref().map(str::trim).filter(|l| !l.is_empty()).unwrap_or(&cfg.id).to_string();
        Ok(Remote { id: cfg.id.clone(), label, base, token_file: dir.join(cfg.token_file.trim()), timeout: Duration::from_millis(cfg.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS).max(1)) })
    }

    /// The token, read now (a changed file is used at the next call). Its absence is `unauthorized`, never the file's path.
    fn token(&self) -> Result<String, RootError> {
        std::fs::read_to_string(&self.token_file)
            .ok()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .ok_or_else(|| RootError::new("unauthorized", format!("the token of root '{}' cannot be read", self.id)))
    }

    /// The text a page may see: the token is never in it.
    fn scrub(text: &str, token: &str) -> String {
        if token.is_empty() {
            text.to_string()
        } else {
            text.replace(token, "***")
        }
    }

    /// A service answer that is not a 200: its own `<text> [<code>]` when the code is known, else `io`.
    fn refusal(&self, status: u16, resp: ureq::Response, token: &str) -> RootError {
        let v: Value = resp.into_string().ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
        let code = v.get("code").and_then(Value::as_str).unwrap_or("");
        let error = v.get("error").and_then(Value::as_str).unwrap_or("");
        let suffix = format!(" [{code}]");
        match (KNOWN_CODES.contains(&code), error.strip_suffix(&suffix)) {
            (true, Some(text)) => RootError::new(code, Self::scrub(text, token)),
            _ => RootError::new("io", format!("root '{}' answered HTTP {status}", self.id)),
        }
    }

    fn post(&self, route: &str, body: &Value, read_timeout: Option<Duration>) -> Result<(ureq::Response, String), RootError> {
        let token = self.token()?;
        let mut agent = crate::tls::agent_builder().timeout_connect(self.timeout).redirects(0);
        if let Some(t) = read_timeout {
            agent = agent.timeout_read(t);
        }
        let r = agent.build().post(&format!("{}{route}", self.base)).set("Authorization", &format!("Bearer {token}")).set("Content-Type", "application/json").send_string(&body.to_string());
        match r {
            Ok(resp) => Ok((resp, token)),
            Err(ureq::Error::Status(status, resp)) => Err(self.refusal(status, resp, &token)),
            Err(ureq::Error::Transport(_)) => Err(RootError::new("unreachable", format!("root '{}' cannot be reached", self.id))),
        }
    }

    /// One file call on this root (`root` is taken out of `args`). Watches are [`Remote::watch`]; `os_fs_trash` is refused
    /// here as by the service (a remote root is delete-only).
    pub fn call(&self, cmd: &str, args: &Value) -> Result<Value, RootError> {
        if cmd == WATCH || cmd == UNWATCH || cmd == ROOTS {
            return Err(RootError::new("bad_args", format!("'{cmd}' is not sent to a remote root")));
        }
        if cmd == TRASH {
            return Err(RootError::new("unsupported", "this root has no trash; remove it with os_fs_delete"));
        }
        let (resp, token) = self.post("/v1/call", &json!({"cmd": cmd, "args": without_root(args)}), Some(self.timeout))?;
        let v: Value = resp.into_string().ok().and_then(|s| serde_json::from_str(&s).ok()).ok_or_else(|| RootError::new("io", format!("root '{}' gave an answer that is not JSON", self.id)))?;
        if v.get("ok") != Some(&Value::Bool(true)) {
            return Err(RootError::new("io", format!("root '{}' gave an answer without ok", self.id)));
        }
        let out = v.get("result").cloned().unwrap_or(Value::Null);
        // The service never echoes the token; this makes sure no answer can carry it to a page.
        if out.to_string().contains(&token) {
            return Err(RootError::new("io", format!("root '{}' gave an answer that was withheld", self.id)));
        }
        Ok(out)
    }

    /// Open a watch of `path` on this root: waits for the stream's `ready`, then hands each change to `on_change` as
    /// `{path, change}` on a thread of its own until the returned [`RemoteWatch`] is dropped or the stream ends.
    pub fn watch(&self, path: &str, on_change: impl Fn(Value) + Send + 'static) -> Result<RemoteWatch, RootError> {
        // No read timeout: the service pings every poll, and a closed stream ends the read.
        let (resp, _token) = self.post("/v1/watch", &json!({"path": path}), None)?;
        let mut lines = BufReader::new(resp.into_reader()).lines();
        let mut event = String::new();
        loop {
            match lines.next() {
                Some(Ok(l)) if l.starts_with("event:") => event = l["event:".len()..].trim().to_string(),
                Some(Ok(l)) if l.starts_with("data:") && event == "ready" => break,
                Some(Ok(_)) => {}
                _ => return Err(RootError::new("unreachable", format!("root '{}' closed the watch", self.id))),
            }
        }
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        std::thread::spawn(move || {
            for l in lines {
                let Ok(l) = l else { break };
                if s.load(Ordering::SeqCst) {
                    break; // dropping the reader closes the stream: the service's unwatch
                }
                if let Some(d) = l.strip_prefix("data:") {
                    if let Ok(v) = serde_json::from_str::<Value>(d.trim()) {
                        on_change(json!({"path": v.get("path").cloned().unwrap_or(Value::Null), "change": v.get("change").cloned().unwrap_or(Value::Null)}));
                    }
                }
            }
        });
        Ok(RemoteWatch { stop })
    }
}

/// An open remote watch; dropping it ends the stream (within one poll of the service).
pub struct RemoteWatch {
    stop: Arc<AtomicBool>,
}

impl Drop for RemoteWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// `args` without its `root` key (a remote root does not know its own id).
pub fn without_root(args: &Value) -> Value {
    let mut a = args.clone();
    if let Some(o) = a.as_object_mut() {
        o.remove("root");
    }
    a
}

/// CAL-SYNC-1: a root served by a device this OS is linked with (a paired PC: `kind` `pc`). The host adds them
/// ([`Roots::with_linked`]) and makes their calls; this module only lists and names them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Linked {
    /// The root id a page names (`pc-<deviceId>`).
    pub id: String,
    pub label: String,
    /// What `os_fs_roots` calls its kind (`pc`).
    pub kind: String,
    /// The linked device's own id, for the host's call.
    pub device: String,
}

/// Where a call goes.
pub enum Target<'a> {
    Local,
    Remote(&'a Remote),
    /// CAL-SYNC-1: a linked device's root; the host makes the call over its link.
    Linked(&'a Linked),
}

/// The roots of this OS: `local`, then the good entries of `fs.roots`, in their order.
#[derive(Debug, Default)]
pub struct Roots {
    pub remotes: Vec<Remote>,
    /// Entries that were refused (bad id, a non-loopback url, a repeated id...), with the reason. Never shown to a page.
    pub refused: Vec<String>,
    /// CAL-SYNC-1: the linked devices' roots, after the configured ones.
    pub linked: Vec<Linked>,
}

impl Roots {
    pub fn load<P: OsPaths + ?Sized>(paths: &P) -> Roots {
        #[derive(Deserialize, Default)]
        struct Fs {
            #[serde(default)]
            roots: Vec<Value>,
        }
        let file = paths.os_json();
        let list = battalion_app_api::settings::section::<Fs>(&file, "fs").roots;
        Roots::from_config(&list, file.parent().unwrap_or(Path::new(".")))
    }

    /// The roots of `fs.roots` entries `list`; `dir` is the folder relative token files are under.
    pub fn from_config(list: &[Value], dir: &Path) -> Roots {
        let mut out = Roots::default();
        for v in list {
            let r = serde_json::from_value::<RemoteConfig>(v.clone()).map_err(|e| RootError::new("bad_args", format!("a root entry is not valid: {e}"))).and_then(|c| Remote::new(&c, dir));
            match r {
                Ok(r) if out.remotes.iter().any(|o| o.id == r.id) => out.refused.push(format!("root '{}' is listed twice", r.id)),
                Ok(r) => out.remotes.push(r),
                Err(e) => out.refused.push(e.to_string()),
            }
        }
        out
    }

    /// CAL-SYNC-1: these roots plus the linked devices' (`linked`). One with a bad id, `local`, or an id already listed is left out.
    pub fn with_linked(mut self, linked: Vec<Linked>) -> Roots {
        for l in linked {
            if !valid_id(&l.id) || l.id == LOCAL || self.remotes.iter().any(|r| r.id == l.id) || self.linked.iter().any(|o| o.id == l.id) {
                self.refused.push(format!("linked root '{}' left out", l.id));
                continue;
            }
            self.linked.push(l);
        }
        self
    }

    /// `os_fs_roots`: `[{id, label, kind, writable, trash}]`, local first. No url and no token. A linked root's trash is the
    /// linked device's own (`trash` unknown here: `false`, so a page deletes with `os_fs_trash` and falls back on its answer).
    pub fn list(&self) -> Value {
        let mut v = vec![json!({"id": LOCAL, "label": LOCAL_LABEL, "kind": "local", "writable": true, "trash": cfg!(windows)})];
        v.extend(self.remotes.iter().map(|r| json!({"id": r.id, "label": r.label, "kind": "remote", "writable": true, "trash": false})));
        v.extend(self.linked.iter().map(|l| json!({"id": l.id, "label": l.label, "kind": l.kind, "writable": true, "trash": false})));
        Value::Array(v)
    }

    /// The root `args.root` names: missing, `null` or `"local"` is the local root; an unknown id is `no_root`.
    pub fn target(&self, args: &Value) -> Result<Target<'_>, RootError> {
        match args.get("root") {
            None | Some(Value::Null) => Ok(Target::Local),
            Some(Value::String(s)) if s == LOCAL => Ok(Target::Local),
            Some(Value::String(s)) => self
                .remotes
                .iter()
                .find(|r| r.id == *s)
                .map(Target::Remote)
                .or_else(|| self.linked.iter().find(|l| l.id == *s).map(Target::Linked))
                .ok_or_else(|| RootError::new("no_root", format!("no root '{}'", if valid_id(s) { s.as_str() } else { "?" }))),
            Some(_) => Err(RootError::new("bad_args", "root must be a string")),
        }
    }
}
