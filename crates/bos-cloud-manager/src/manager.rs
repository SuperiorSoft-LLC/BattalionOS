// SPDX-License-Identifier: MPL-2.0
//! The command dispatcher: one [`CommandRequest`] in, one [`CommandResult`] out (design section 3.1). Transport free:
//! the HTTP layer only moves bytes.
//!
//! - `hello` needs no proof: version, `instanceId`, pairing state and device-set version from [`DeviceSigned`].
//! - `pair` (the one-time code) and `session` (a signed challenge) go straight to [`DeviceSigned`] (CM-B3).
//! - `health.rollback` (internal) is refused from outside.
//! - Every other op asks the [`Authorizer`] first (in production the same [`DeviceSigned`]). After that, `status` is
//!   served (runtime info and this manager's containers).
//! - CM-B4: `services.list`, `plan`, `logs` (session) and `install`, `remove` (signed, over a fresh plan's hash) run on
//!   the engine ([`crate::services`]); CM-E2E-1 adds `update`, `rollback` (signed). Any other engine op answers
//!   `unknown-op` until its slice.
//! - `manager.update` (signed; the plan is the release manifest's sha256) verifies the release and starts the
//!   takeover of section 7.6 ([`crate::takeover`]); the accept loop then ends and `serve` lets go.
//! - `settings.set` (signed, admin only; the plan is the sha256 of `{key, value}`, CM-A7b) changes one manager setting
//!   of `battalion_services_api::settings::SETTABLE` in `manager.json` and audits the outcome. A new
//!   `managerReleaseKey` is used by the next `manager.update` without a restart.

