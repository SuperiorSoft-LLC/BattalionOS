// SPDX-License-Identifier: Apache-2.0
//! `Authorizer`: who may run a command (design section 1.1). The embedded form trusts the OS (`LocalTrust`); the
//! headless form checks device signatures (`DeviceSigned`, section 4.3). Both implementations live in
//! `battalion-services`; the trait signature lives here so the engine, the desktop and the headless binary agree.

use crate::command::{CommandRequest, Proof, Role};
use crate::refusal::Refusal;

/// Who a command runs as. Written as the audit `actor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal {
    /// The OS itself (embedded form).
    Local,
    /// A paired device.
    Device { id: String, role: Role },
    /// The WebServices control key (phase D).
    Api,
    /// The engine's own automatic rollback.
    Engine,
}

impl Principal {
    /// The audit `actor` text.
    pub fn actor(&self) -> String {
        match self {
            Principal::Local => "local".into(),
            Principal::Device { id, .. } => id.clone(),
            Principal::Api => "api".into(),
            Principal::Engine => "engine".into(),
        }
    }
}

/// Who may run a command. `plan_sha256` is the hash of a fresh plan for write ops (check 7, `plan-changed`), `None`
/// for reads. A refusal is one of the fixed [`Refusal`] codes; the caller audits it.
pub trait Authorizer: Send + Sync {
    fn authorize(&self, cmd: &CommandRequest, proof: &Proof, plan_sha256: Option<&str>) -> Result<Principal, Refusal>;
}
