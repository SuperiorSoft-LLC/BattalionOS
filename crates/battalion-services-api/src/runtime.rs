// SPDX-License-Identifier: Apache-2.0
//! `ContainerRuntime`: everything the engine asks of Docker (design section 1.1). One implementation talks to the
//! Docker Engine API (`battalion-docker`); a fake runs every unit test. The design lists the trait under
//! `battalion-services`; its signature lives here so the engine and the Docker client can be built in parallel.
//!
//! No I/O here: only the trait and its data types. A [`ContainerSpec`] cannot express a privileged container, a host
//! namespace, a device or a bind mount: volumes are named volumes only, and `capDrop: ALL` is always applied.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub type Labels = BTreeMap<String, String>;
/// An image digest, `sha256:<64 hex>`.
pub type Digest = String;

/// Why a runtime call failed. `message` is for the log, never for a client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeError {
    pub kind: RuntimeErrorKind,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeErrorKind {
    /// Docker is not reachable (no socket, the daemon is down).
    Unavailable,
    NotFound,
    /// A name is taken.
    Conflict,
    /// The pulled image does not match the asked digest.
    DigestMismatch,
    /// The registry refused (auth, rate limit, missing image).
    Registry,
    Timeout,
    Other,
}

impl RuntimeError {
    pub fn new(kind: RuntimeErrorKind, message: impl Into<String>) -> RuntimeError {
        RuntimeError { kind, message: message.into() }
    }

    /// The refusal a client sees for this failure.
    pub fn refusal(&self) -> crate::Refusal {
        use crate::Refusal;
        match self.kind {
            RuntimeErrorKind::Unavailable => Refusal::RuntimeUnavailable,
            RuntimeErrorKind::DigestMismatch => Refusal::DigestMismatch,
            RuntimeErrorKind::Conflict => Refusal::NameConflict,
            _ => Refusal::Internal,
        }
    }
}

impl std::fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.message)
    }
}
impl std::error::Error for RuntimeError {}

pub type Result<T> = std::result::Result<T, RuntimeError>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeInfo {
    /// `linux`.
    pub os: String,
    /// `amd64` or `arm64` (a manifest platform is `<os>/<arch>`).
    pub arch: String,
    pub total_memory_mb: u64,
    pub engine_version: String,
}

impl RuntimeInfo {
    /// `linux/amd64`: what a manifest's `image.platforms` must list.
    pub fn platform(&self) -> String {
        format!("{}/{}", self.os, self.arch)
    }
}

/// An image to pull: always by digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageRef {
    /// The repository (`ghcr.io/superiorsoft-llc/starbase`), no tag, no digest.
    pub repository: String,
    pub digest: Digest,
}

impl ImageRef {
    /// `repository@digest`.
    pub fn pull_ref(&self) -> String {
        format!("{}@{}", self.repository, self.digest)
    }
}

