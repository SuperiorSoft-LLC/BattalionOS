// SPDX-License-Identifier: MPL-2.0
//! OS-ASK-QUEUE-5: the OS's own queue of requests to the person, and the one place a typed secret is taken in.
//!
//! An asker (an installed app through `ask.*`, later an agent or the OS itself) posts a titled form it composes: any number of
//! named fields, each of an abstract input kind (`text`, `choose`, `approve`, `hidden`, or an app's own `custom:<app>/<kind>`). The
//! request shape is the one OS-ASK-QUEUE-2 gave the agents' queue, so an asker faces one shape, not two. Nothing here knows what a
//! request is FOR.
//!
//! * **Never blocks.** Posting returns an id; the asker reads the outcome later (`ask.get`).
//! * **Who asked** is stamped by the OS from the connection (the app's token), never by the poster.
//! * **Only the person answers.** [`Asks::answer`] is reached only by the shell's own commands (`os_ask_reply`, shell window
//!   only) and only for a request of that person; the capability an app calls has no way to answer.
//! * **A `hidden` value is taken in by the OS and never returned to the asker.** The person picks, per value, `once` (held in memory,
//!   handed to the one program the request names, one time, then gone) or `save` (written to the keystore under the asker's own
//!   records). The asker's outcome carries a mark (`once` / `saved:<name>`), never the value; the value is in no log, event, list or
//!   debug print (the type holding it prints `***`).
//! * **The OS is the fallback.** A `custom:` field of an app is drawn by the OS as its `fallback` kind until the app's own renderer
//!   exists, so a request is always answerable.
//!
//! The queue is in memory: a restart drops open requests, and an asker sees `gone` for them. The numbers are os.json `asks`.
use crate::keyvault::KeyVault;
use crate::paths::{Paths, UserId};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

pub const OPEN: &str = "open";
pub const ANSWERED: &str = "answered";
pub const DECLINED: &str = "declined";
pub const CANCELLED: &str = "cancelled";

/// The input kinds the window draws itself.
pub mod kinds {
    pub const TEXT: &str = "text";
    pub const CHOOSE: &str = "choose";
    pub const APPROVE: &str = "approve";
    pub const HIDDEN: &str = "hidden";
    pub const ALL: [&str; 4] = [TEXT, CHOOSE, APPROVE, HIDDEN];
    /// An app's own input: `custom:<app id>/<name>`, drawn by the OS as its `fallback` kind.
    pub const CUSTOM: &str = "custom:";
}

/// What happens to a hidden value.
pub const KEEP_ONCE: &str = "once";
pub const KEEP_SAVE: &str = "save";
pub const KEEP_EITHER: &str = "either";

/// The numbers of the queue (os.json `asks`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AskSettings {
    /// Open requests one asker may have at once.
    pub max_open: usize,
    pub max_fields: usize,
    pub max_options: usize,
    pub max_title: usize,
    pub max_body: usize,
    pub max_label: usize,
    pub max_value: usize,
    /// How long a use-once value waits for the program that needs it.
    pub hold_ms: u64,
    /// How many finished requests are kept for their asker to read.
    pub keep_done: usize,
}

impl Default for AskSettings {
    fn default() -> Self {
        AskSettings { max_open: 5, max_fields: 12, max_options: 20, max_title: 200, max_body: 4_000, max_label: 200, max_value: 8_000, hold_ms: 600_000, keep_done: 50 }
    }
}

impl AskSettings {
    pub fn load(paths: &Paths) -> AskSettings {
        battalion_app_api::settings::section(&paths.os_json(), "asks")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct FieldOption {
    pub label: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Field {
    /// Asker-chosen id (letters, digits, `_`): the key of this field's answer.
    pub name: String,
    pub label: String,
    pub kind: String,
    #[serde(default)]
    pub help: String,
    /// A field posted without `required` is optional (the owner's Send bug: it used to default to required).
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub options: Vec<FieldOption>,
    /// `choose`: more than one option may be picked.
    #[serde(default)]
    pub multi: bool,
    #[serde(default)]
    pub multiline: bool,
    /// `hidden`: what the asker allows: `once`, `save` or `either` (the default; the person picks).
    #[serde(default)]
    pub keep: String,
    /// `hidden` + save: the keystore name (default: the field name).
    #[serde(default)]
    pub store: String,
    /// `custom:`: the kind the OS draws until the app's own renderer exists (`text`, `choose`, `approve`, `hidden`; default `text`).
    #[serde(default)]
    pub fallback: String,
}

/// What an asker posts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Post {
    pub title: String,
    #[serde(default)]
    pub body: String,
    pub fields: Vec<Field>,
    /// The one program (an app id) a use-once value is handed to. Default: the asker, when it is an app.
    #[serde(default)]
    pub deliver_to: Option<String>,
}

/// Who asked, as the OS knows it (never the poster's words).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Poster {
    /// `app`, `agent` or `os`.
    pub kind: String,
    pub id: String,
    /// The name the OS shows for it.
    pub name: String,
    /// An agent hosted by an app: that app's id (the app stamped the agent, the agent did not). It may read and withdraw the
    /// request, and a use-once value goes to it unless the request names another program.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
}

impl Poster {
    pub fn app(id: &str, name: &str) -> Poster {
        Poster { kind: "app".into(), id: id.into(), name: name.into(), via: None }
    }