use crate::release::UpdateArgs;
use crate::services::Services;
use crate::state::StateDir;
use crate::takeover::{self, PrepareError, SelfRuntime};
use battalion_services::state::StateStore;
use battalion_services_api::command::{Auth, CommandRequest, CommandResult, Hello, Op, PairArgs, SessionArgs};
use battalion_services_api::names::{LABEL_INSTANCE, LABEL_MANAGED};
use battalion_services_api::runtime::ListFilter;
use battalion_services_api::settings::SettingsSetArgs;
use battalion_services_api::{Authorizer, ContainerRuntime, Principal, Refusal};
use battalion_services_auth::DeviceSigned;
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub struct Manager {
    state: StateDir,
    /// CM-B4: the engine's view of the same `/state` root.
    store: StateStore,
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
    pub fn new(state: StateDir, runtime: Option<Box<dyn ContainerRuntime>>, devices: Arc<DeviceSigned>) -> std::io::Result<Manager> {
        let authorizer: Arc<dyn Authorizer> = devices.clone();
        let store = StateStore::open(state.root())?;
        Ok(Manager { state, store, runtime, devices, authorizer, updater: None })
    }

    /// The engine over the runtime, when there is one.
    fn services(&self) -> Option<Services<'_>> {
        self.runtime.as_deref().map(|rt| Services { rt, store: &self.store })
    }

    /// CM-B4: settle an engine transaction a crash left open (once, at start).
    pub fn recover(&self) {
        if let Some(s) = self.services() {
            s.recover();
        }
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
        // `settings.set`: the plan is the sha256 of `{key, value}`; a key or value that can never be set is refused before
        // the signature is checked, so no nonce is spent on it.
        let setting = if op == Op::SettingsSet {
            match serde_json::from_value::<SettingsSetArgs>(req.args.clone()) {
                Ok(a) => match a.validate() {
                    Ok(v) => Some((a, v)),
                    Err(r) => return CommandResult::refused(r, None),
                },
                Err(_) => return CommandResult::refused(Refusal::BadRequest, None),
            }
        } else {
            None
        };
        // A signed engine op is checked against a fresh plan's hash (check 7); no runtime, no plan, refused.
        let fresh_plan = match op {
            Op::Install | Op::Remove | Op::Update | Op::Rollback => self.services().and_then(|s| s.fresh_sha(req, op)),
            _ => update.as_ref().map(UpdateArgs::plan_sha256).or_else(|| setting.as_ref().map(|(a, _)| a.plan_sha256())),
        };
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
            Op::SettingsSet => match setting {
                Some((a, v)) => self.settings_set(&principal, req, &a, v),
                None => CommandResult::refused(Refusal::BadRequest, None),
            },
            Op::ServicesList | Op::Plan | Op::Logs | Op::Install | Op::Remove | Op::Update | Op::Rollback => match self.services() {
                None => CommandResult::refused(Refusal::RuntimeUnavailable, None),
                Some(s) => match op {
                    Op::ServicesList => s.list(),
                    Op::Plan => s.plan(req),
                    Op::Logs => s.logs(req),
                    _ => s.apply(req, op, &principal),
                },
            },
            _ => CommandResult::refused(Refusal::UnknownOp, None),
        }
    }

    /// Store the setting (already validated and authorized; the authorizer wrote the `authorized` line) and audit the
    /// outcome.
    fn settings_set(&self, principal: &Principal, req: &CommandRequest, args: &SettingsSetArgs, value: Option<serde_json::Value>) -> CommandResult {
        let r = self.state.set_setting(&args.key, value.clone());
        let rid = match &req.proof {
            battalion_services_api::Proof::Signed { rid, .. } => Some(rid.clone()),
            _ => None,
        };
        let e = battalion_services_auth::audit::Entry {
            at: takeover::now_ms(),
            actor: principal.actor(),
            op: Op::SettingsSet.name().into(),
            subject: args.key.clone(),
            rid,
            plan_sha256: Some(args.plan_sha256()),
            outcome: if r.is_ok() { battalion_services_auth::audit::DONE.into() } else { "failed".into() },
            refusal: r.as_ref().err().map(|_| Refusal::Internal.code().to_string()),
        };
        if let Err(e) = self.devices.audit(e) {
            crate::log(&format!("settings.set {}: audit failed: {e}", args.key));
        }
        match r {
            Ok(()) => {
                crate::log(&format!("settings.set {} by {}", args.key, principal.actor()));
                CommandResult::ok(None, Some(json!({"key": args.key, "value": value})))
            }
            Err(e) => {
                crate::log(&format!("settings.set {}: {e}", args.key));
                CommandResult::refused(Refusal::Internal, None)
            }
        }
    }

    /// The release key `manager.update` checks against: `manager.json` as it is now (a `settings.set` takes effect at
    /// once), else the key the manager started with.
    fn release_key(&self, u: &Updater) -> Option<String> {
        self.state.settings().ok().and_then(|s| s.release_key).or_else(|| u.release_key.clone())
    }

    /// Verify the release, then start the takeover. The handover itself happens after this answer is sent.
    fn manager_update(&self, args: &UpdateArgs) -> CommandResult {
        let Some(u) = self.updater.as_ref() else { return CommandResult::refused(Refusal::RuntimeUnavailable, None) };
        let release = match crate::release::verify(args, self.release_key(u).as_deref(), VERSION) {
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
                CommandResult::ok(None, Some(json!({"phase": "handover", "tx": rec.tx, "version": rec.version, "deadline": rec.deadline, "downgrade": args.downgrade})))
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
        Manager::new(state, None, devices).unwrap()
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
        // CM-B4: install is an engine op now; without a runtime it says so. An op with no slice yet stays unknown.
        assert_eq!(m.handle(&req("install", Proof::None)).refusal(), Some(Refusal::RuntimeUnavailable));
        assert_eq!(m.handle(&req("update", Proof::None)).refusal(), Some(Refusal::RuntimeUnavailable));
        assert_eq!(m.handle(&req("rollback", Proof::None)).refusal(), Some(Refusal::RuntimeUnavailable));
        assert_eq!(m.handle(&req("adopt", Proof::None)).refusal(), Some(Refusal::UnknownOp));
    }

    fn hello_manifest() -> serde_json::Value {
        serde_json::json!({
            "schema": 1, "id": "test-b4-hello", "name": "Hello (test)", "version": "1.0.0",
            "image": {"ref": "127.0.0.1:5000/bos-test-b4/hello", "digest": format!("sha256:{}", "a".repeat(64)), "platforms": ["linux/amd64", "linux/arm64"]},
            "run": {"command": ["sh", "-c", "echo hello; sleep 3600"]},
            "health": {"exec": ["true"], "intervalMs": 1000, "timeoutMs": 2000, "retries": 3, "startPeriodMs": 1000},
            "resources": {"memoryMb": 32, "memoryMinMb": 16},
        })
    }

    fn cmd(op: &str, subject: &str, args: serde_json::Value, plan: Option<String>) -> CommandRequest {
        CommandRequest { op: op.into(), subject: subject.into(), args, plan_sha256: plan, proof: Proof::None }
    }

    /// CM-B4: the engine ops on the fake runtime: plan, install over the plan's hash, list, logs, remove.
    #[test]
    fn engine_ops_plan_install_list_logs_remove() {
        let dir = tempfile::tempdir().unwrap();
        let state = StateDir::open(dir.path()).unwrap();
        let id = state.manager().unwrap().instance_id;
        let devices = Arc::new(DeviceSigned::open(dir.path(), &id, Settings::default(), Arc::new(SystemClock)).unwrap());
        let rt = battalion_services::FakeRuntime::with_memory(4096);
        rt.healthy_on_start(true);
        let m = Manager::new(state, Some(Box::new(rt)), devices).unwrap().with_authorizer(Arc::new(AllowAll));
        battalion_services_api::ServiceManifest::from_value(hello_manifest()).expect("a valid manifest");
        let args = serde_json::json!({"op": "install", "manifests": [hello_manifest()]});
        let r = m.handle(&cmd("plan", "test-b4-hello", args.clone(), None));
        assert!(r.ok, "{r:?}");
        let sha = r.state.unwrap()["planSha256"].as_str().unwrap().to_string();
        assert_eq!(m.handle(&cmd("install", "test-b4-hello", args.clone(), Some("0".repeat(64)))).refusal(), Some(Refusal::PlanChanged));
        let r = m.handle(&cmd("install", "test-b4-hello", args.clone(), Some(sha)));
        assert!(r.ok, "{r:?}");
        let list = m.handle(&cmd("services.list", "", serde_json::Value::Null, None)).state.unwrap();
        assert_eq!(list["services"][0]["id"], "test-b4-hello");
        assert_eq!(list["services"][0]["live"]["status"], "running");
        assert!(m.handle(&cmd("logs", "test-b4-hello", serde_json::json!({"tail": 5}), None)).ok);
        assert_eq!(m.handle(&cmd("logs", "nope", serde_json::Value::Null, None)).refusal(), Some(Refusal::UnknownService));
        let rm = serde_json::json!({"op": "remove"});
        let sha = m.handle(&cmd("plan", "test-b4-hello", rm.clone(), None)).state.unwrap()["planSha256"].as_str().unwrap().to_string();
        assert!(m.handle(&cmd("remove", "test-b4-hello", rm, Some(sha))).ok);
        assert_eq!(m.handle(&cmd("services.list", "", serde_json::Value::Null, None)).state.unwrap()["services"], serde_json::json!([]));
        // A manifest list that does not name the subject is refused.
        assert_eq!(m.handle(&cmd("plan", "other", args, None)).refusal(), Some(Refusal::BadRequest));
    }

    /// CM-E2E-1: `update` and `rollback` of a server service, signed over a fresh plan's hash, on the fake runtime.
    #[test]
    fn engine_ops_update_and_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let state = StateDir::open(dir.path()).unwrap();
        let id = state.manager().unwrap().instance_id;
        let devices = Arc::new(DeviceSigned::open(dir.path(), &id, Settings::default(), Arc::new(SystemClock)).unwrap());
        let rt = battalion_services::FakeRuntime::with_memory(4096);
        rt.healthy_on_start(true);
        let m = Manager::new(state, Some(Box::new(rt)), devices).unwrap().with_authorizer(Arc::new(AllowAll));
        let signed_op = |op: &str, args: serde_json::Value| {
            let r = m.handle(&cmd("plan", "test-b4-hello", args.clone(), None));
            assert!(r.ok, "plan {op}: {r:?}");
            let sha = r.state.unwrap()["planSha256"].as_str().unwrap().to_string();
            assert_eq!(m.handle(&cmd(op, "test-b4-hello", args.clone(), Some("0".repeat(64)))).refusal(), Some(Refusal::PlanChanged), "{op}");
            m.handle(&cmd(op, "test-b4-hello", args, Some(sha)))
        };
        let version = || m.handle(&cmd("services.list", "", serde_json::Value::Null, None)).state.unwrap()["services"][0]["installed"]["version"].clone();
        assert!(signed_op("install", serde_json::json!({"op": "install", "manifests": [hello_manifest()]})).ok);

        let mut v2 = hello_manifest();
        v2["version"] = serde_json::json!("1.1.0");
        v2["image"]["digest"] = serde_json::json!(format!("sha256:{}", "b".repeat(64)));
        let r = signed_op("update", serde_json::json!({"op": "update", "manifest": v2}));
        assert!(r.ok, "{r:?}");
        assert_eq!(r.state.unwrap()["outcome"], "updated");
        assert_eq!(version(), "1.1.0");

        let r = signed_op("rollback", serde_json::json!({"op": "rollback"}));
        assert!(r.ok, "{r:?}");
        assert_eq!(version(), "1.0.0");

        // An update's manifest must be the subject's.
        let mut other = v2.clone();
        other["id"] = serde_json::json!("other");
        assert_eq!(m.handle(&cmd("plan", "test-b4-hello", serde_json::json!({"op": "update", "manifest": other}), None)).refusal(), Some(Refusal::BadRequest));
        assert_eq!(m.handle(&cmd("plan", "test-b4-hello", serde_json::json!({"op": "update"}), None)).refusal(), Some(Refusal::BadRequest));
    }

    /// A `settings.set` request signed by `key` as device `device`.
    fn signed_setting(m: &Manager, key: &battalion_host::armory::devicekey::DeviceKey, device: &str, args: &SettingsSetArgs, plan: &str, nonce: &str) -> CommandRequest {
        let at = takeover::now_ms();
        let nonce = &battalion_services_api::sha256_hex(nonce.as_bytes())[..32];
        let f = battalion_services_api::SignedFields {
            instance_id: m.devices.instance_id().into(), device_id: device.into(), rid: format!("rid-{nonce}"), op: Op::SettingsSet,
            subject: battalion_services_api::settings::SUBJECT.into(), plan_sha256: plan.into(), at, nonce: nonce.into(),
        };
        let signature = key.sign(f.message().unwrap().as_bytes(), "test device");
        CommandRequest {
            op: Op::SettingsSet.name().into(),
            subject: battalion_services_api::settings::SUBJECT.into(),
            args: serde_json::to_value(args).unwrap(),
            plan_sha256: Some(plan.into()),
            proof: Proof::Signed { device_id: device.into(), rid: format!("rid-{nonce}"), at, nonce: nonce.into(), signature },
        }
    }

    #[test]
    fn settings_set_is_signed_by_an_admin_validated_stored_and_audited() {
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path());
        let key = battalion_host::armory::devicekey::DeviceKey::generate().unwrap();
        let admin = m.devices.pin_admin(&key.public_line(), "My PC", None).unwrap();
        let release = battalion_host::armory::devicekey::DeviceKey::generate().unwrap().public_line();
        let a = SettingsSetArgs { key: "managerReleaseKey".into(), value: serde_json::json!(release) };

        // Unsigned, or signed over another plan: refused, nothing stored.
        let mut unsigned = signed_setting(&m, &key, &admin.id, &a, &a.plan_sha256(), "n1");
        unsigned.proof = Proof::None;
        assert_eq!(m.handle(&unsigned).refusal(), Some(Refusal::SignatureRequired));
        let other = SettingsSetArgs { key: "edgeTls".into(), value: serde_json::json!("internal") };
        assert_eq!(m.handle(&signed_setting(&m, &key, &admin.id, &a, &other.plan_sha256(), "n2")).refusal(), Some(Refusal::PlanChanged));
        assert_eq!(m.state().settings().unwrap().release_key, None);

        // A key that is never settable is refused before the signature.
        let bad = SettingsSetArgs { key: "controlPublicKey".into(), value: serde_json::json!(release) };
        assert_eq!(m.handle(&signed_setting(&m, &key, &admin.id, &bad, &bad.plan_sha256(), "n3")).refusal(), Some(Refusal::BadRequest));

        // The admin's signed set: stored, read live by manager.update's key lookup, audited.
        let r = m.handle(&signed_setting(&m, &key, &admin.id, &a, &a.plan_sha256(), "n4"));
        assert!(r.ok, "{r:?}");
        assert_eq!(m.state().settings().unwrap().release_key.as_deref(), Some(release.as_str()));
        let audit = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
        let last = audit.lines().last().unwrap();
        assert!(last.contains("\"settings.set\"") && last.contains("\"done\"") && last.contains("managerReleaseKey"), "{last}");

        // The same signed request again is a replay.
        assert!(!m.handle(&signed_setting(&m, &key, &admin.id, &a, &a.plan_sha256(), "n4")).ok);

        // null clears it.
        let clear = SettingsSetArgs { key: "managerReleaseKey".into(), value: serde_json::Value::Null };
        assert!(m.handle(&signed_setting(&m, &key, &admin.id, &clear, &clear.plan_sha256(), "n5")).ok);
        assert_eq!(m.state().settings().unwrap().release_key, None);
    }
}
