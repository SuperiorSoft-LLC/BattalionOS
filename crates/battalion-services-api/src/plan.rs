// SPDX-License-Identifier: Apache-2.0
//! The plan a device is shown before it signs a write (design section 3.1 and 7.2): images, containers, networks,
//! volumes, secrets made, dependency bindings, routes, the memory fit and warnings. `planSha256` is the canonical hash
//! of this JSON ([`crate::canonical::plan_sha256`]).
//!
//! A plan holds no secret value. An `ask` secret typed by the person is covered by its sha256 (`valueSha256`), so the
//! value cannot be swapped between showing and signing.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    /// The op this plan is for (`install`, `update`...).
    pub op: String,
    /// The manager's `instanceId`.
    pub instance_id: String,
    /// The service id, container id or device id.
    pub subject: String,
    #[serde(default)]
    pub images: Vec<PlanImage>,
    #[serde(default)]
    pub containers: Vec<PlanContainer>,
    #[serde(default)]
    pub networks: Vec<String>,
    #[serde(default)]
    pub volumes: Vec<PlanVolume>,
    #[serde(default)]
    pub secrets: Vec<PlanSecret>,
    #[serde(default)]
    pub bindings: Vec<PlanBinding>,
    #[serde(default)]
    pub routes: Vec<PlanRoute>,
    /// True when the plan takes a backup before it changes anything.
    #[serde(default)]
    pub backup: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit: Option<PlanFit>,
    #[serde(default)]
    pub warnings: Vec<PlanWarning>,
    /// CM-SEC4 M2: the plan installs an older version than the one installed. Only present when true, so the hash of
    /// every other plan is unchanged; a device that signs it approved the downgrade.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub downgrade: bool,
    /// `adopt` and `release` (section 6): the containers recorded or forgotten. Empty (and absent from the hash) for
    /// every other op.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub adopt: Vec<PlanAdopt>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AdoptAction {
    /// Recorded as adopted. Nothing in Docker changes.
    Adopt,
    /// The record is forgotten. The container keeps running as it is.
    Release,
}

/// One container in an `adopt` or `release` plan. The container id is in the hash, so a container recreated between
/// showing and signing answers `plan-changed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanAdopt {
    pub container_id: String,
    pub name: String,
    /// The service id it is listed under.
    pub service: String,
    pub mode: crate::adopt::AdoptMode,
    /// `compose:<project>/<service>` or `plain`.
    pub source: String,
    #[serde(rename = "ref")]
    pub reference: String,
    /// The registry digest (`manage` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    /// Bind mounts kept as they are (container paths), flagged in the app.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub binds: Vec<String>,
    /// Env names whose values move into the manager's secrets file (`manage` only). Never the values.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<String>,
    pub action: AdoptAction,
}

impl Plan {
    /// `planSha256`.
    pub fn sha256(&self) -> String {
        crate::canonical::plan_sha256(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanImage {
    pub service: String,
    #[serde(rename = "ref")]
    pub reference: String,
    pub digest: String,
    /// Whether the manifest names a cosign key. An unsigned image adds a warning.
    pub signed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContainerAction {
    Create,
    Recreate,
    Start,
    Stop,
    Rename,
    Remove,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanContainer {
    pub name: String,
    pub service: String,
    pub version: String,
    pub action: ContainerAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VolumeAction {
    Create,
    Keep,
    Delete,
    Restore,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanVolume {
    pub name: String,
    pub action: VolumeAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SecretAction {
    Generate,
    Ask,
    Keep,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanSecret {
    pub service: String,
    pub name: String,
    pub action: SecretAction,
    /// For `ask`: sha256 of the value the person typed. Never the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_sha256: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BindingAction {
    Provision,
    Keep,
    Deprovision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanBinding {
    pub dependent: String,
    pub alias: String,
    pub provider: String,
    #[serde(default)]
    pub params: BTreeMap<String, String>,
    pub action: BindingAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanRoute {
    pub service: String,
    pub domain: String,
    pub path: String,
    pub upstream: String,
}

/// The memory fit check: the sum of `memoryMinMb` against the target's free memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanFit {
    pub need_mb: u64,
    pub free_mb: u64,
    pub ok: bool,
}

/// A warning shown with the plan and covered by its hash (so a device approved it knowingly).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanWarning {
    pub code: String,
    pub message: String,
}

/// Warning codes the engine uses. Each has one sentence.
pub mod warnings {
    pub const UNSIGNED_IMAGE: (&str, &str) = ("unsigned-image", "this image is not signed by its publisher; the digest is pinned");
    pub const LOW_MEMORY: (&str, &str) = ("low-memory", "the server is short of memory for this; it may run slowly");
    pub const STATE_SCHEMA_UP: (&str, &str) = ("state-schema-up", "this update changes the data format; a backup is taken first and the old version cannot read the new data");
    pub const RESTORE_DATA: (&str, &str) = ("restore-data", "the data goes back to the backup taken before the update; the current data is backed up first");
    pub const DELETE_DATA: (&str, &str) = ("delete-data", "this removes the service's data volumes; it cannot be undone");
    pub const COMPOSE_FIGHT: (&str, &str) = ("compose-fight", "once managed, running docker compose up for this project will fight the manager; use one or the other");
    pub const BIND_MOUNT: (&str, &str) = ("bind-mount", "this container mounts host paths; they are kept as they are");
    pub const ENV_TO_SECRETS: (&str, &str) = ("env-to-secrets", "the container's environment values are copied into the manager's secrets file");
    /// CM-SEC4 L2: an adopted `manage` container's command, entrypoint and labels are recorded to recreate it.
    pub const ARGS_IN_STATE: (&str, &str) = ("args-in-state", "the container's command, entrypoint and labels are kept in plain text in the manager's state to recreate it; a secret passed there is stored there too (move it to an environment value, which goes to the secrets file)");
    /// CM-SEC4 M2.
    pub const DOWNGRADE: (&str, &str) = ("downgrade", "this goes back to an older version than the one installed");
    /// CM-SEC4 M3: the installed version's image was signed, the new one is not.
    pub const SIGNATURE_REMOVED: (&str, &str) = ("signature-removed", "the installed version's image is signed by its publisher, this one is not signed at all");
    /// CM-SEC4 M3: the image is signed by another key than the installed version's.
    pub const KEY_CHANGED: (&str, &str) = ("key-changed", "this version's image is signed by a different publisher key than the installed one");
}
