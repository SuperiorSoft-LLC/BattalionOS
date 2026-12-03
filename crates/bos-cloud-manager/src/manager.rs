// SPDX-License-Identifier: MPL-2.0
//! The command dispatcher: one [`CommandRequest`] in, one [`CommandResult`] out (design section 3.1). Transport free:
//! the HTTP layer only moves bytes.
//!
//! - `hello` needs no proof: version, `instanceId`, pairing state and device-set version from [`DeviceSigned`].
//! - `pair` (the one-time code) and `session` (a signed challenge) go straight to [`DeviceSigned`] (CM-B3).
//! - `health.rollback` (internal) is refused from outside.
//! - Every other op asks the [`Authorizer`] first (in production the same [`DeviceSigned`]). After that, `status` is
//!   served (runtime info and this manager's containers). The engine ops (plan, install, ...) arrive with the engine
//!   crate (CM-A2 and on): until then an authorized engine op answers `unknown-op`.
//! - `manager.update` (signed; the plan is the release manifest's sha256) verifies the release and starts the
//!   takeover of section 7.6 ([`crate::takeover`]); the accept loop then ends and `serve` lets go.

use crate::release::UpdateArgs;
use crate::state::StateDir;
use crate::takeover::{self, PrepareError, SelfRuntime};
use battalion_services_api::command::{Auth, CommandRequest, CommandResult, Hello, Op, PairArgs, SessionArgs};
use battalion_services_api::names::{LABEL_INSTANCE, LABEL_MANAGED};
use battalion_services_api::runtime::ListFilter;
use battalion_services_api::{Authorizer, ContainerRuntime, Principal, Refusal};
use battalion_services_auth::DeviceSigned;
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub struct Manager {
    state: StateDir,
    runtime: Option<Box<dyn ContainerRuntime>>,
    devices: Arc<DeviceSigned>,
    authorizer: Arc<dyn Authorizer>,
    updater: Option<Updater>,
}

/// What `manager.update` needs: the manager's own containers and the release key.
pub struct Updater {
    pub root: PathBuf,
    /// The manager's container name.
    pub name: String,
    /// `--state` as the containers see it (handed to the watchdog).
    pub state_arg: String,
    pub rt: Box<dyn SelfRuntime>,
    pub settings: takeover::Settings,
    pub release_key: Option<String>,
    /// The takeover this manager started and must let go for.
    pub pending: Mutex<Option<String>>,
}

impl Updater {
    pub fn ctx(&self) -> takeover::Ctx<'_> {
        takeover::Ctx { root: self.root.clone(), name: self.name.clone(), rt: &*self.rt, settings: self.settings.clone() }
    }
}

impl Manager {
    /// The production shape: `DeviceSigned` both holds the device set and authorizes.
    pub fn new(state: StateDir, runtime: Option<Box<dyn ContainerRuntime>>, devices: Arc<DeviceSigned>) -> Manager {
        let authorizer: Arc<dyn Authorizer> = devices.clone();
        Manager { state, runtime, devices, authorizer, updater: None }
    }

    pub fn with_updater(mut self, u: Updater) -> Manager {
        self.updater = Some(u);
        self
    }

    pub fn updater(&self) -> Option<&Updater> {
        self.updater.as_ref()
    }

    /// The takeover this manager must let go for, once `manager.update` started one.
    pub fn handover(&self) -> Option<String> {
        self.updater.as_ref().and_then(|u| u.pending.lock().ok().and_then(|p| p.clone()))
    }

    /// Settle an open takeover record in this (serving) manager's favour and write the outcome's audit line once.
    /// `my_tx`: this manager's own `--takeover-tx`.
    pub fn settle_takeover(&self, my_tx: Option<&str>) {
        let Some(u) = &self.updater else { return };
        let ctx = u.ctx();
        match takeover::reconcile(&ctx, my_tx) {
            Ok(takeover::Outcome::Audit { outcome, record }) => {
                let e = battalion_services_auth::audit::Entry {
                    at: takeover::now_ms(),
                    actor: "manager".into(),
                    op: Op::ManagerUpdate.name().into(),
                    subject: crate::release::MANAGER_ID.into(),
                    plan_sha256: Some(record.manifest_sha256.clone()),
                    outcome: outcome.into(),
                    ..Default::default()
                };
                match self.devices.audit(e) {
                    Ok(()) => {
                        crate::log(&format!("takeover {}: {outcome} ({})", record.tx, record.reason.as_deref().unwrap_or(&record.version)));
                        if let Err(e) = takeover::mark_audited(&ctx, &record.tx) {
                            crate::log(&format!("takeover {}: cannot mark audited: {e}", record.tx));
                        }
                    }
                    Err(e) => crate::log(&format!("takeover {}: audit failed: {e}", record.tx)),
                }
            }
            Ok(takeover::Outcome::Nothing) => {}
            Err(e) => crate::log(&format!("takeover: cannot settle the record: {e}")),
        }
    }