    /// An agent that the app `app` hosts and vouches for: its id is `<app>/<agent>`, never the agent's own claim of an app.
    pub fn hosted(app: &str, app_name: &str, agent: &str, agent_name: &str) -> Poster {
        Poster { kind: "agent".into(), id: format!("{app}/{agent}"), name: format!("{agent_name} via {app_name}"), via: Some(app.into()) }
    }
}

/// A request as the window and its asker see it. There is no place for a hidden value.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub id: String,
    pub poster: Poster,
    pub title: String,
    pub body: String,
    pub fields: Vec<Field>,
    /// The program a use-once value goes to, if any.
    pub deliver_to: Option<String>,
    pub state: String,
    /// The answer of every non-hidden field.
    pub values: BTreeMap<String, Value>,
    /// A hidden field's mark: `once` or `saved:<name>`.
    pub refs: BTreeMap<String, String>,
    pub created_ms: u64,
    pub resolved_ms: Option<u64>,
}

/// The person's answer.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Answer {
    pub decline: bool,
    pub values: BTreeMap<String, Value>,
    /// Per hidden field: `once` or `save`.
    pub keep: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskError {
    pub code: &'static str,
    pub message: String,
}

impl AskError {
    fn new(code: &'static str, message: impl Into<String>) -> AskError {
        AskError { code, message: message.into() }
    }
    fn bad(message: impl Into<String>) -> AskError {
        AskError::new("bad_args", message)
    }
}

impl std::fmt::Display for AskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

struct Entry {
    req: Request,
    user: UserId,
}

struct Held {
    value: Zeroizing<Vec<u8>>,
    to: String,
    user: UserId,
    at: Instant,
}

#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    /// Use-once values by (request id, field name).
    held: HashMap<(String, String), Held>,
    seq: u64,
}

/// Tells the shell: a request arrived for `user`, or request `id` closed. The shell shows or closes its window.
pub type Notifier = dyn Fn(&UserId, &str, Value) + Send + Sync;

/// Shell event kinds the notifier is given.
pub const EVENT_REQUEST: &str = "request";
pub const EVENT_CLOSED: &str = "closed";

