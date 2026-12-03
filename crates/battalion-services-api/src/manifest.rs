// SPDX-License-Identifier: Apache-2.0
//! `service.json`, schema 1: one file per service version, minisign-signed by its publisher (design section 2).
//!
//! Unknown fields are ignored (a newer manifest still loads). Refused fields are looked for in the raw JSON before the
//! typed read, so a field this crate does not model (`privileged`, `devices`, a host network) is still refused.

use crate::ids::{valid_container_path, valid_digest, valid_web_path, valid_env_name, valid_name, valid_param, valid_service_id, valid_volume_name};
use crate::placeholder::{self, Context, PlaceholderError};
use crate::range::VersionRange;
use battalion_app_api::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The platforms an image may list.
pub const PLATFORMS: &[&str] = &["linux/amd64", "linux/arm64"];
/// The only capabilities `run.capAdd` may ask for. `capDrop: ALL` is always applied.
pub const CAP_ALLOW: &[&str] = &["NET_BIND_SERVICE", "CHOWN", "SETUID", "SETGID", "DAC_OVERRIDE", "FOWNER"];
/// The only value of `role`.
pub const ROLE_EDGE: &str = "edge";
/// Where `as: "file:..."` secrets go (the per-service secret volume, mounted read-only).
pub const SECRETS_DIR: &str = "/run/secrets/";
/// Text that names the Docker socket anywhere in a manifest.
pub const DOCKER_SOCKET_MARKS: &[&str] = &["docker.sock", "docker_engine"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ServiceManifest {
    pub schema: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    pub image: Image,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<ImageSignature>,
    #[serde(default = "one")]
    pub state_schema: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<Port>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub volumes: Vec<Volume>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<Secret>,
    pub health: Health,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends: Vec<Depend>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provides: BTreeMap<String, Provide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web: Option<Web>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discover: Option<Discover>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<Resources>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<Run>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<Update>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}
fn one() -> u32 {
    1
}
fn yes() -> bool {
    true
}

/// `image`: pinned by digest; `ref` is the repository (a tag on it is display text only).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Image {
    #[serde(rename = "ref")]
    pub reference: String,
    pub digest: String,
    pub platforms: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ImageSignature {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cosign: Option<CosignKey>,
}

/// The cosign public key (PEM) that must have signed `image.digest`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CosignKey {
    pub key: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    #[default]
    Tcp,
    Udp,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Expose {
    /// Other services only (default).
    #[default]
    Internal,
    /// Caddy routes to it.
    Proxy,
    /// Published to `127.0.0.1:<auto>` on the host.
    Loopback,
    /// Published on all interfaces; only the edge service (`role: edge`) on 80/443.
    Host,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Port {
    pub name: String,
    pub container: u16,
    #[serde(default)]
    pub protocol: Protocol,
    #[serde(default)]
    pub expose: Expose,
}

/// A named volume `bos-<id>-<name>`. A host path is never allowed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Volume {
    pub name: String,
    pub mount: String,
    #[serde(default)]
    pub backup: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Secret {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generate: Option<Generate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<Ask>,
    /// `env:VAR` or `file:/run/secrets/<x>`.
    #[serde(rename = "as")]
    pub as_: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Generate {
    pub bytes: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Ask {
    pub label: String,
}

/// Where a secret goes in the container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretTarget {
    Env(String),
    File(String),
}

/// Bounds of `secrets[].generate.bytes`.
pub const SECRET_BYTES_MIN: u32 = 16;
pub const SECRET_BYTES_MAX: u32 = 1024;

impl Secret {
    pub fn target(&self) -> Option<SecretTarget> {
        if let Some(v) = self.as_.strip_prefix("env:") {
            return valid_env_name(v).then(|| SecretTarget::Env(v.to_string()));
        }
        let p = self.as_.strip_prefix("file:")?;
        let leaf = p.strip_prefix(SECRETS_DIR)?;
        (!leaf.is_empty() && !leaf.contains('/') && valid_container_path(p)).then(|| SecretTarget::File(p.to_string()))
    }
}

/// A port given by name (`"http"`) or by number.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum PortRef {
    Number(u16),
    Name(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http: Option<HttpCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tcp: Option<TcpCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec: Option<Vec<String>>,
    #[serde(default = "d_interval")]
    pub interval_ms: u64,
    #[serde(default = "d_timeout")]
    pub timeout_ms: u64,
    #[serde(default = "d_retries")]
    pub retries: u32,
    #[serde(default)]
    pub start_period_ms: u64,
}
fn d_interval() -> u64 {
    5_000
}
fn d_timeout() -> u64 {
    3_000
}
fn d_retries() -> u32 {
    3
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HttpCheck {
    pub port: PortRef,
    pub path: String,
    #[serde(default = "d_expect")]
    pub expect: u16,
}
fn d_expect() -> u16 {
    200
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TcpCheck {
    pub port: PortRef,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Depend {
    pub alias: String,
    pub service: String,
    pub version: String,
    pub needs: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, String>,
    /// One provider per target serves every dependent (default). `false`: an own instance `<service>-<dependent>`.
    #[serde(default = "yes")]
    pub shared: bool,
}

/// How a provider serves a dependent for one capability. Each step is an argv run with `exec`, never a shell.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Provide {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provision: Vec<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deprovision: Vec<Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub outputs: BTreeMap<String, String>,
}

/// A Caddy route. `domain: "auto"` means `<id>.<target.domain>`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Web {
    pub port: PortRef,
    #[serde(default = "d_path")]
    pub path: String,
    #[serde(default = "d_domain")]
    pub domain: String,
}
fn d_path() -> String {
    "/".into()
}
fn d_domain() -> String {
    "auto".into()
}

/// What `services.resolve(name)` gives an app (section 8.3).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Discover {
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub credentials: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Resources {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_min_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpus: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<Vec<String>>,
    #[serde(default)]
    pub read_only_root: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tmpfs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cap_add: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Strategy {
    #[default]
    Recreate,
    Parallel,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Update {
    #[serde(default)]
    pub strategy: Strategy,
    /// Default: true when a volume has `backup` (see [`ServiceManifest::update_backup`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settle_ms: Option<u64>,
}

/// The default `update.settleMs`.
pub const DEFAULT_SETTLE_MS: u64 = 120_000;

/// A field the engine refuses (section 2.1). Only the manager holds the socket; a manifest cannot change that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefusedField {
    Privileged,
    HostNetwork,
    HostPid,
    HostIpc,
    Devices,
    DockerSocket,
    BindMount,
    /// A capability outside [`CAP_ALLOW`].
    Capability(String),
    /// `expose: host` on a service that is not the edge, or the edge on a port other than 80/443 (the port name).
    HostPort(String),
}

impl RefusedField {
    pub fn code(&self) -> &'static str {
        match self {
            RefusedField::Privileged => "privileged",
            RefusedField::HostNetwork => "host-network",
            RefusedField::HostPid => "host-pid",
            RefusedField::HostIpc => "host-ipc",
            RefusedField::Devices => "devices",
            RefusedField::DockerSocket => "docker-socket",
            RefusedField::BindMount => "bind-mount",
            RefusedField::Capability(_) => "capability",
            RefusedField::HostPort(_) => "host-port",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ManifestError {
    NotJson(String),
    /// `schema` is not 1.
    Schema(u32),
    /// A field the engine refuses.
    Refused(RefusedField),
    /// A field breaks a rule: the field path and why.
    Invalid { field: String, why: String },
    /// A placeholder is unclosed or unknown in that field.
    Placeholder { field: String, error: PlaceholderError },
}

fn inv(field: impl Into<String>, why: impl Into<String>) -> ManifestError {
    ManifestError::Invalid { field: field.into(), why: why.into() }
}

impl std::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ManifestError::NotJson(e) => write!(f, "service.json is not valid: {e}"),
            ManifestError::Schema(s) => write!(f, "service.json schema {s} is not supported (this BattalionOS reads schema 1)"),
            ManifestError::Refused(r) => match r {
                RefusedField::Privileged => write!(f, "the service asks to run privileged, which is refused"),
                RefusedField::HostNetwork => write!(f, "the service asks for the host network, which is refused"),
                RefusedField::HostPid => write!(f, "the service asks for the host PID namespace, which is refused"),
                RefusedField::HostIpc => write!(f, "the service asks for the host IPC namespace, which is refused"),
                RefusedField::Devices => write!(f, "the service asks for host devices, which is refused"),
                RefusedField::DockerSocket => write!(f, "the service asks for the Docker socket, which is refused"),
                RefusedField::BindMount => write!(f, "the service asks to mount a host path, which is refused"),
                RefusedField::Capability(c) => write!(f, "the service asks for capability {c}, which is not on the allow-list"),
                RefusedField::HostPort(p) => write!(f, "port {p} asks to be published on the host; only the edge service on 80/443 may"),
            },
            ManifestError::Invalid { field, why } => write!(f, "service.json field {field}: {why}"),
            ManifestError::Placeholder { field, error } => write!(f, "service.json field {field}: {error}"),
        }
    }
}
impl std::error::Error for ManifestError {}

// ---- refused fields, read from the raw JSON ----

fn asks(v: &Value) -> bool {
    !matches!(v, Value::Null | Value::Bool(false)) && v != &Value::Array(vec![]) && v != &Value::Object(Default::default())
}

fn is_host(v: &Value) -> bool {
    v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("host"))
}

fn names_socket(v: &Value) -> bool {
    match v {
        Value::String(s) => DOCKER_SOCKET_MARKS.iter().any(|m| s.to_ascii_lowercase().contains(m)),
        Value::Array(a) => a.iter().any(names_socket),
        Value::Object(m) => m.iter().any(|(k, x)| names_socket(&Value::String(k.clone())) || names_socket(x)),
        _ => false,
    }
}

/// Look for refused fields at the top level and in `run` (the places a container option would sit) and in `volumes`.
pub fn refused_field(raw: &Value) -> Option<RefusedField> {
    if names_socket(raw) {
        return Some(RefusedField::DockerSocket);
    }
    let mut scopes: Vec<&serde_json::Map<String, Value>> = Vec::new();
    if let Some(m) = raw.as_object() {
        scopes.push(m);
        if let Some(r) = m.get("run").and_then(Value::as_object) {
            scopes.push(r);
        }
    }
    for m in &scopes {
        for (k, v) in m.iter() {
            let r = match k.as_str() {
                "privileged" if asks(v) => RefusedField::Privileged,
                "hostNetwork" | "host_network" if asks(v) => RefusedField::HostNetwork,
                "network" | "networkMode" | "network_mode" | "net" if is_host(v) => RefusedField::HostNetwork,
                "hostPid" | "host_pid" if asks(v) => RefusedField::HostPid,
                "pid" | "pidMode" | "pid_mode" if is_host(v) => RefusedField::HostPid,
                "hostIpc" | "host_ipc" if asks(v) => RefusedField::HostIpc,
                "ipc" | "ipcMode" | "ipc_mode" if is_host(v) => RefusedField::HostIpc,
                "devices" | "device" | "deviceRequests" | "device_requests" if asks(v) => RefusedField::Devices,
                "binds" | "bind" | "mounts" | "hostPath" | "host_path" if asks(v) => RefusedField::BindMount,
                "capAdd" | "cap_add" | "capabilities" => match v.as_array().and_then(|a| a.iter().find(|c| !c.as_str().is_some_and(|c| CAP_ALLOW.contains(&c)))) {
                    Some(c) => RefusedField::Capability(c.as_str().map(str::to_string).unwrap_or_else(|| c.to_string())),
                    None => continue,
                },
                _ => continue,
            };
            return Some(r);
        }
    }
    if let Some(vols) = raw.get("volumes").and_then(Value::as_array) {
        for vol in vols {
            let Some(m) = vol.as_object() else { continue };
            let bind_type = m.get("type").and_then(Value::as_str).is_some_and(|t| t.eq_ignore_ascii_case("bind"));
            let host_src = ["source", "src", "host", "hostPath", "host_path", "bind", "from"].iter().any(|k| m.get(*k).is_some_and(asks));
            if bind_type || host_src {
                return Some(RefusedField::BindMount);
            }
        }
    }
    None
}

// ---- parse and validate ----

impl ServiceManifest {
    /// Parse and check. Refused fields first (on the raw JSON), then the typed read, then the rules.
    pub fn parse(json: &str) -> Result<ServiceManifest, ManifestError> {
        let raw: Value = serde_json::from_str(json).map_err(|e| ManifestError::NotJson(e.to_string()))?;
        Self::from_value(raw)
    }

    pub fn from_value(raw: Value) -> Result<ServiceManifest, ManifestError> {
        if let Some(s) = raw.get("schema").and_then(Value::as_u64) {
            if s != 1 {
                return Err(ManifestError::Schema(s as u32));
            }
        }
        if let Some(r) = refused_field(&raw) {
            return Err(ManifestError::Refused(r));
        }
        let m: ServiceManifest = serde_json::from_value(raw).map_err(|e| ManifestError::NotJson(e.to_string()))?;
        m.validate()?;
        Ok(m)
    }

    /// The rules of section 2. Run by [`ServiceManifest::parse`]; call it again after building a manifest in code.
    pub fn validate(&self) -> Result<(), ManifestError> {
        use ManifestError::Refused;
        if self.schema != 1 {
            return Err(ManifestError::Schema(self.schema));
        }
        if !valid_service_id(&self.id) {
            return Err(inv("id", "must be 2 to 63 of a-z, 0-9 and -, starting with a letter or digit"));
        }
        if self.name.trim().is_empty() {
            return Err(inv("name", "is required"));
        }
        if Version::parse(&self.version).is_none() {
            return Err(inv("version", "must be a semver version (major.minor.patch)"));
        }
        // image
        let r = &self.image.reference;
        if r.is_empty() || r.contains('@') || r.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(inv("image.ref", "must be an image repository with no @digest and no spaces"));
        }
        if !valid_digest(&self.image.digest) {
            return Err(inv("image.digest", "must be sha256: and 64 lower-case hex digits"));
        }
        if self.image.platforms.is_empty() {
            return Err(inv("image.platforms", "must list at least one platform"));
        }
        if let Some(p) = self.image.platforms.iter().find(|p| !PLATFORMS.contains(&p.as_str())) {
            return Err(inv("image.platforms", format!("{p} is not one of linux/amd64, linux/arm64")));
        }
        if let Some(k) = self.signature.as_ref().and_then(|s| s.cosign.as_ref()) {
            if !k.key.trim_start().starts_with("-----BEGIN PUBLIC KEY-----") {
                return Err(inv("signature.cosign.key", "must be a PEM public key"));
            }
        }
        if self.state_schema == 0 {
            return Err(inv("stateSchema", "must be 1 or more"));
        }
        // role
        let edge = match self.role.as_deref() {
            None => false,
            Some(ROLE_EDGE) => true,
            Some(_) => return Err(inv("role", "the only role is edge")),
        };
        // ports
        let mut port_names = BTreeSet::new();
        for (i, p) in self.ports.iter().enumerate() {
            if !valid_name(&p.name) {
                return Err(inv(format!("ports[{i}].name"), "must match ^[a-z][a-z0-9_]{0,62}$"));
            }
            if !port_names.insert(p.name.as_str()) {
                return Err(inv(format!("ports[{i}].name"), "is used twice"));
            }
            if p.container == 0 {
                return Err(inv(format!("ports[{i}].container"), "must be 1 to 65535"));
            }
            if p.expose == Expose::Host && !(edge && matches!(p.container, 80 | 443)) {
                return Err(Refused(RefusedField::HostPort(p.name.clone())));
            }
        }
        let port = |r: &PortRef, field: &str| -> Result<(), ManifestError> {
            match r {
                PortRef::Name(n) if port_names.contains(n.as_str()) => Ok(()),
                PortRef::Number(n) if *n > 0 => Ok(()),
                _ => Err(inv(field, "must name a declared port (or be a port number)")),
            }
        };
        // volumes
        let mut vol_names = BTreeSet::new();
        let mut mounts = BTreeSet::new();
        for (i, v) in self.volumes.iter().enumerate() {
            if !valid_volume_name(&v.name) || v.name == "secrets" {
                return Err(inv(format!("volumes[{i}].name"), "must be 1 to 63 of a-z, 0-9 and - (and not \"secrets\")"));
            }
            if !vol_names.insert(v.name.as_str()) {
                return Err(inv(format!("volumes[{i}].name"), "is used twice"));
            }
            if !valid_container_path(&v.mount) || v.mount.starts_with("/run/secrets") {
                return Err(inv(format!("volumes[{i}].mount"), "must be an absolute container path (not / or /run/secrets)"));
            }
            if !mounts.insert(v.mount.as_str()) {
                return Err(inv(format!("volumes[{i}].mount"), "is used twice"));
            }
        }
        // secrets
        let mut secret_names = BTreeSet::new();
        let mut secret_targets = BTreeSet::new();
        for (i, s) in self.secrets.iter().enumerate() {
            if !valid_name(&s.name) {
                return Err(inv(format!("secrets[{i}].name"), "must match ^[a-z][a-z0-9_]{0,62}$"));
            }
            if !secret_names.insert(s.name.as_str()) {
                return Err(inv(format!("secrets[{i}].name"), "is used twice"));
            }
            match (&s.generate, &s.ask) {
                (Some(g), None) if (SECRET_BYTES_MIN..=SECRET_BYTES_MAX).contains(&g.bytes) => {}
                (Some(_), None) => return Err(inv(format!("secrets[{i}].generate.bytes"), format!("must be {SECRET_BYTES_MIN} to {SECRET_BYTES_MAX}"))),
                (None, Some(a)) if !a.label.trim().is_empty() => {}
                (None, Some(_)) => return Err(inv(format!("secrets[{i}].ask.label"), "is required")),
                _ => return Err(inv(format!("secrets[{i}]"), "must have exactly one of generate or ask")),
            }
            if s.target().is_none() {
                return Err(inv(format!("secrets[{i}].as"), "must be env:VAR or file:/run/secrets/<name>"));
            }
            if !secret_targets.insert(s.as_.as_str()) {
                return Err(inv(format!("secrets[{i}].as"), "is used twice"));
            }
        }
        // env
        for k in self.env.keys() {
            if !valid_env_name(k) {
                return Err(inv(format!("env.{k}"), "is not a valid environment variable name"));
            }
        }
        // health
        let h = &self.health;
        let checks = h.http.is_some() as u8 + h.tcp.is_some() as u8 + h.exec.is_some() as u8;
        if checks != 1 {
            return Err(inv("health", "must have exactly one of http, tcp or exec"));
        }
        if let Some(c) = &h.http {
            port(&c.port, "health.http.port")?;
            if !c.path.starts_with('/') {
                return Err(inv("health.http.path", "must start with /"));
            }
            if !(100..=599).contains(&c.expect) {
                return Err(inv("health.http.expect", "must be an HTTP status"));
            }
        }
        if let Some(c) = &h.tcp {
            port(&c.port, "health.tcp.port")?;
        }
        if h.exec.as_ref().is_some_and(|e| e.is_empty() || e[0].is_empty()) {
            return Err(inv("health.exec", "must be a non-empty command"));
        }
        if h.interval_ms == 0 || h.timeout_ms == 0 {
            return Err(inv("health", "intervalMs and timeoutMs must be above 0"));
        }
        // depends
        let mut aliases = BTreeSet::new();
        for (i, d) in self.depends.iter().enumerate() {
            if !valid_name(&d.alias) {
                return Err(inv(format!("depends[{i}].alias"), "must match ^[a-z][a-z0-9_]{0,62}$"));
            }
            if !aliases.insert(d.alias.as_str()) {
                return Err(inv(format!("depends[{i}].alias"), "is used twice"));
            }
            if !valid_service_id(&d.service) || d.service == self.id {
                return Err(inv(format!("depends[{i}].service"), "must be another service's id"));
            }
            if VersionRange::parse(&d.version).is_none() {
                return Err(inv(format!("depends[{i}].version"), "must be a version range such as >=16 <18"));
            }
            if !valid_name(&d.needs) {
                return Err(inv(format!("depends[{i}].needs"), "must name a capability"));
            }
            for (k, v) in &d.params {
                if !valid_name(k) || !valid_param(v) {
                    return Err(inv(format!("depends[{i}].params.{k}"), "keys and values must match ^[a-z][a-z0-9_]{0,62}$"));
                }
            }
        }
        // provides
        for (cap, p) in &self.provides {
            if !valid_name(cap) {
                return Err(inv(format!("provides.{cap}"), "must name a capability"));
            }
            for (what, steps) in [("provision", &p.provision), ("deprovision", &p.deprovision)] {
                for (i, argv) in steps.iter().enumerate() {
                    let field = format!("provides.{cap}.{what}[{i}]");
                    if argv.is_empty() || argv[0].is_empty() {
                        return Err(inv(field, "must be a non-empty command"));
                    }
                    for a in argv {
                        placeholder::scan(a, Context::Provider).map_err(|error| ManifestError::Placeholder { field: field.clone(), error })?;
                    }
                }
            }
            for (k, t) in &p.outputs {
                let field = format!("provides.{cap}.outputs.{k}");
                if !valid_name(k) {
                    return Err(inv(field, "must match ^[a-z][a-z0-9_]{0,62}$"));
                }
                placeholder::scan(t, Context::Provider).map_err(|error| ManifestError::Placeholder { field, error })?;
            }
        }
        // web
        if let Some(w) = &self.web {
            port(&w.port, "web.port")?;
            if let PortRef::Name(n) = &w.port {
                if self.ports.iter().any(|p| &p.name == n && p.expose != Expose::Proxy) {
                    return Err(inv("web.port", "must name a port with expose: proxy"));
                }
            }
            if !valid_web_path(&w.path) {
                return Err(inv("web.path", "must be / or /-separated segments of letters, digits, - . _ ~"));
            }
            if w.domain != "auto" && !valid_domain(&w.domain) {
                return Err(inv("web.domain", "must be auto or a domain name"));
            }
        }
        // discover
        if let Some(d) = &self.discover {
            if !valid_service_id(&d.name) {
                return Err(inv("discover.name", "must be 2 to 63 of a-z, 0-9 and -"));
            }
            if let Some(c) = d.credentials.iter().find(|c| !secret_names.contains(c.as_str())) {
                return Err(inv("discover.credentials", format!("{c} is not a declared secret")));
            }
        }
        // resources
        if let Some(r) = &self.resources {
            if r.memory_mb == Some(0) || r.memory_min_mb == Some(0) {
                return Err(inv("resources", "memory must be above 0"));
            }
            if let (Some(max), Some(min)) = (r.memory_mb, r.memory_min_mb) {
                if min > max {
                    return Err(inv("resources.memoryMinMb", "must not be above memoryMb"));
                }
            }
            if r.cpus.is_some_and(|c| !(c > 0.0 && c.is_finite())) {
                return Err(inv("resources.cpus", "must be above 0"));
            }
        }
        // run
        if let Some(run) = &self.run {
            if let Some(c) = run.cap_add.iter().find(|c| !CAP_ALLOW.contains(&c.as_str())) {
                return Err(Refused(RefusedField::Capability(c.clone())));
            }
            if run.command.as_ref().is_some_and(|c| c.is_empty()) || run.entrypoint.as_ref().is_some_and(|c| c.is_empty()) {
                return Err(inv("run", "command and entrypoint must not be empty lists"));
            }
            if let Some(t) = run.tmpfs.iter().find(|t| !valid_container_path(t)) {
                return Err(inv("run.tmpfs", format!("{t} is not an absolute container path")));
            }
            if run.user.as_ref().is_some_and(|u| u.is_empty() || u.chars().any(|c| c.is_whitespace() || c.is_control())) {
                return Err(inv("run.user", "must be a user or uid:gid"));
            }
        }
        // placeholders in service values: syntax, context, and the secret / alias they name exist
        let check = |field: String, t: &str| -> Result<(), ManifestError> {
            for p in placeholder::scan(t, Context::Service).map_err(|error| ManifestError::Placeholder { field: field.clone(), error })? {
                let known = match &p {
                    placeholder::Placeholder::Secret(n) => secret_names.contains(n.as_str()),
                    placeholder::Placeholder::Dep { alias, .. } => aliases.contains(alias.as_str()),
                    _ => true,
                };
                if !known {
                    return Err(ManifestError::Placeholder { field, error: PlaceholderError::Unknown(p.text()) });
                }
            }
            Ok(())
        };
        for (k, v) in &self.env {
            check(format!("env.{k}"), v)?;
        }
        if let Some(run) = &self.run {
            for (what, argv) in [("command", &run.command), ("entrypoint", &run.entrypoint)] {
                for (i, a) in argv.iter().flatten().enumerate() {
                    check(format!("run.{what}[{i}]"), a)?;
                }
            }
        }
        if let Some(d) = &self.discover {
            check("discover.url".into(), &d.url)?;
        }
        Ok(())
    }

    /// The parsed `version`.
    pub fn semver(&self) -> Version {
        Version::parse(&self.version).expect("validated")
    }

    /// Whether the image lists a platform (`linux/amd64`).
    pub fn supports(&self, platform: &str) -> bool {
        self.image.platforms.iter().any(|p| p == platform)
    }

    /// `ref@digest`: what the engine pulls.
    pub fn pull_ref(&self) -> String {
        let r = &self.image.reference;
        // a tag is display text only: drop it (a `:` after the last `/`)
        let repo = match r.rfind(':') {
            Some(i) if i > r.rfind('/').unwrap_or(0) => &r[..i],
            _ => r.as_str(),
        };
        format!("{repo}@{}", self.image.digest)
    }

    pub fn is_edge(&self) -> bool {
        self.role.as_deref() == Some(ROLE_EDGE)
    }

    pub fn strategy(&self) -> Strategy {
        self.update.as_ref().map(|u| u.strategy).unwrap_or_default()
    }

    /// `update.backup`, defaulting to true when a volume has `backup: true`.
    pub fn update_backup(&self) -> bool {
        self.update.as_ref().and_then(|u| u.backup).unwrap_or_else(|| self.volumes.iter().any(|v| v.backup))
    }

    pub fn settle_ms(&self) -> u64 {
        self.update.as_ref().and_then(|u| u.settle_ms).unwrap_or(DEFAULT_SETTLE_MS)
    }

    /// Whether the image carries a publisher's cosign key (an unsigned image installs only after a warning in the plan).
    pub fn image_signed(&self) -> bool {
        self.signature.as_ref().is_some_and(|s| s.cosign.is_some())
    }
}

/// A DNS name: labels of `a-z0-9-` (1 to 63, not starting or ending with -), at least two labels, at most 253.
pub fn valid_domain(d: &str) -> bool {
    let labels: Vec<&str> = d.split('.').collect();
    d.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(|l| {
            (1..=63).contains(&l.len()) && !l.starts_with('-') && !l.ends_with('-') && l.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
}