    /// The takeover was given up (`release` said no): serve on.
    pub fn clear_handover(&self) {
        if let Some(u) = &self.updater {
            if let Ok(mut p) = u.pending.lock() {
                *p = None;
            }
        }
    }

    /// Tests: another authorizer in front of the same device set.
    #[cfg(test)]
    pub fn with_authorizer(mut self, a: Arc<dyn Authorizer>) -> Manager {
        self.authorizer = a;
        self
    }

    #[cfg(test)]
    pub fn state(&self) -> &StateDir {
        &self.state
    }

    pub fn hello(&self) -> Hello {
        Hello { version: VERSION.into(), instance_id: self.devices.instance_id().into(), pairing: self.devices.pairing_state(), device_set_version: self.devices.device_set_version(), identity_key: None, identity_fingerprint: None }
    }

    pub fn handle(&self, req: &CommandRequest) -> CommandResult {
        let op = match req.op() {
            Ok(op) => op,
            Err(r) => return CommandResult::refused(r, None),
        };
        match op.auth() {
            Auth::Internal => return CommandResult::refused(Refusal::InternalOp, None),
            _ if op == Op::Hello => return CommandResult::ok(None, serde_json::to_value(self.hello()).ok()),
            Auth::PairCode => {
                return match serde_json::from_value::<PairArgs>(req.args.clone()) {
                    Ok(a) => match self.devices.pair(&a) {
                        Ok(d) => {
                            crate::log(&format!("paired: device {} ({}) is the first admin", d.id, d.name));
                            CommandResult::ok(None, serde_json::to_value(d).ok())
                        }
                        Err(r) => CommandResult::refused(r, None),
                    },
                    Err(_) => CommandResult::refused(Refusal::BadRequest, None),
                }
            }
            Auth::DeviceChallenge => {
                return match serde_json::from_value::<SessionArgs>(req.args.clone()) {
                    Ok(a) => match self.devices.session(&a) {
                        Ok(s) => CommandResult::ok(None, serde_json::to_value(s).ok()),
                        Err(r) => CommandResult::refused(r, None),
                    },
                    Err(_) => CommandResult::refused(Refusal::BadRequest, None),
                }
            }
            _ => {}
        }
        // The plan a signed op is checked against: for `manager.update`, the release manifest's sha256.
        let update = if op == Op::ManagerUpdate {
            match serde_json::from_value::<UpdateArgs>(req.args.clone()) {
                Ok(a) => Some(a),
                Err(_) => return CommandResult::refused(Refusal::BadRequest, None),
            }
        } else {
            None
        };
        let fresh_plan = update.as_ref().map(UpdateArgs::plan_sha256);
        let principal = match self.authorizer.authorize(req, &req.proof, fresh_plan.as_deref()) {
            Ok(p) => p,
            Err(r) => return CommandResult::refused(r, None),
        };
        match op {
            Op::Status => self.status(&principal),
            Op::ManagerUpdate => match update {
                Some(a) => self.manager_update(&a),
                None => CommandResult::refused(Refusal::BadRequest, None),
            },
            _ => CommandResult::refused(Refusal::UnknownOp, None),
        }
    }

    /// Verify the release, then start the takeover. The handover itself happens after this answer is sent.
    fn manager_update(&self, args: &UpdateArgs) -> CommandResult {
        let Some(u) = self.updater.as_ref() else { return CommandResult::refused(Refusal::RuntimeUnavailable, None) };
        let release = match crate::release::verify(args, u.release_key.as_deref()) {
            Ok(r) => r,
            Err(r) => {
                crate::log(&format!("manager.update refused: {}", r.code()));
                return CommandResult::refused(r, None);
            }
        };
        if self.handover().is_some() {
            return CommandResult::refused(Refusal::Busy, None);
        }
        match takeover::prepare(&u.ctx(), &release, &u.state_arg) {
            Ok(rec) => {
                crate::log(&format!("manager.update {}: takeover {} started (image {}, commit by {})", rec.version, rec.tx, rec.next_image, rec.deadline));
                if let Ok(mut p) = u.pending.lock() {
                    *p = Some(rec.tx.clone());
                }
                CommandResult::ok(None, Some(json!({"phase": "handover", "tx": rec.tx, "version": rec.version, "deadline": rec.deadline})))
            }
            Err(e) => {
                crate::log(&format!("manager.update {}: {e}", release.version));
                // A prepare that failed half way left an aborted record: audit it now.
                self.settle_takeover(None);
                let r = match e {
                    PrepareError::Busy => Refusal::Busy,
                    PrepareError::Image(_) => Refusal::DigestMismatch,
                    PrepareError::SameImage => Refusal::AlreadyInstalled,
                    PrepareError::NoSelf | PrepareError::Failed(_) => Refusal::Internal,
                };
                CommandResult::refused(r, None)
            }
        }
    }

