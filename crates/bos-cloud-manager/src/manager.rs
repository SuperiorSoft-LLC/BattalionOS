// SPDX-License-Identifier: MPL-2.0
//! The command dispatcher: one [`CommandRequest`] in, one [`CommandResult`] out (design section 3.1). Transport free:
//! the HTTP layer only moves bytes.
//!
//! - `hello` needs no proof.
//! - `health.rollback` (internal) is refused from outside.
//! - Every other op asks the [`Authorizer`] first. Until `DeviceSigned` (CM-B3) is wired in, the binary runs
//!   [`Unpaired`], which grants nothing, so a fresh manager answers only `hello`.
//! - `status` is served after authorization (runtime info and this manager's containers). The engine ops (plan,
//!   install, ...) come with the engine crate (CM-A2 and on): until then an authorized engine op answers `unknown-op`.

use crate::state::StateDir;
use battalion_services_api::command::{Auth, CommandRequest, CommandResult, Op, Proof};
use battalion_services_api::names::{LABEL_INSTANCE, LABEL_MANAGED};
use battalion_services_api::runtime::ListFilter;
use battalion_services_api::{Authorizer, ContainerRuntime, Principal, Refusal};
use serde_json::json;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The authorizer of a manager no device has paired with yet: every proof is refused with the code a client acts on.
pub struct Unpaired;

impl Authorizer for Unpaired {
    fn authorize(&self, cmd: &CommandRequest, proof: &Proof, _plan_sha256: Option<&str>) -> Result<Principal, Refusal> {
        let op = cmd.op()?;
        Err(match (op.auth(), proof) {
            (Auth::PairCode, _) => Refusal::BadPairCode,
            (_, Proof::Signed { .. }) => Refusal::UnknownDevice,
            (_, Proof::Api { .. }) => Refusal::NotAllowed,
            _ if op.is_signed() => Refusal::SignatureRequired,
            _ => Refusal::NoSession,
        })
    }
}

pub struct Manager {
    state: StateDir,
    runtime: Option<Box<dyn ContainerRuntime>>,
    authorizer: Box<dyn Authorizer>,
}

impl Manager {
    pub fn new(state: StateDir, runtime: Option<Box<dyn ContainerRuntime>>, authorizer: Box<dyn Authorizer>) -> Manager {
        Manager { state, runtime, authorizer }
    }

    #[cfg(test)]
    pub fn state(&self) -> &StateDir {
        &self.state
    }

    pub fn handle(&self, req: &CommandRequest) -> CommandResult {
        let op = match req.op() {
            Ok(op) => op,
            Err(r) => return CommandResult::refused(r, None),
        };
        if op.auth() == Auth::Internal {
            return CommandResult::refused(Refusal::InternalOp, None);
        }
        if op == Op::Hello {
            return match self.state.hello(VERSION) {
                Ok(h) => CommandResult::ok(None, serde_json::to_value(h).ok()),
                Err(e) => internal("hello", &e),
            };
        }
        let principal = match self.authorizer.authorize(req, &req.proof, None) {
            Ok(p) => p,
            Err(r) => return CommandResult::refused(r, None),
        };
        match op {
            Op::Status => self.status(&principal),
            _ => CommandResult::refused(Refusal::UnknownOp, None),
        }
    }

    /// Runtime info and this manager's own containers (by label). Never a foreign container's details.
    fn status(&self, _principal: &Principal) -> CommandResult {
        let Some(rt) = self.runtime.as_ref() else { return CommandResult::refused(Refusal::RuntimeUnavailable, None) };
        let instance = match self.state.manager() {
            Ok(m) => m.instance_id,
            Err(e) => return internal("status", &e),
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

/// An internal failure: the detail goes to the log, the client sees only the fixed sentence.
fn internal(what: &str, e: &dyn std::fmt::Display) -> CommandResult {
    crate::log(&format!("{what}: {e}"));
    CommandResult::refused(Refusal::Internal, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use battalion_services_api::command::Hello;

    fn req(op: &str, proof: Proof) -> CommandRequest {
        CommandRequest { op: op.into(), subject: String::new(), args: serde_json::Value::Null, plan_sha256: None, proof }
    }

    fn manager(dir: &std::path::Path) -> Manager {
        Manager::new(StateDir::open(dir).unwrap(), None, Box::new(Unpaired))
    }

    #[test]
    fn hello_needs_no_proof_and_names_the_instance() {
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path());
        let r = m.handle(&req("hello", Proof::None));
        assert!(r.ok);
        let h: Hello = serde_json::from_value(r.state.unwrap()).unwrap();
        assert_eq!(h.instance_id, m.state().manager().unwrap().instance_id);
        assert_eq!(h.version, VERSION);
    }

    #[test]
    fn unknown_and_internal_ops_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path());
        assert_eq!(m.handle(&req("format-disk", Proof::None)).refusal(), Some(Refusal::UnknownOp));
        assert_eq!(m.handle(&req("health.rollback", Proof::None)).refusal(), Some(Refusal::InternalOp));
    }

    #[test]
    fn an_unpaired_manager_grants_nothing_but_hello() {
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path());
        assert_eq!(m.handle(&req("status", Proof::None)).refusal(), Some(Refusal::NoSession));
        assert_eq!(m.handle(&req("status", Proof::Session { token: "x".into() })).refusal(), Some(Refusal::NoSession));
        assert_eq!(m.handle(&req("install", Proof::None)).refusal(), Some(Refusal::SignatureRequired));
        let signed = Proof::Signed { device_id: "d".into(), rid: "r".into(), at: 1, nonce: "n".into(), signature: "s".into() };
        assert_eq!(m.handle(&req("install", signed)).refusal(), Some(Refusal::UnknownDevice));
        assert_eq!(m.handle(&req("pair", Proof::None)).refusal(), Some(Refusal::BadPairCode));
        let api = Proof::Api { rid: "r".into(), at: 1, nonce: "n".into(), signature: "s".into() };
        assert_eq!(m.handle(&req("api.stop", api)).refusal(), Some(Refusal::NotAllowed));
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
        let m = Manager::new(StateDir::open(dir.path()).unwrap(), None, Box::new(AllowAll));
        assert_eq!(m.handle(&req("status", Proof::None)).refusal(), Some(Refusal::RuntimeUnavailable));
        assert_eq!(m.handle(&req("install", Proof::None)).refusal(), Some(Refusal::UnknownOp));
    }
}
