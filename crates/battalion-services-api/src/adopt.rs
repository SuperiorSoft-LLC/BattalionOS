// SPDX-License-Identifier: Apache-2.0
//! Adoption of existing containers (design section 6): the `adoptable.list` answer, `adopt` arguments, the record kept
//! in `installed.json` and the adopted manifest a `manage` adoption writes. No I/O here.
//!
//! Adoption touches nothing in Docker: Docker cannot add labels to a running container, so the manager records the
//! container id. The managed labels appear only when the manager first recreates the container (a later update).

use crate::runtime::{ContainerStatus, HealthStatus, Labels, MountView, PortView};
use serde::{Deserialize, Serialize};

/// The labels `docker compose` puts on every container it makes.
pub const COMPOSE_PROJECT: &str = "com.docker.compose.project";
pub const COMPOSE_SERVICE: &str = "com.docker.compose.service";
/// An `adopt` subject that names a whole compose project: `compose:<project>`.
pub const COMPOSE_SUBJECT_PREFIX: &str = "compose:";
/// `source` of a container that is not in a compose project.
pub const SOURCE_PLAIN: &str = "plain";
/// The adopted manifest's schema.
pub const ADOPTED_SCHEMA: u32 = 1;

/// `watch`: status, logs, start, stop, restart; never recreated. `manage`: an adopted manifest is written and the
/// manager may later recreate the container for update, configure and rollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AdoptMode {
    Watch,
    Manage,
}

impl AdoptMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            AdoptMode::Watch => "watch",
            AdoptMode::Manage => "manage",
        }
    }
}

/// Why a container can only be watched. Each has a fixed code the app shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WatchOnlyReason {
    Privileged,
    DockerSocket,
    HostNetwork,
    HostPid,
    HostIpc,
    Devices,
    /// The image was built or loaded locally: no `RepoDigests`, so it cannot be pinned for a recreate.
    NoRegistryDigest,
}

/// A compose project's labels on one container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposeRef {
    pub project: String,
    pub service: String,
}

impl ComposeRef {
    pub fn from_labels(labels: &Labels) -> Option<ComposeRef> {
        let project = labels.get(COMPOSE_PROJECT).filter(|p| !p.is_empty())?;
        let service = labels.get(COMPOSE_SERVICE).cloned().unwrap_or_default();
        Some(ComposeRef { project: project.clone(), service })
    }

    /// `compose:<project>/<service>`.
    pub fn source(&self) -> String {
        format!("{COMPOSE_SUBJECT_PREFIX}{}/{}", self.project, self.service)
    }
}

/// One unmanaged container, read-only. Env values are never included, only their names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdoptableContainer {
    pub id: String,
    pub name: String,
    /// The image as the container names it (a tag, or `repo@digest`).
    pub image: String,
    pub repo_digests: Vec<String>,
    pub state: ContainerStatus,
    pub health: HealthStatus,
    pub ports: Vec<PortView>,
    pub mounts: Vec<MountView>,
    pub networks: Vec<String>,
    pub created: String,
    pub env_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compose: Option<ComposeRef>,
    /// Empty: `manage` is offered. Otherwise only `watch`.
    #[serde(default)]
    pub watch_only: Vec<WatchOnlyReason>,
}

/// Containers sharing `com.docker.compose.project`: shown together and adoptable together (`compose:<project>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposeGroup {
    pub project: String,
    /// Container ids, sorted by name.
    pub containers: Vec<String>,
    /// Whether every member can be managed (otherwise the group can only be watched).
    pub manageable: bool,
}

/// The `adoptable.list` answer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdoptableList {
    pub containers: Vec<AdoptableContainer>,
    pub groups: Vec<ComposeGroup>,
}

/// `adopt` args. The subject is a container id or name, or `compose:<project>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdoptArgs {
    pub mode: AdoptMode,
}

/// `installed.json`'s `adopted` (section 6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdoptedRecord {
    pub container_id: String,
    /// The container's own name at adopt time (kept until the first recreate).
    pub container_name: String,
    pub mode: AdoptMode,
    pub adopted_at: u64,
    /// `compose:<project>/<service>` or `plain`.
    pub source: String,
}

impl AdoptedRecord {
    /// The compose project this container came from, if any.
    pub fn compose_project(&self) -> Option<&str> {
        self.source.strip_prefix(COMPOSE_SUBJECT_PREFIX).and_then(|s| s.split_once('/')).map(|(p, _)| p)
    }
}

/// The image of an adopted `manage` container: pinned by the registry digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdoptedImage {
    /// The repository, no tag, no digest.
    #[serde(rename = "ref")]
    pub reference: String,
    pub digest: String,
}

/// `services/<id>/adopted.json`: what a `manage` adoption read from `inspect`, enough to recreate the container.
/// It is not a `service.json`: binds and the original networks are kept as they are (section 6 relaxes exactly those
/// fields). Env values are not here; they are in the service's secrets file under the same names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdoptedManifest {
    pub schema: u32,
    pub id: String,
    pub container_name: String,
    pub image: AdoptedImage,
    #[serde(default)]
    pub ports: Vec<PortView>,
    /// Volumes and binds as they are.
    #[serde(default)]
    pub mounts: Vec<MountView>,
    /// Env names; the values are in `secrets/<id>.json`.
    #[serde(default)]
    pub env: Vec<String>,
    #[serde(default)]
    pub restart: String,
    #[serde(default)]
    pub networks: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// The container's labels (compose labels included), carried to the recreate.
    #[serde(default)]
    pub labels: Labels,
}

impl AdoptedManifest {
    /// The bind mounts it keeps (flagged in the app).
    pub fn binds(&self) -> impl Iterator<Item = &MountView> {
        self.mounts.iter().filter(|m| m.kind == "bind")
    }
}
