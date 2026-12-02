// SPDX-License-Identifier: Apache-2.0
//! Labels and object names (design section 7.1). A container or volume with our name but another `instance` label, or
//! no label, is never touched: it is a conflict.

use crate::runtime::Labels;

pub const LABEL_MANAGED: &str = "org.battalionos.managed";
pub const LABEL_INSTANCE: &str = "org.battalionos.instance";
pub const LABEL_SERVICE: &str = "org.battalionos.service";
pub const LABEL_VERSION: &str = "org.battalionos.version";
pub const LABEL_RID: &str = "org.battalionos.rid";

/// The edge network: caddy and every service with a `proxy` port.
pub const NETWORK_EDGE: &str = "bos-edge";
/// The headless manager's container, state volume and backups volume.
pub const MANAGER_CONTAINER: &str = "battalion-cloud-manager";
pub const MANAGER_STATE_VOLUME: &str = "battalion-manager-state";
pub const BACKUPS_VOLUME: &str = "battalion-backups";
/// The manager's loopback port default (`services.managerPort`).
pub const DEFAULT_MANAGER_PORT: u16 = 18995;

/// The labels every object the manager creates carries.
pub fn labels(instance_id: &str, service: &str, version: &str, rid: &str) -> Labels {
    [(LABEL_MANAGED, "true"), (LABEL_INSTANCE, instance_id), (LABEL_SERVICE, service), (LABEL_VERSION, version), (LABEL_RID, rid)]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// Whether an object's labels say this manager owns it.
pub fn owned_by(labels: &Labels, instance_id: &str) -> bool {
    labels.get(LABEL_MANAGED).map(String::as_str) == Some("true") && labels.get(LABEL_INSTANCE).map(String::as_str) == Some(instance_id)
}

/// `bos-<id>`.
pub fn container(id: &str) -> String {
    format!("bos-{id}")
}
/// `bos-<id>-next`, during a parallel update.
pub fn container_next(id: &str) -> String {
    format!("bos-{id}-next")
}
/// `bos-<id>-prev`, the kept copy for a manual rollback.
pub fn container_prev(id: &str) -> String {
    format!("bos-{id}-prev")
}
/// `bos-<id>-<volume>`.
pub fn volume(id: &str, volume: &str) -> String {
    format!("bos-{id}-{volume}")
}
/// `bos-<id>-secrets`, mounted read-only at `/run/secrets`.
pub fn secrets_volume(id: &str) -> String {
    format!("bos-{id}-secrets")
}
/// `bos-<provider>`: one provider instance and its dependents.
pub fn provider_network(provider: &str) -> String {
    format!("bos-{provider}")
}
/// The id of an own (not shared) provider instance: `<service>-<dependent>`.
pub fn own_provider_id(service: &str, dependent: &str) -> String {
    format!("{service}-{dependent}")
}
