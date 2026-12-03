// SPDX-License-Identifier: MPL-2.0
//! CM-A9: service discovery for apps (design `docs/plans/CLOUD-MANAGER.md`, section 8.3).
//!
//! An app that declares `services.connect:<name>` reaches service `<name>` through the OS:
//!
//! - [`Discovery::resolve`] (`bos.services.resolve`) names the target and the service's public url, kind and health, picked in
//!   the order of 8.3: the target the person picked for this app, else This PC, else the only target that has it, else the
//!   person is asked ([`DiscoveryError::Choose`]).
//! - [`Discovery::fetch`] (`bos.services.fetch`) is the OS proxy: the OS adds the credential named by the service's
//!   `discover.credentials` and makes the call itself, on loopback for This PC and over the server's transport (the tunnel,
//!   slice B4) for a server. **The page never holds the credential or the internal address.** Credentials the page tries to
//!   send are dropped, and a reply that echoes the credential has it redacted.
//! - [`Discovery::credentials`] is the rare direct path (`services.credentials:<name>`): the binding outputs go to the app's
//!   PROCESS part only, never to a page ([`Caller::Page`] is always refused).
//!
//! The engine, the keystore and the tunnel are traits ([`Directory`], [`AppChoices`], [`Transport`]): the desktop plugs in the
//! embedded engine (slice A2) and the tunnel (B4); the tests plug in fakes and a Starbase stand-in on loopback.

mod http;
mod rules;

pub use http::LoopbackTransport;
pub use rules::{check_header, check_method, check_path, redact};

use battalion_app_api::manifest::{has_service_permission, PERM_SERVICES_CONNECT, PERM_SERVICES_CREDENTIALS};
use battalion_services_api::manifest::Discover;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// The page-facing call names (`bos.services.resolve`, `bos.services.fetch`).
pub const RESOLVE: &str = "os_services_resolve";
pub const FETCH: &str = "os_services_fetch";
/// The process-facing call of the direct path (`services.credentials:<name>`). A page asking it is refused.
pub const CREDENTIALS: &str = "os_services_credentials";

/// The bounds of the proxy. Each is a setting of the host (the names in brackets); the defaults are the cheap choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The longest path (with query) a page may name [`services.fetchMaxPath`].
    pub max_path: usize,
    /// The largest request body a page may send [`services.fetchMaxBodyBytes`].
    pub max_body: usize,
    /// The largest reply the OS hands back [`services.fetchMaxReplyBytes`].
    pub max_reply: usize,
    /// How many headers a page may add [`services.fetchMaxHeaders`].
    pub max_headers: usize,
    /// How long one call may take [`services.fetchTimeoutMs`].
    pub timeout_ms: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { max_path: 2048, max_body: 1 << 20, max_reply: 8 << 20, max_headers: 32, timeout_ms: 30_000 }
    }
}

/// One service a target offers to apps: the `discover` block of its manifest plus what only the OS knows.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    /// The target id (`this-pc`, a server's id).
    pub target: String,
    /// Is the target This PC (called on loopback)?
    pub this_pc: bool,
    /// The installed service's id (whose secrets the credentials are).
    pub service: String,
    /// The manifest's `discover`, placeholders filled: `url` is the public address apps may show.
    pub discover: Discover,
    /// The base address the OS calls: loopback for This PC, the service's internal address for a server. Never given to a page.
    pub address: String,
    pub healthy: bool,
}

/// What the OS knows of the installed services (the engine). The secret values come from the target's state, never a page.
pub trait Directory: Send + Sync {
    /// Every target's offer of the service whose `discover.name` is `name`.
    fn offers(&self, name: &str) -> Vec<Offer>;
    /// The value of secret `secret` of service `service` on `target`, or `None` when it is not set.
    fn secret(&self, target: &str, service: &str, secret: &str) -> Option<String>;
}

/// The person's per-app choices (8.3 step 1): the target they picked for app `app` and service `name`.
pub trait AppChoices: Send + Sync {
    fn picked(&self, app: &str, name: &str) -> Option<String>;
}

