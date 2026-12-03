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
}