/// Registry credentials for a private image. Never logged.
#[derive(Clone, PartialEq, Eq)]
pub struct RegistryAuth {
    pub server: String,
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for RegistryAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RegistryAuth {{ server: {:?}, username: {:?}, password: <hidden> }}", self.server, self.username)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListFilter {
    /// Include stopped containers.
    pub all: bool,
    /// Every label must match (`key` → `value`; an empty value matches any value).
    pub labels: Labels,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContainerStatus {
    Created,
    Running,
    Paused,
    Restarting,
    Exited,
    Dead,
    Removing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HealthStatus {
    None,
    Starting,
    Healthy,
    Unhealthy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerView {
    pub id: String,
    pub name: String,
    pub image: String,
    pub status: ContainerStatus,
    pub labels: Labels,
}

/// What the engine reads back from one container (adoption reads mounts and ports; health reads `health`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContainerInspect {
    pub id: String,
    pub name: String,
    pub image: String,
    pub image_digest: Option<Digest>,
    pub status: ContainerStatus,
    pub health: HealthStatus,
    pub exit_code: Option<i64>,
    pub labels: Labels,
    pub env: Vec<String>,
    pub mounts: Vec<MountView>,
    pub ports: Vec<PortView>,
    pub networks: Vec<String>,
    pub restart_count: u64,
    /// The image's `RepoDigests` (`repo@sha256:...`). Empty for an image built or loaded locally: such a container can
    /// only be adopted as `watch` (section 6).
    #[serde(default)]
    pub repo_digests: Vec<String>,
    /// Docker's `Created` (RFC 3339), as Docker gives it.
    #[serde(default)]
    pub created: String,
    /// What the container asked of the host. Adoption reads it; the engine never creates any of it.
    #[serde(default)]
    pub host: HostView,
    #[serde(default)]
    pub command: Option<Vec<String>>,
    #[serde(default)]
    pub entrypoint: Option<Vec<String>>,
    #[serde(default)]
    pub user: Option<String>,
}

/// The host side of a container made outside the engine (adoption, section 6).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostView {
    #[serde(default)]
    pub privileged: bool,
    /// `bridge`, `host`, `none`, `container:<id>` or a network name.
    #[serde(default)]
    pub network_mode: String,
    #[serde(default)]
    pub pid_mode: String,
    #[serde(default)]
    pub ipc_mode: String,
    /// Whether host devices are mapped in.
    #[serde(default)]
    pub devices: bool,
    #[serde(default)]
    pub cap_add: Vec<String>,
    /// `no`, `always`, `unless-stopped` or `on-failure` (empty: Docker's default, `no`).
    #[serde(default)]
    pub restart_policy: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountView {
    /// `volume`, `bind` or `tmpfs`. An adopted container may keep its binds; the engine never creates one.
    pub kind: String,
    pub source: String,
    pub target: String,
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortView {
    pub container: u16,
    pub protocol: String,
    pub host_ip: Option<String>,
    pub host_port: Option<u16>,
}

/// How a port is published on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Publish {
    /// `127.0.0.1:<host_port>`, or an automatic port when `host_port` is 0.
    Loopback,
    /// All interfaces (the edge service only).
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortSpec {
    pub container: u16,
    pub protocol: crate::manifest::Protocol,
    /// `None`: not published (reached on a network).
    pub publish: Option<Publish>,
    pub host_port: u16,
}

/// A named volume mount.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeMount {
    pub volume: String,
    pub target: String,
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthcheckSpec {
    /// Docker's `HEALTHCHECK` test, e.g. `["CMD", "pg_isready", "-U", "postgres"]`.
    pub test: Vec<String>,
    pub interval_ms: u64,
    pub timeout_ms: u64,
    pub retries: u32,
    pub start_period_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RestartPolicy {
    No,
    UnlessStopped,
}

/// Everything `create` makes. Built by the engine from a manifest, filled placeholders, labels and limits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContainerSpec {
    pub name: String,
    pub image: ImageRef,
    pub labels: Labels,
    pub env: BTreeMap<String, String>,
    pub command: Option<Vec<String>>,
    pub entrypoint: Option<Vec<String>>,
    pub user: Option<String>,
    pub ports: Vec<PortSpec>,
    pub volumes: Vec<VolumeMount>,
    pub tmpfs: Vec<String>,
    /// The first network is joined at create, the rest after.
    pub networks: Vec<String>,
    /// A network alias (the service id), so dependents reach it by name.
    pub network_alias: Option<String>,
    pub memory_mb: Option<u64>,
    pub cpus: Option<f64>,
    /// Only names from [`crate::manifest::CAP_ALLOW`]. `ALL` is always dropped.
    pub cap_add: Vec<String>,
    pub read_only_root: bool,
    pub restart: RestartPolicy,
    pub healthcheck: Option<HealthcheckSpec>,
    pub stop_timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecResult {
    pub exit_code: i64,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogOptions {
    /// Ms since the epoch.
    pub since: Option<u64>,
    pub tail: Option<u64>,
    pub follow: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogSource {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    pub at: u64,
    pub source: LogSource,
    pub text: String,
}

/// A stream of log lines. Ends when the container stops (with `follow`) or the history is read.
pub type LogStream = Box<dyn Iterator<Item = Result<LogLine>> + Send>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Die,
    HealthStatus,
    Oom,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeEvent {
    pub kind: EventKind,
    pub container_id: String,
    pub labels: Labels,
    /// For `health_status`: the new status.
    pub health: Option<HealthStatus>,
    pub exit_code: Option<i64>,
    pub at: u64,
}

/// The runtime's event stream (die, health_status, oom).
pub type EventStream = Box<dyn Iterator<Item = Result<RuntimeEvent>> + Send>;

/// Whether `ensure_volume` made the volume (the transaction removes only volumes it made).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeCreated {
    pub created: bool,
}

/// Everything the engine asks of Docker.
pub trait ContainerRuntime: Send + Sync {
    /// os, arch, total memory, engine version.
    fn info(&self) -> Result<RuntimeInfo>;
    /// By digest only; answers the digest pulled (the engine refuses a mismatch).
    fn pull(&self, image: &ImageRef, auth: Option<&RegistryAuth>) -> Result<Digest>;
    /// Whether a registry serves exactly this `repository@digest` (asks the registry, pulls nothing). `false` when the
    /// registry says no or refuses (unknown or private repository, no network to it). Adoption asks it before `manage`:
    /// a local image still has `RepoDigests` under the containerd image store, so their presence proves nothing.
    fn registry_has(&self, image: &ImageRef, auth: Option<&RegistryAuth>) -> Result<bool>;
    /// All, or by label.
    fn list(&self, filter: &ListFilter) -> Result<Vec<ContainerView>>;
    fn inspect(&self, id: &str) -> Result<ContainerInspect>;
    /// Answers the container id.
    fn create(&self, spec: &ContainerSpec) -> Result<String>;
    /// Refuses (`Conflict`) a container without the managed label, like every call below that acts on a container.
    fn start(&self, id: &str) -> Result<()>;
    fn stop(&self, id: &str, timeout_ms: u64) -> Result<()>;
    /// Start a container the engine recorded as a `watch` adoption (CLOUD-MANAGER section 6: start, stop and restart
    /// are offered, nothing else). It has no managed label, so this is the only call that reaches a foreign container;
    /// the engine calls it only after reading the adoption record.
    fn start_watched(&self, id: &str) -> Result<()>;
    /// Stop a `watch` adoption; see [`ContainerRuntime::start_watched`].
    fn stop_watched(&self, id: &str, timeout_ms: u64) -> Result<()>;
    /// Never removes volumes.
    fn remove(&self, id: &str) -> Result<()>;
    fn rename(&self, id: &str, name: &str) -> Result<()>;
    /// An argv, never a shell. Managed containers only (a `watch` adoption is never exec'd into).
    fn exec(&self, id: &str, cmd: &[String], timeout_ms: u64) -> Result<ExecResult>;
    /// Extract a tar archive at `path` in the container. Managed containers only.
    fn put_archive(&self, id: &str, path: &str, tar: &[u8]) -> Result<()>;
    fn logs(&self, id: &str, opts: &LogOptions) -> Result<LogStream>;
    /// die, health_status, oom.
    fn events(&self) -> Result<EventStream>;
    fn ensure_network(&self, name: &str, internal: bool) -> Result<()>;
    /// Tells whether it was new.
    fn ensure_volume(&self, name: &str, labels: &Labels) -> Result<VolumeCreated>;
    /// Only called for a volume this transaction created.
    fn remove_volume(&self, name: &str) -> Result<()>;
}