/// No choice made yet (an OS without the per-app setting, a test).
pub struct NoChoices;
impl AppChoices for NoChoices {
    fn picked(&self, _: &str, _: &str) -> Option<String> {
        None
    }
}

/// One call the OS makes. `Debug` hides the value of the `authorization` header the OS added (CM-SEC1: a logged call must
/// not print the credential the page is never given).
#[derive(Clone, PartialEq)]
pub struct Outbound {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl std::fmt::Debug for Outbound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let headers: Vec<(&str, &str)> =
            self.headers.iter().map(|(k, v)| (k.as_str(), if k.eq_ignore_ascii_case("authorization") { "[redacted]" } else { v.as_str() })).collect();
        f.debug_struct("Outbound").field("method", &self.method).field("url", &self.url).field("headers", &headers).field("body_len", &self.body.len()).finish()
    }
}

/// The upstream's answer.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// How a call reaches a target: [`LoopbackTransport`] for This PC; the tunnel to a server (slice B4).
pub trait Transport: Send + Sync {
    fn send(&self, req: &Outbound, limits: &Limits) -> Result<Reply, String>;
}

/// The answer of `bos.services.resolve`. No credential, no internal address.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Resolved {
    pub target: String,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub healthy: bool,
}

/// A page's call (`bos.services.fetch(name, path, {method, headers, body})`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct AppRequest {
    #[serde(default)]
    pub method: Option<String>,
    pub path: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: Option<String>,
}

/// What the page gets back: status, headers (credential and cookie headers removed) and the body as text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

/// Who asks for direct credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caller {
    /// The app's page: always refused (8.3, "never to its page").
    Page,
    /// The app's process part.
    Process,
}

/// The binding outputs of the direct path: the internal address and each credential by its secret name.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Binding {
    pub target: String,
    pub url: String,
    pub credentials: BTreeMap<String, String>,
}

/// Why a discovery call is refused. Each sentence ends in its code, like the OS's other page calls.
#[derive(Debug, Clone, PartialEq)]
pub enum DiscoveryError {
    NoPermission { app: String, permission: String },
    NotFound(String),
    /// More than one target has it and none is picked or This PC: the person chooses (8.3 step 4).
    Choose { name: String, targets: Vec<String> },
    /// The target the person picked for this app no longer has the service.
    PickedGone { name: String, target: String },
    BadArgs(String),
    Unavailable(String),
    Upstream(String),
    PageRefused(String),
}

impl DiscoveryError {
    pub fn code(&self) -> &'static str {
        use DiscoveryError::*;
        match self {
            NoPermission { .. } | PageRefused(_) => "permission",
            NotFound(_) | PickedGone { .. } => "not_found",
            Choose { .. } => "choose_target",
            BadArgs(_) => "bad_args",
            Unavailable(_) => "not_available",
            Upstream(_) => "upstream",
        }
    }
}

impl std::fmt::Display for DiscoveryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use DiscoveryError::*;
        match self {
            NoPermission { app, permission } => write!(f, "app '{app}' has no '{permission}' permission in its manifest"),
            NotFound(n) => write!(f, "no target offers the service '{n}'"),
            Choose { name, targets } => write!(f, "'{name}' is on {}: choose which one this app uses", targets.join(", ")),
            PickedGone { name, target } => write!(f, "the target picked for '{name}' ({target}) does not offer it any more"),
            BadArgs(r) => write!(f, "{r}"),
            Unavailable(r) => write!(f, "{r}"),
            Upstream(r) => write!(f, "the service did not answer: {r}"),
            PageRefused(n) => write!(f, "the credentials of '{n}' are never handed to a page; use bos.services.fetch"),
        }?;
        write!(f, " [{}]", self.code())
    }
}
impl std::error::Error for DiscoveryError {}