    /// Runtime info and this manager's own containers (by label). Never a foreign container's details.
    fn status(&self, _principal: &Principal) -> CommandResult {
        let Some(rt) = self.runtime.as_ref() else { return CommandResult::refused(Refusal::RuntimeUnavailable, None) };
        let instance = match self.state.manager() {
            Ok(m) => m.instance_id,
            Err(e) => {
                crate::log(&format!("status: {e}"));
                return CommandResult::refused(Refusal::Internal, None);
            }
        };
        let info = match rt.info() {
            Ok(i) => i,
            Err(e) => {
                crate::log(&format!("status: runtime info failed: {e}"));
                return CommandResult::refused(e.refusal(), None);
            }
        };
        let filter = ListFilter { all: true, labels: [(LABEL_MANAGED.to_string(), "true".to_string()), (LABEL_INSTANCE.to_string(), instance)].into_iter().collect() };
        let containers = match rt.list(&filter) {
            Ok(c) => c,
            Err(e) => {
                crate::log(&format!("status: list failed: {e}"));
                return CommandResult::refused(e.refusal(), None);
            }
        };
        let list: Vec<_> = containers.iter().map(|c| json!({"name": c.name, "image": c.image, "status": c.status})).collect();
        CommandResult::ok(None, Some(json!({"runtime": info, "containers": list})))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use battalion_services_api::command::{PairingState, Proof};
    use battalion_services_auth::{Settings, SystemClock};

    /// A well-formed minisign public key line (not a real device's).
    pub const TEST_KEY: &str = "RWQBAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4fICEiIyQlJico";

    fn req(op: &str, proof: Proof) -> CommandRequest {
        CommandRequest { op: op.into(), subject: String::new(), args: serde_json::Value::Null, plan_sha256: None, proof }
    }

    pub fn manager(dir: &std::path::Path) -> Manager {
        let state = StateDir::open(dir).unwrap();
        let id = state.manager().unwrap().instance_id;
        let devices = Arc::new(DeviceSigned::open(dir, &id, Settings::default(), Arc::new(SystemClock)).unwrap());
        Manager::new(state, None, devices)
    }

    #[test]
    fn hello_needs_no_proof_and_names_the_instance() {
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path());
        let r = m.handle(&req("hello", Proof::None));
        assert!(r.ok);
        let h: Hello = serde_json::from_value(r.state.unwrap()).unwrap();
        assert_eq!(h.instance_id, m.state().manager().unwrap().instance_id);
        assert_eq!((h.version.as_str(), h.pairing), (VERSION, PairingState::Unpaired));
    }

    #[test]
    fn a_pinned_admin_makes_hello_paired() {
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path());
        m.devices.pin_admin(TEST_KEY, "My PC", None).unwrap();
        let h = m.hello();
        assert_eq!(h.pairing, PairingState::Paired);
        assert!(h.device_set_version > 0);
    }

    #[test]
    fn unknown_and_internal_ops_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path());
        assert_eq!(m.handle(&req("format-disk", Proof::None)).refusal(), Some(Refusal::UnknownOp));
        assert_eq!(m.handle(&req("health.rollback", Proof::None)).refusal(), Some(Refusal::InternalOp));
    }

    #[test]
    fn without_a_session_or_signature_nothing_but_hello_runs() {
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path());
        assert_eq!(m.handle(&req("status", Proof::None)).refusal(), Some(Refusal::NoSession));
        assert_eq!(m.handle(&req("status", Proof::Session { token: "x".into() })).refusal(), Some(Refusal::NoSession));
        assert!(!m.handle(&req("install", Proof::None)).ok);
        assert_eq!(m.handle(&req("pair", Proof::None)).refusal(), Some(Refusal::BadRequest));
        assert_eq!(m.handle(&req("session", Proof::None)).refusal(), Some(Refusal::BadRequest));
    }

    struct AllowAll;
    impl Authorizer for AllowAll {
        fn authorize(&self, _: &CommandRequest, _: &Proof, _: Option<&str>) -> Result<Principal, Refusal> {
            Ok(Principal::Local)
        }
    }

    #[test]
    fn status_without_a_runtime_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path()).with_authorizer(Arc::new(AllowAll));
        assert_eq!(m.handle(&req("status", Proof::None)).refusal(), Some(Refusal::RuntimeUnavailable));
        assert_eq!(m.handle(&req("install", Proof::None)).refusal(), Some(Refusal::UnknownOp));
    }
}
