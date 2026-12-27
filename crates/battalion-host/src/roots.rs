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
//! - PAIR-3: a **peer** root is a paired BattalionOS computer (docs/pairing.md): one per pairing the person made (another
//!   person's pairings are not listed for them), id = the pairing id, label = the name this side gives it. Its calls go over the
//!   pairing's link (`crate::peerlink::Links::call`) and run on the far side as the person who paired there, on their Files. Its
//!   status (`online`, `offline`, `connecting`, `locked`, `unpaired`) comes from the link table in memory, never a probe, and a
//!   call with no link answers `unreachable` at once. `writable` is what the far side's last hello said (its grant is checked
//!   there all the same). A watch is served by the far side; its changes come back over the same socket.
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
    "too_large", "not_empty", "unauthorized", "origin", "busy", "no_route", "unsupported", "unreachable", "cancelled", "permission", "not_available", "timeout", "private",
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
            return Err(RootError::new("unsupported", "there is no recycle bin there; use Delete instead"));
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

/// PAIR-3: what `os_fs_roots` calls a peer root's kind.
pub const PEER_KIND: &str = "peer";

/// PAIR-3: a paired computer as a root (see the module text).
pub struct Peer {
    pub id: String,
    pub label: String,
    links: Arc<crate::peerlink::Links>,
}

impl std::fmt::Debug for Peer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Peer").field("id", &self.id).field("label", &self.label).finish_non_exhaustive()
    }
}

impl Peer {
    pub fn new(id: &str, label: &str, links: Arc<crate::peerlink::Links>) -> Peer {
        Peer { id: id.to_string(), label: label.to_string(), links }
    }

    /// The link's status now (from memory).
    pub fn status(&self) -> crate::peerlink::Status {
        self.links.status(&self.id)
    }

    /// Whether the far side lets this one change its Files (its last hello; true until one is heard, the far side checks).
    pub fn writable(&self) -> bool {
        self.links.remote_write(&self.id).unwrap_or(true)
    }

    /// The refusal of a call made while there is no link, by status (at once, never a wait).
    fn down(&self) -> Option<RootError> {
        use crate::peerlink::Status;
        match self.status() {
            Status::Locked => Some(RootError::new("unreachable", format!("'{}' waits for your keystore: unlock it to connect", self.label))),
            Status::Unpaired => Some(RootError::new("unreachable", format!("'{}' is no longer paired with this computer", self.label))),
            _ if !self.links.is_online(&self.id) => Some(RootError::new("unreachable", format!("'{}' is offline", self.label))),
            _ => None,
        }
    }

    /// The far side's refusal in the page's form: its code when a page knows it, else `io`, with its text.
    fn refusal(e: crate::peerlink::CallError) -> RootError {
        let code = if KNOWN_CODES.contains(&e.code.as_str()) { e.code.as_str() } else { "io" };
        RootError::new(code, e.message)
    }

    /// One file call on the far side (`root` is taken out of `args`: the far side has only its own Files). Watches are
    /// [`Peer::watch`]; `os_fs_trash` is refused as on a remote root (a peer root is delete-only).
    pub fn call(&self, cmd: &str, args: &Value) -> Result<Value, RootError> {
        if cmd == WATCH || cmd == UNWATCH || cmd == ROOTS {
            return Err(RootError::new("bad_args", format!("'{cmd}' is not sent to a paired computer this way")));
        }
        if cmd == TRASH {
            return Err(RootError::new("unsupported", "there is no recycle bin there; use Delete instead"));
        }
        if let Some(e) = self.down() {
            return Err(e);
        }
        let mut a = without_root(args);
        if let Some(o) = a.as_object_mut() {
            o.remove("toRoot");
            o.remove("job");
        }
        self.links.call(&self.id, cmd, a).map_err(Peer::refusal)
    }

    /// Open a watch of `path` on the far side; each change comes to `on_change` as `{path, change}` until the returned
    /// [`PeerWatch`] is dropped or the link closes.
    pub fn watch(&self, path: &str, on_change: impl Fn(Value) + Send + Sync + 'static) -> Result<PeerWatch, RootError> {
        if let Some(e) = self.down() {
            return Err(e);
        }
        let v = self.links.call(&self.id, WATCH, json!({"path": path})).map_err(Peer::refusal)?;
        let far = v.get("watch").and_then(Value::as_str).ok_or_else(|| RootError::new("io", format!("'{}' gave a watch without an id", self.label)))?.to_string();
        match self.links.subscribe(&self.id, &far, Arc::new(on_change)) {
            Some(generation) => Ok(PeerWatch { links: self.links.clone(), id: self.id.clone(), far, generation }),
            None => Err(RootError::new("unreachable", format!("'{}' went offline", self.label))),
        }
    }
}