/// The OS side of 8.3.
pub struct Discovery {
    dir: Box<dyn Directory>,
    choices: Box<dyn AppChoices>,
    pc: Box<dyn Transport>,
    remote: Option<Box<dyn Transport>>,
    limits: Limits,
}

impl Discovery {
    /// `pc` reaches This PC; `remote` reaches servers (the tunnel; `None` until B4, then a server's service is
    /// [`DiscoveryError::Unavailable`]).
    pub fn new(dir: Box<dyn Directory>, choices: Box<dyn AppChoices>, pc: Box<dyn Transport>, remote: Option<Box<dyn Transport>>, limits: Limits) -> Self {
        Discovery { dir, choices, pc, remote, limits }
    }

    fn need(app: &str, permissions: &[String], family: &str, name: &str) -> Result<(), DiscoveryError> {
        if has_service_permission(permissions, family, name) {
            Ok(())
        } else {
            Err(DiscoveryError::NoPermission { app: app.into(), permission: format!("{family}:{name}") })
        }
    }

    /// The offer app `app` uses for `name`, in the order of 8.3.
    fn pick(&self, app: &str, name: &str) -> Result<Offer, DiscoveryError> {
        if !battalion_app_api::manifest::valid_id(name) {
            return Err(DiscoveryError::BadArgs(format!("'{name}' is not a service name")));
        }
        let mut offers = self.dir.offers(name);
        offers.retain(|o| o.discover.name == name);
        if let Some(target) = self.choices.picked(app, name) {
            return offers.into_iter().find(|o| o.target == target).ok_or(DiscoveryError::PickedGone { name: name.into(), target });
        }
        if let Some(i) = offers.iter().position(|o| o.this_pc) {
            return Ok(offers.swap_remove(i));
        }
        match offers.len() {
            0 => Err(DiscoveryError::NotFound(name.into())),
            1 => Ok(offers.remove(0)),
            _ => Err(DiscoveryError::Choose { name: name.into(), targets: offers.into_iter().map(|o| o.target).collect() }),
        }
    }

    /// `bos.services.resolve(name)`: needs `services.connect:<name>`.
    pub fn resolve(&self, app: &str, permissions: &[String], name: &str) -> Result<Resolved, DiscoveryError> {
        Self::need(app, permissions, PERM_SERVICES_CONNECT, name)?;
        let o = self.pick(app, name)?;
        Ok(Resolved { target: o.target, url: o.discover.url, kind: o.discover.kind, healthy: o.healthy })
    }

    /// The credential the proxy adds: the first of `discover.credentials`, as `Authorization: Bearer`. A service that
    /// declares none is called without one.
    fn credential(&self, o: &Offer) -> Result<Option<String>, DiscoveryError> {
        let Some(secret) = o.discover.credentials.first() else { return Ok(None) };
        self.dir
            .secret(&o.target, &o.service, secret)
            .map(Some)
            .ok_or_else(|| DiscoveryError::Unavailable(format!("the credential '{secret}' of '{}' on {} is not set", o.discover.name, o.target)))
    }