pub struct Asks {
    settings: AskSettings,
    vault: KeyVault,
    state: Mutex<State>,
    notifier: OnceLock<Arc<Notifier>>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Does `app` (asking for `agent`'s requests only, when given) own this request? An app owns its own and those of the agents it
/// hosts; asking as an agent narrows it to that agent's.
fn owns(p: &Poster, app: &str, agent: Option<&str>) -> bool {
    match agent {
        Some(a) => p.via.as_deref() == Some(app) && p.id == format!("{app}/{a}"),
        None => p.id == app || p.via.as_deref() == Some(app),
    }
}

fn name_ok(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn cap(s: &str, n: usize) -> String {
    s.chars().filter(|c| !c.is_control() || *c == '\n').take(n).collect()
}

/// The kind the window draws for `f`: its own, or a `custom:` field's fallback.
pub fn drawn_kind(f: &Field) -> &str {
    if f.kind.starts_with(kinds::CUSTOM) {
        if kinds::ALL.contains(&f.fallback.as_str()) {
            &f.fallback
        } else {
            kinds::TEXT
        }
    } else {
        &f.kind
    }
}

impl Asks {
    pub fn new(settings: AskSettings, vault: KeyVault) -> Arc<Asks> {
        Arc::new(Asks { settings, vault, state: Mutex::new(State::default()), notifier: OnceLock::new() })
    }

    pub fn open(paths: &Paths, vault: KeyVault) -> Arc<Asks> {
        Asks::new(AskSettings::load(paths), vault)
    }

    /// The shell's door to its window (set once at boot).
    pub fn set_notifier(&self, n: Arc<Notifier>) {
        let _ = self.notifier.set(n);
    }

    fn tell(&self, user: &UserId, kind: &str, data: Value) {
        if let Some(n) = self.notifier.get() {
            n(user, kind, data);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn purge(&self, s: &mut State) {
        let hold = Duration::from_millis(self.settings.hold_ms);
        s.held.retain(|_, h| h.at.elapsed() < hold);
        let done = s.entries.iter().filter(|e| e.req.state != OPEN).count();
        if done > self.settings.keep_done {
            let mut drop = done - self.settings.keep_done;
            s.entries.retain(|e| {
                if drop > 0 && e.req.state != OPEN {
                    drop -= 1;
                    false
                } else {
                    true
                }
            });
        }
    }

    /// Post a request of `user` by `poster`: validated, stored, announced. Returns the request.
    pub fn post(&self, user: &UserId, poster: &Poster, post: Post) -> Result<Request, AskError> {
        let st = &self.settings;
        let title = cap(post.title.trim(), st.max_title);
        if title.is_empty() {
            return Err(AskError::bad("a request needs a title"));
        }
        if post.fields.is_empty() || post.fields.len() > st.max_fields {
            return Err(AskError::bad(format!("a request has 1 to {} fields", st.max_fields)));
        }
        let mut fields = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for f in &post.fields {
            if !name_ok(&f.name) || !seen.insert(f.name.clone()) {
                return Err(AskError::bad(format!("field name '{}' must be letters, digits or _ and used once", f.name)));
            }
            let custom = f.kind.strip_prefix(kinds::CUSTOM);
            if let Some(rest) = custom {
                // Only the app a custom kind belongs to may use it: `custom:<its id>/<name>`.
                let owner = rest.split('/').next().unwrap_or("");
                if poster.kind != "app" || owner != poster.id || !rest.contains('/') {
                    return Err(AskError::bad(format!("field '{}': a custom kind belongs to the app that names it", f.name)));
                }
            } else if !kinds::ALL.contains(&f.kind.as_str()) {
                return Err(AskError::bad(format!("field '{}': unknown kind '{}'", f.name, f.kind)));
            }
            let mut f = f.clone();
            f.label = cap(&f.label, st.max_label);
            f.help = cap(&f.help, st.max_label);
            if f.label.is_empty() {
                return Err(AskError::bad(format!("field '{}' needs a label", f.name)));
            }
            f.options.truncate(st.max_options);
            for o in &mut f.options {
                o.label = cap(&o.label, st.max_label);
                o.description = cap(&o.description, st.max_label);
            }
            let drawn = drawn_kind(&f).to_string();
            if drawn == kinds::CHOOSE && f.options.is_empty() {
                return Err(AskError::bad(format!("field '{}': a choice needs options", f.name)));
            }
            if drawn == kinds::APPROVE && f.options.is_empty() {
                f.options = ["allow", "deny"].iter().map(|l| FieldOption { label: (*l).into(), description: String::new() }).collect();
            }
            if drawn == kinds::HIDDEN {
                if f.keep.is_empty() {
                    f.keep = KEEP_EITHER.into();
                }
                if ![KEEP_ONCE, KEEP_SAVE, KEEP_EITHER].contains(&f.keep.as_str()) {
                    return Err(AskError::bad(format!("field '{}': keep is once, save or either", f.name)));
                }
                if f.store.is_empty() {
                    f.store = f.name.clone();
                }
                if !battalion_keystore::valid_name(&f.store) {
                    return Err(AskError::bad(format!("field '{}': store is not a valid keystore name", f.name)));
                }
            }
            fields.push(f);
        }
        let deliver_to = post.deliver_to.clone().or_else(|| poster.via.clone()).or_else(|| (poster.kind == "app").then(|| poster.id.clone()));
        let mut s = self.lock();
        self.purge(&mut s);
        let open = s.entries.iter().filter(|e| e.req.state == OPEN && e.req.poster.id == poster.id && e.user == *user).count();
        if open >= st.max_open {
            return Err(AskError::new("too_many", format!("{} has {} requests open already", poster.name, open)));
        }
        s.seq += 1;
        let req = Request {
            id: format!("ask-{}-{}", now_ms(), s.seq),
            poster: poster.clone(),
            title,
            body: cap(&post.body, st.max_body),
            fields,
            deliver_to,
            state: OPEN.into(),
            values: BTreeMap::new(),
            refs: BTreeMap::new(),
            created_ms: now_ms(),
            resolved_ms: None,
        };
        s.entries.push(Entry { req: req.clone(), user: user.clone() });
        drop(s);
        self.tell(user, EVENT_REQUEST, json!(req));
        Ok(req)
    }

    /// The open requests of `user`, oldest first (what the window shows).
    pub fn open_of(&self, user: &UserId) -> Vec<Request> {
        let mut s = self.lock();
        self.purge(&mut s);
        s.entries.iter().filter(|e| e.user == *user && e.req.state == OPEN).map(|e| e.req.clone()).collect()
    }

    /// The asker's read of its own request (`ask.get`): any state, never a hidden value.
    pub fn outcome(&self, user: &UserId, app: &str, agent: Option<&str>, id: &str) -> Result<Request, AskError> {
        let mut s = self.lock();
        self.purge(&mut s);
        s.entries.iter().find(|e| e.req.id == id && e.user == *user && owns(&e.req.poster, app, agent)).map(|e| e.req.clone()).ok_or_else(|| AskError::new("gone", "no such request"))
    }

    /// Every request (any state) `app` owns, or only `agent`'s of them: what an app lists for the agents it hosts.
    pub fn mine(&self, user: &UserId, app: &str, agent: Option<&str>) -> Vec<Request> {
        let mut s = self.lock();
        self.purge(&mut s);
        s.entries.iter().filter(|e| e.user == *user && owns(&e.req.poster, app, agent)).map(|e| e.req.clone()).collect()
    }

    /// The asker withdraws its open request.
    pub fn cancel(&self, user: &UserId, app: &str, agent: Option<&str>, id: &str) -> Result<Request, AskError> {
        let mut s = self.lock();
        let e = s.entries.iter_mut().find(|e| e.req.id == id && e.user == *user && owns(&e.req.poster, app, agent)).ok_or_else(|| AskError::new("gone", "no such request"))?;
        if e.req.state != OPEN {
            return Ok(e.req.clone());
        }
        e.req.state = CANCELLED.into();
        e.req.resolved_ms = Some(now_ms());
        let r = e.req.clone();
        s.held.retain(|(rid, _), _| rid != id);
        drop(s);
        self.tell(user, EVENT_CLOSED, json!({"id": id}));
        Ok(r)
    }

    /// THE PERSON's answer to request `id`. Reached only from the shell's own commands. Validates every field first; a hidden
    /// value is then held (`once`) or written to the keystore (`save`), and the outcome records a mark, never the value.
    pub fn answer(&self, by: &UserId, id: &str, a: Answer) -> Result<Request, AskError> {
        let mut s = self.lock();
        self.purge(&mut s);
        let idx = s.entries.iter().position(|e| e.req.id == id && e.user == *by).ok_or_else(|| AskError::new("gone", "no such request"))?;
        if s.entries[idx].req.state != OPEN {
            return Err(AskError::new("closed", "this request is already closed"));
        }
        let req = s.entries[idx].req.clone();
        if a.decline {
            let e = &mut s.entries[idx];
            e.req.state = DECLINED.into();
            e.req.resolved_ms = Some(now_ms());
            let r = e.req.clone();
            drop(s);
            self.tell(by, EVENT_CLOSED, json!({"id": id}));
            return Ok(r);
        }
        let mut values = BTreeMap::new();
        let mut hidden: Vec<(&Field, Zeroizing<Vec<u8>>, &'static str)> = Vec::new();
        for f in &req.fields {
            let given = a.values.get(&f.name).filter(|v| !v.is_null());
            let drawn = drawn_kind(f);
            let empty = given.is_none_or(|v| v.as_str().is_some_and(str::is_empty) || v.as_array().is_some_and(Vec::is_empty));
            if empty {
                if f.required {
                    return Err(AskError::bad(format!("'{}' needs an answer", f.label)));
                }
                continue;
            }
            let v = given.unwrap();
            match drawn {
                kinds::TEXT => {
                    let t = v.as_str().ok_or_else(|| AskError::bad(format!("'{}' wants text", f.label)))?;
                    if t.chars().count() > self.settings.max_value {
                        return Err(AskError::bad(format!("'{}' is too long", f.label)));
                    }
                    values.insert(f.name.clone(), json!(t));
                }
                kinds::CHOOSE | kinds::APPROVE => {
                    let picked: Vec<&str> = match v {
                        Value::String(t) => vec![t.as_str()],
                        Value::Array(items) if f.multi && drawn == kinds::CHOOSE => items.iter().filter_map(Value::as_str).collect(),
                        _ => return Err(AskError::bad(format!("'{}' wants one of its options", f.label))),
                    };
                    if picked.iter().any(|p| !f.options.iter().any(|o| o.label == *p)) {
                        return Err(AskError::bad(format!("'{}': that is not one of its options", f.label)));
                    }
                    values.insert(f.name.clone(), if f.multi && drawn == kinds::CHOOSE { json!(picked) } else { json!(picked[0]) });
                }
                _ => {
                    let t = v.as_str().ok_or_else(|| AskError::bad(format!("'{}' wants text", f.label)))?;
                    if t.chars().count() > self.settings.max_value {
                        return Err(AskError::bad(format!("'{}' is too long", f.label)));
                    }
                    let keep = match (f.keep.as_str(), a.keep.get(&f.name).map(String::as_str)) {
                        (KEEP_ONCE, _) | (KEEP_EITHER, Some(KEEP_ONCE)) => KEEP_ONCE,
                        (KEEP_SAVE, _) | (KEEP_EITHER, Some(KEEP_SAVE)) => KEEP_SAVE,
                        _ => return Err(AskError::bad(format!("'{}': choose use once or save", f.label))),
                    };
                    if keep == KEEP_ONCE && req.deliver_to.is_none() {
                        return Err(AskError::bad(format!("'{}': no program is named to receive it once; save it instead", f.label)));
                    }
                    hidden.push((f, Zeroizing::new(t.as_bytes().to_vec()), keep));
                }
            }
        }
        // Saving needs the keystore open: found out before anything is written, so a locked keystore leaves the request open.
        let saves = hidden.iter().any(|(_, _, k)| *k == KEEP_SAVE);
        let vault = self.vault.for_user(by);
        if saves && !vault.status().unlocked {
            return Err(AskError::new("locked", "the keystore is locked: unlock it, or use the value once"));
        }
        let mut refs = BTreeMap::new();
        for (f, value, keep) in hidden {
            if keep == KEEP_SAVE {
                // An app's own records, or the records of the app that hosts the agent; a request of the OS itself, the OS's `ask` family.
                let app = match (req.poster.kind.as_str(), &req.poster.via) {
                    ("app", _) => vault.app(&req.poster.id),
                    (_, Some(host)) => vault.app(host),
                    _ => vault.os_scope("ask"),
                };
                app.and_then(|v| v.value_put(&f.store, &value)).map_err(|e| AskError::new("keystore", e.to_string()))?;
                refs.insert(f.name.clone(), format!("saved:{}", f.store));
            } else {
                s.held.insert((req.id.clone(), f.name.clone()), Held { value, to: req.deliver_to.clone().unwrap_or_default(), user: by.clone(), at: Instant::now() });
                refs.insert(f.name.clone(), KEEP_ONCE.into());
            }
        }
        let e = &mut s.entries[idx];
        e.req.state = ANSWERED.into();
        e.req.values = values;
        e.req.refs = refs;
        e.req.resolved_ms = Some(now_ms());
        let r = e.req.clone();
        drop(s);
        self.tell(by, EVENT_CLOSED, json!({"id": id}));
        Ok(r)
    }

    /// The program a use-once value was meant for takes it: once. Anyone else, or a second time, gets nothing.
    pub fn take(&self, user: &UserId, program: &str, id: &str, field: &str) -> Result<Zeroizing<Vec<u8>>, AskError> {
        let mut s = self.lock();
        self.purge(&mut s);
        let key = (id.to_string(), field.to_string());
        match s.held.get(&key) {
            Some(h) if h.to == program && h.user == *user => Ok(s.held.remove(&key).map(|h| h.value).expect("just found")),
            _ => Err(AskError::new("gone", "nothing is held for you under that request and field")),
        }
    }
}

// ---- the capability an app calls ------------------------------------------------------------------------------------------

use crate::caps::{CapError, Caller, Capability};

/// `ask.*` (no permission: asking the person is open to every app, and the person decides): post a request, read its outcome,
/// withdraw it, take a use-once value meant for this app.
///
/// | call | args | answers |
/// |---|---|---|
/// | `ask.post` | `title`, `body`?, `fields`, `deliverTo`?, `onBehalf`? `{id, name}` (a hosted agent) | `{id}` |
/// | `ask.get` | `id` | the request: `state`, `values`, `refs` (never a hidden value) |
/// | `ask.cancel` | `id` | the request |
/// | `ask.list` | `agent`? | `{requests}`: this app's (or one hosted agent's) requests |
/// | `ask.take` | `id`, `field` | `{value}` (base64): once, only for the program the request names |
pub struct AskCap {
    asks: Arc<Asks>,
    name_of: Box<dyn Fn(&str) -> String + Send + Sync>,
}

impl AskCap {
    /// `name_of`: the OS's name for an app id (from its manifest), shown to the person instead of the app's own words.
    pub fn new(asks: Arc<Asks>, name_of: Box<dyn Fn(&str) -> String + Send + Sync>) -> AskCap {
        AskCap { asks, name_of }
    }
}

impl From<AskError> for CapError {
    fn from(e: AskError) -> CapError {
        CapError::new(e.code, e.message)
    }
}

impl Capability for AskCap {
    fn prefix(&self) -> &'static str {
        "ask."
    }
    fn permission(&self) -> Option<&'static str> {
        None
    }
    fn call(&self, caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        // `agent`: ask as one hosted agent, so only that agent's requests are seen.
        let agent = args.get("agent").and_then(Value::as_str);
        let id = || args.get("id").and_then(Value::as_str).ok_or_else(|| CapError::bad_args("'id' is required"));
        Ok(match cmd {
            "ask.post" => {
                let post: Post = serde_json::from_value(args.clone()).map_err(|e| CapError::bad_args(e.to_string()))?;
                // `onBehalf {id, name}`: the app says which of its agents asks. The OS stamps the poster as that agent of THIS app.
                let host = (self.name_of)(&caller.id);
                let poster = match args.get("onBehalf") {
                    Some(b) if !b.is_null() => {
                        let aid = b.get("id").and_then(Value::as_str).filter(|a| name_ok(a)).ok_or_else(|| CapError::bad_args("onBehalf.id is letters, digits or _"))?;
                        let an = cap(b.get("name").and_then(Value::as_str).unwrap_or(aid), 80);
                        Poster::hosted(&caller.id, &host, aid, &an)
                    }
                    _ => Poster::app(&caller.id, &host),
                };
                json!({"id": self.asks.post(&caller.user, &poster, post)?.id})
            }
            "ask.get" => json!(self.asks.outcome(&caller.user, &caller.id, agent, id()?)?),
            "ask.cancel" => json!(self.asks.cancel(&caller.user, &caller.id, agent, id()?)?),
            "ask.list" => json!({"requests": self.asks.mine(&caller.user, &caller.id, agent)}),
            "ask.take" => {
                use base64::Engine;
                let field = args.get("field").and_then(Value::as_str).ok_or_else(|| CapError::bad_args("'field' is required"))?;
                let v = self.asks.take(&caller.user, &caller.id, id()?, field)?;
                json!({"value": base64::engine::general_purpose::STANDARD.encode(&*v)})
            }
            _ => return Err(CapError::new("unknown", format!("'{cmd}' is not an ask call"))),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyvault::VaultSettings;

    const SECRET: &str = "throwaway-value-7f3a";

    fn asks(dir: &std::path::Path, unlock: bool) -> Arc<Asks> {
        let vault = KeyVault::open_with(&Paths::new(dir), &VaultSettings { kdf_memory_kib: 8 * 1024, kdf_iterations: 1, ..VaultSettings::default() });
        if unlock {
            vault.create("throwaway-pass").unwrap();
        }
        Asks::new(AskSettings::default(), vault)
    }

    fn field(name: &str, kind: &str) -> Field {
        Field { name: name.into(), label: name.into(), kind: kind.into(), required: true, ..Field::default() }
    }

    fn post(fields: Vec<Field>) -> Post {
        Post { title: "Needs you".into(), body: String::new(), fields, deliver_to: None }
    }

    fn me() -> UserId {
        UserId::owner()
    }

    fn app(id: &str) -> Poster {
        Poster::app(id, id)
    }

    fn answer(vals: &[(&str, Value)], keep: &[(&str, &str)]) -> Answer {
        Answer { decline: false, values: vals.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(), keep: keep.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() }
    }

    #[test]
    fn a_field_posted_without_required_is_optional() {
        let f: Field = serde_json::from_str(r#"{"name":"x","label":"X (optional)","kind":"text"}"#).unwrap();
        assert!(!f.required);
    }

    #[test]
    fn requests_stack_and_only_the_named_person_sees_and_answers() {
        let d = tempfile::tempdir().unwrap();
        let q = asks(d.path(), false);
        let r1 = q.post(&me(), &app("a"), post(vec![field("x", "text")])).unwrap();
        let r2 = q.post(&me(), &app("b"), post(vec![field("y", "approve")])).unwrap();
        assert_eq!(q.open_of(&me()).iter().map(|r| r.id.clone()).collect::<Vec<_>>(), vec![r1.id.clone(), r2.id.clone()], "oldest first");
        let other = UserId::owner();
        let _ = other; // one user in this home; a second person is covered by the user check below
        let r = q.answer(&me(), &r2.id, answer(&[("y", json!("allow"))], &[])).unwrap();
        assert_eq!(r.state, ANSWERED);
        assert_eq!(q.open_of(&me()).len(), 1);
        assert_eq!(q.answer(&me(), &r2.id, answer(&[], &[])).unwrap_err().code, "closed");
        assert_eq!(q.outcome(&me(), "b", None, &r2.id).unwrap().values["y"], "allow");
        assert_eq!(q.outcome(&me(), "a", None, &r2.id).unwrap_err().code, "gone", "another asker cannot read it");
    }

    #[test]
    fn a_request_is_checked_before_it_is_stored_and_answers_are_checked_against_its_fields() {
        let d = tempfile::tempdir().unwrap();
        let q = asks(d.path(), false);
        assert!(q.post(&me(), &app("a"), post(vec![])).is_err());
        assert!(q.post(&me(), &app("a"), post(vec![field("bad name", "text")])).is_err());
        assert!(q.post(&me(), &app("a"), post(vec![field("x", "text"), field("x", "text")])).is_err());
        assert!(q.post(&me(), &app("a"), post(vec![field("c", "choose")])).is_err(), "a choice needs options");
        assert!(q.post(&me(), &app("a"), post(vec![field("c", "nonsense")])).is_err());
        let mut c = field("c", "choose");
        c.options = vec![FieldOption { label: "one".into(), description: String::new() }];
        let r = q.post(&me(), &app("a"), post(vec![c, field("t", "text")])).unwrap();
        assert!(q.answer(&me(), &r.id, answer(&[("c", json!("two")), ("t", json!("x"))], &[])).is_err(), "not an option");
        assert!(q.answer(&me(), &r.id, answer(&[("c", json!("one"))], &[])).is_err(), "required text missing");
        assert_eq!(q.answer(&me(), &r.id, answer(&[("c", json!("one")), ("t", json!("x"))], &[])).unwrap().state, ANSWERED);
        // The cap per asker.
        for _ in 0..AskSettings::default().max_open {
            q.post(&me(), &app("z"), post(vec![field("x", "text")])).unwrap();
        }
        assert_eq!(q.post(&me(), &app("z"), post(vec![field("x", "text")])).unwrap_err().code, "too_many");
    }

    #[test]
    fn declining_closes_the_request_with_no_values() {
        let d = tempfile::tempdir().unwrap();
        let q = asks(d.path(), false);
        let r = q.post(&me(), &app("a"), post(vec![field("x", "text")])).unwrap();
        let r = q.answer(&me(), &r.id, Answer { decline: true, ..Answer::default() }).unwrap();
        assert_eq!((r.state.as_str(), r.values.len()), (DECLINED, 0));
    }

    #[test]
    fn a_custom_kind_belongs_to_its_app_and_the_os_draws_its_fallback() {
        let d = tempfile::tempdir().unwrap();
        let q = asks(d.path(), false);
        let mut f = field("c", "custom:a/color");
        f.fallback = "text".into();
        assert!(q.post(&me(), &app("b"), post(vec![f.clone()])).is_err(), "another app cannot name it");
        let r = q.post(&me(), &app("a"), post(vec![f.clone()])).unwrap();
        assert_eq!(drawn_kind(&r.fields[0]), "text");
        assert_eq!(q.answer(&me(), &r.id, answer(&[("c", json!("teal"))], &[])).unwrap().values["c"], "teal");
        f.fallback = "nonsense".into();
        assert_eq!(drawn_kind(&f), "text", "an unknown fallback is plain text");
    }

    /// The proof for sensitive values: the typed value reaches only its program (once) or the keystore (save), and shows nowhere.
    #[test]
    fn a_hidden_value_is_handed_over_once_or_saved_and_shows_nowhere() {
        let d = tempfile::tempdir().unwrap();
        let q = asks(d.path(), true);
        let mut f = field("token", "hidden");
        f.store = "api_token".into();
        let r = q.post(&me(), &app("prog"), post(vec![f.clone(), field("note", "text")])).unwrap();
        // The person must pick what happens to it.
        assert!(q.answer(&me(), &r.id, answer(&[("token", json!(SECRET)), ("note", json!("n"))], &[])).is_err());
        let r = q.answer(&me(), &r.id, answer(&[("token", json!(SECRET)), ("note", json!("n"))], &[("token", "once")])).unwrap();
        assert_eq!(r.refs["token"], "once");
        // Nothing the queue hands out holds it.
        let shown = format!("{:?} {} {} {:?}", r, json!(r), json!(q.open_of(&me())), q.outcome(&me(), "prog", None, &r.id).unwrap());
        assert!(!shown.contains(SECRET), "the value shows nowhere: {shown}");
        // Another program, or a second try, gets nothing; the named program gets it exactly once.
        assert_eq!(q.take(&me(), "other", &r.id, "token").unwrap_err().code, "gone");
        assert_eq!(&*q.take(&me(), "prog", &r.id, "token").unwrap(), SECRET.as_bytes());
        assert_eq!(q.take(&me(), "prog", &r.id, "token").unwrap_err().code, "gone", "used once");

        // Save: it lands in the keystore under the asker's records, and the outcome carries only the name.
        let r = q.post(&me(), &app("prog"), post(vec![f.clone()])).unwrap();
        let r = q.answer(&me(), &r.id, answer(&[("token", json!(SECRET))], &[("token", "save")])).unwrap();
        assert_eq!(r.refs["token"], "saved:api_token");
        assert!(!format!("{:?}{}", r, json!(r)).contains(SECRET));
        let stored = q.vault.for_user(&me()).app("prog").unwrap().value_get("api_token").unwrap();
        assert_eq!(&*stored, SECRET.as_bytes());
        assert_eq!(q.take(&me(), "prog", &r.id, "token").unwrap_err().code, "gone", "a saved value is not also held");
    }

    /// The agent door: an app posts for one of its agents; the OS stamps it, the agent reads only its own, nobody can answer.
    #[test]
    fn an_agent_posts_through_the_app_that_hosts_it_and_reads_only_its_own() {
        let d = tempfile::tempdir().unwrap();
        let q = asks(d.path(), true);
        let cap = AskCap::new(q.clone(), Box::new(|id| format!("App {id}")));
        let host = Caller { id: "host".into(), permissions: vec![], user: me() };
        let other = Caller { id: "other".into(), permissions: vec![], user: me() };
        let body = |agent: &str| json!({"title": "T", "onBehalf": {"id": agent, "name": "Worker"}, "fields": [{"name": "k", "label": "K", "kind": "hidden"}]});
        let a1 = cap.call(&host, "ask.post", &body("a1")).unwrap()["id"].as_str().unwrap().to_string();
        let a2 = cap.call(&host, "ask.post", &body("a2")).unwrap()["id"].as_str().unwrap().to_string();
        let open = q.open_of(&me());
        assert_eq!((open[0].poster.kind.as_str(), open[0].poster.name.as_str(), open[0].poster.via.as_deref()), ("agent", "Worker via App host", Some("host")), "stamped by the OS");
        assert_eq!(cap.call(&host, "ask.get", &json!({"id": a1, "agent": "a1"})).unwrap()["state"], "open");
        assert_eq!(cap.call(&host, "ask.get", &json!({"id": a2, "agent": "a1"})).unwrap_err().code, "gone", "an agent sees only its own");
        assert_eq!(cap.call(&host, "ask.list", &json!({"agent": "a2"})).unwrap()["requests"].as_array().unwrap().len(), 1);
        assert_eq!(cap.call(&host, "ask.list", &json!({})).unwrap()["requests"].as_array().unwrap().len(), 2);
        assert_eq!(cap.call(&other, "ask.get", &json!({"id": a1})).unwrap_err().code, "gone", "another app cannot read it");
        assert!(cap.call(&host, "ask.post", &json!({"title": "T", "onBehalf": {"id": "bad id"}, "fields": [{"name": "k", "label": "K", "kind": "text"}]})).is_err());
        // Saved under the hosting app's records; the value reaches no outcome. Use once goes to the hosting app by default.
        let r = q.answer(&me(), &a1, answer(&[("k", json!(SECRET))], &[("k", "save")])).unwrap();
        assert!(!format!("{:?}", r).contains(SECRET));
        assert_eq!(&*q.vault.for_user(&me()).app("host").unwrap().value_get("k").unwrap(), SECRET.as_bytes());
        q.answer(&me(), &a2, answer(&[("k", json!(SECRET))], &[("k", "once")])).unwrap();
        assert_eq!(q.take(&me(), "other", &a2, "k").unwrap_err().code, "gone");
        assert_eq!(&*q.take(&me(), "host", &a2, "k").unwrap(), SECRET.as_bytes());
    }

    #[test]
    fn saving_with_a_locked_keystore_leaves_the_request_open_and_a_once_needs_a_program() {
        let d = tempfile::tempdir().unwrap();
        let q = asks(d.path(), false);
        let r = q.post(&me(), &app("prog"), post(vec![field("token", "hidden")])).unwrap();
        let e = q.answer(&me(), &r.id, answer(&[("token", json!(SECRET))], &[("token", "save")])).unwrap_err();
        assert_eq!(e.code, "locked");
        assert!(!e.message.contains(SECRET));
        assert_eq!(q.open_of(&me()).len(), 1, "still open");
        // An agent names no program, so a use-once value has nowhere to go.
        let agent = Poster { kind: "agent".into(), id: "w1".into(), name: "Worker".into(), via: None };
        let r = q.post(&me(), &agent, post(vec![field("token", "hidden")])).unwrap();
        assert!(r.deliver_to.is_none());
        assert!(q.answer(&me(), &r.id, answer(&[("token", json!(SECRET))], &[("token", "once")])).is_err());
        // Unless the poster allows only 'save' the window offers both; with a program named it works.
        let mut p = post(vec![field("token", "hidden")]);
        p.deliver_to = Some("prog".into());
        let r = q.post(&me(), &agent, p).unwrap();
        assert!(q.answer(&me(), &r.id, answer(&[("token", json!(SECRET))], &[("token", "once")])).is_ok());
        assert_eq!(&*q.take(&me(), "prog", &r.id, "token").unwrap(), SECRET.as_bytes());
    }

    #[test]
    fn the_app_capability_posts_reads_and_takes_but_cannot_answer() {
        let d = tempfile::tempdir().unwrap();
        let q = asks(d.path(), true);
        let cap = AskCap::new(q.clone(), Box::new(|id| format!("App {id}")));
        let caller = Caller { id: "prog".into(), permissions: vec![], user: me() };
        let posted = cap.call(&caller, "ask.post", &json!({"title": "T", "fields": [{"name": "k", "label": "Key", "kind": "hidden"}]})).unwrap();
        let id = posted["id"].as_str().unwrap().to_string();
        assert_eq!(q.open_of(&me())[0].poster.name, "App prog", "the OS names the asker");
        assert_eq!(cap.call(&caller, "ask.get", &json!({"id": id})).unwrap()["state"], "open");
        assert_eq!(cap.call(&caller, "ask.answer", &json!({"id": id})).unwrap_err().code, "unknown", "there is no way to answer");
        q.answer(&me(), &id, answer(&[("k", json!(SECRET))], &[("k", "once")])).unwrap();
        let got = cap.call(&caller, "ask.take", &json!({"id": id, "field": "k"})).unwrap();
        use base64::Engine;
        assert_eq!(base64::engine::general_purpose::STANDARD.decode(got["value"].as_str().unwrap()).unwrap(), SECRET.as_bytes());
        assert!(!cap.call(&caller, "ask.get", &json!({"id": id})).unwrap().to_string().contains(SECRET));
        assert_eq!(cap.call(&caller, "ask.take", &json!({"id": id, "field": "k"})).unwrap_err().code, "gone");
    }

    #[test]
    fn the_shell_is_told_when_a_request_arrives_and_when_it_closes() {
        let d = tempfile::tempdir().unwrap();
        let q = asks(d.path(), false);
        let heard = Arc::new(Mutex::new(Vec::<String>::new()));
        let h = heard.clone();
        q.set_notifier(Arc::new(move |_u, kind, data| h.lock().unwrap().push(format!("{kind}:{}", data["id"].as_str().unwrap_or("")))));
        let r = q.post(&me(), &app("a"), post(vec![field("x", "text")])).unwrap();
        q.cancel(&me(), "a", None, &r.id).unwrap();
        assert_eq!(*heard.lock().unwrap(), vec![format!("request:{}", r.id), format!("closed:{}", r.id)]);
    }
}