/// PAIR-3: an open watch on a paired computer; dropping it stops handing changes on and tells the far side to unwatch.
pub struct PeerWatch {
    links: Arc<crate::peerlink::Links>,
    id: String,
    far: String,
    generation: u64,
}

impl Drop for PeerWatch {
    fn drop(&mut self) {
        if self.links.unsubscribe(&self.id, &self.far, self.generation) {
            self.links.send_only(&self.id, UNWATCH, json!({"watch": self.far}));
        }
    }
}

/// Where a call goes.
pub enum Target<'a> {
    Local,
    Remote(&'a Remote),
    /// PAIR-3: a paired computer.
    Peer(&'a Peer),
}

impl<'a> Target<'a> {
    /// The root as one end of a cross-root copy (`None`: the local root, which the caller opens).
    pub fn end(&self) -> Option<&'a dyn crate::xfer::End> {
        match *self {
            Target::Local => None,
            Target::Remote(r) => Some(r as &dyn crate::xfer::End),
            Target::Peer(p) => Some(p as &dyn crate::xfer::End),
        }
    }
}

/// The roots of this OS: `local`, then the good entries of `fs.roots`, in their order.
#[derive(Debug, Default)]
pub struct Roots {
    pub remotes: Vec<Remote>,
    /// PAIR-3: the person's paired computers ([`Roots::with_peers`]).
    pub peers: Vec<Peer>,
    /// Entries that were refused (bad id, a non-loopback url, a repeated id...), with the reason. Never shown to a page.
    pub refused: Vec<String>,
}

impl Roots {
    pub fn load<P: OsPaths + ?Sized>(paths: &P) -> Roots {
        #[derive(Deserialize, Default)]
        struct Fs {
            #[serde(default)]
            roots: Vec<Value>,
        }
        let file = paths.os_json();
        let list = battalion_app_api::settings::section_for::<Fs>(&file, paths.user_json().as_deref(), "fs").roots;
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

    /// PAIR-3: add person `uid`'s paired computers (only theirs) as peer roots, after the remote ones. A pairing whose id a
    /// remote root already uses is left out (and listed in `refused`).
    pub fn with_peers(mut self, peers: &crate::peers::Peers, links: &Arc<crate::peerlink::Links>, uid: &str) -> Roots {
        for p in peers.list(uid) {
            if !valid_id(&p.id) || p.id == LOCAL || self.remotes.iter().any(|r| r.id == p.id) {
                self.refused.push(format!("paired computer '{}' has an id another root uses", p.name));
                continue;
            }
            self.peers.push(Peer::new(&p.id, &p.name, links.clone()));
        }
        self
    }

    /// `os_fs_roots`: `[{id, label, kind, writable, trash}]`, local first; PAIR-3: peer roots last, with `status`. No url and no
    /// token.
    pub fn list(&self) -> Value {
        let mut v = vec![json!({"id": LOCAL, "label": LOCAL_LABEL, "kind": "local", "writable": true, "trash": cfg!(windows)})];
        v.extend(self.remotes.iter().map(|r| json!({"id": r.id, "label": r.label, "kind": "remote", "writable": true, "trash": false})));
        v.extend(self.peers.iter().map(|p| json!({"id": p.id, "label": p.label, "kind": PEER_KIND, "writable": p.writable(), "trash": false, "status": p.status()})));
        Value::Array(v)
    }

    /// PAIR-3: the peer root `id`, if the person has one.
    pub fn peer(&self, id: &str) -> Option<&Peer> {
        self.peers.iter().find(|p| p.id == id)
    }

    /// The root `args.root` names: missing, `null` or `"local"` is the local root; an unknown id is `no_root`.
    pub fn target(&self, args: &Value) -> Result<Target<'_>, RootError> {
        match args.get("root") {
            None | Some(Value::Null) => Ok(Target::Local),
            Some(Value::String(s)) if s == LOCAL => Ok(Target::Local),
            Some(Value::String(s)) => self.remotes.iter().find(|r| r.id == *s).map(Target::Remote).or_else(|| self.peer(s).map(Target::Peer)).ok_or_else(|| RootError::new("no_root", format!("no root '{}'", if valid_id(s) { s.as_str() } else { "?" }))),
            Some(_) => Err(RootError::new("bad_args", "root must be a string")),
        }
    }
}