    /// `bos.services.fetch(name, path, {method, headers, body})`: the OS proxy. Needs `services.connect:<name>`.
    pub fn fetch(&self, app: &str, permissions: &[String], name: &str, req: &AppRequest) -> Result<AppResponse, DiscoveryError> {
        Self::need(app, permissions, PERM_SERVICES_CONNECT, name)?;
        let l = &self.limits;
        let method = check_method(req.method.as_deref().unwrap_or("GET")).map_err(DiscoveryError::BadArgs)?;
        let path = check_path(&req.path, l.max_path).map_err(DiscoveryError::BadArgs)?;
        if req.headers.len() > l.max_headers {
            return Err(DiscoveryError::BadArgs(format!("at most {} headers", l.max_headers)));
        }
        let mut headers = Vec::new();
        for (k, v) in &req.headers {
            // A header the OS owns (credentials, cookies, framing, forwarding) is dropped, not refused: the call still runs
            // with the OS's own credential.
            if let Some(h) = check_header(k, v).map_err(DiscoveryError::BadArgs)? {
                headers.push(h);
            }
        }
        let body = req.body.clone().unwrap_or_default().into_bytes();
        if body.len() > l.max_body {
            return Err(DiscoveryError::BadArgs(format!("the body is over {} bytes", l.max_body)));
        }
        let o = self.pick(app, name)?;
        let cred = self.credential(&o)?;
        if let Some(c) = &cred {
            headers.push(("authorization".into(), format!("Bearer {c}")));
        }
        let transport: &dyn Transport = if o.this_pc {
            self.pc.as_ref()
        } else {
            self.remote
                .as_deref()
                .ok_or_else(|| DiscoveryError::Unavailable(format!("'{name}' is on {}, and this OS cannot reach a server's services yet", o.target)))?
        };
        let out = Outbound { method, url: format!("{}{}", o.address.trim_end_matches('/'), path), headers, body };
        let reply = transport.send(&out, l).map_err(|e| DiscoveryError::Upstream(redact_text(&e, cred.as_deref())))?;
        let mut hs = BTreeMap::new();
        for (k, v) in reply.headers {
            let k = k.to_ascii_lowercase();
            if matches!(k.as_str(), "set-cookie" | "authorization" | "proxy-authenticate" | "proxy-authorization") {
                continue;
            }
            hs.insert(k, redact_text(&v, cred.as_deref()));
        }
        let body = match &cred {
            Some(c) => redact(&reply.body, c.as_bytes()),
            None => reply.body,
        };
        Ok(AppResponse { status: reply.status, headers: hs, body: String::from_utf8_lossy(&body).into_owned() })
    }

    /// The direct path: needs `services.credentials:<name>` and a [`Caller::Process`].
    pub fn credentials(&self, app: &str, permissions: &[String], name: &str, caller: Caller) -> Result<Binding, DiscoveryError> {
        if caller == Caller::Page {
            return Err(DiscoveryError::PageRefused(name.into()));
        }
        Self::need(app, permissions, PERM_SERVICES_CREDENTIALS, name)?;
        let o = self.pick(app, name)?;
        let mut credentials = BTreeMap::new();
        for s in &o.discover.credentials {
            let v = self.dir.secret(&o.target, &o.service, s).ok_or_else(|| DiscoveryError::Unavailable(format!("the credential '{s}' of '{name}' on {} is not set", o.target)))?;
            credentials.insert(s.clone(), v);
        }
        Ok(Binding { target: o.target, url: o.address, credentials })
    }

    /// A page's call by name (`os_services_resolve {name}`, `os_services_fetch {name, path, method?, headers?, body?}`). The
    /// app is the frame that asked, never an argument. [`CREDENTIALS`] from a page is refused.
    pub fn page_call(&self, app: &str, permissions: &[String], cmd: &str, args: &Value) -> Result<Value, DiscoveryError> {
        let name = args.get("name").and_then(Value::as_str).ok_or_else(|| DiscoveryError::BadArgs(format!("{cmd} needs a name")))?;
        match cmd {
            RESOLVE => Ok(json!(self.resolve(app, permissions, name)?)),
            FETCH => {
                let req: AppRequest = serde_json::from_value(args.clone()).map_err(|e| DiscoveryError::BadArgs(format!("{cmd}: {e}")))?;
                Ok(json!(self.fetch(app, permissions, name, &req)?))
            }
            CREDENTIALS => Err(DiscoveryError::PageRefused(name.into())),
            _ => Err(DiscoveryError::BadArgs(format!("'{cmd}' is not a services call"))),
        }
    }
}

/// [`redact`] for a header value or an upstream error: exact and encoded copies.
fn redact_text(s: &str, secret: Option<&str>) -> String {
    match secret {
        Some(c) if !c.is_empty() => String::from_utf8_lossy(&redact(s.as_bytes(), c.as_bytes())).into_owned(),
        _ => s.to_string(),
    }
}
