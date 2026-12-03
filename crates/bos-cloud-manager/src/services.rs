// SPDX-License-Identifier: MPL-2.0
//! CM-B4: the engine ops of the headless manager (design sections 3.1 and 4.3): the remote half of the Services app's
//! calls. The engine (`battalion-services`) runs over the host's Docker socket and the same `/state` volume.
//!
//! | op | auth | args (`subject` = the service id) | answer |
//! |---|---|---|---|
//! | `services.list` | session | | `{services: [{id, installed, manifest, live?}]}`; `live` = the container's status, health, exit code (never its env) |
//! | `plan` | session | `{op: "install", manifests: [...]}` or `{op: "remove", deleteData?}` | `{plan, planSha256, backupEstimateBytes?}`; the estimate (CM-BKP-1) when the plan takes a snapshot, outside the signed plan |
//! | `install` | signed | as `plan` install | `{rid, installed: [[id, containerId]]}` |
//! | `remove` | signed | `{deleteData?}` | `{rid}` |
//! | `update` | signed | `{manifest}`: the new version of the installed service `subject` (CM-E2E-1) | `{rid, outcome, reason?, failedStep?}` |
//! | `rollback` | signed | `{}`: back to the version before the last update | `{rid}` |
//! | `logs` | session | `{tail?}` | `{lines: [{at, stream, text}]}` |
//!
//! **Where the manifests come from.** The device reads and verifies the catalog (each `service.json` against its
//! publisher key, CM-C4) and sends the service's manifest and those of its dependencies in `args.manifests`. The manager
//! plans from exactly those; the device signs the plan's hash, which covers every image digest, container, volume and
//! binding. So what runs is what the admin's device approved, and a manifest swapped on the way changes the hash
//! (`plan-changed`). `ask` secrets travel as `args.asked: [{service, name, value}]`; only their sha256 enters the plan.

use battalion_services::executor::{Engine, EngineSettings, InstallRequest, UpdateAllow, UpdateOutcome, UpdateRequest};
use battalion_services::planner::Target;
use battalion_services::resolver::MemoryCatalog;
use battalion_services::state::StateStore;
use battalion_services_api::command::{CommandRequest, CommandResult, Op};
use battalion_services_api::runtime::{LogOptions, LogSource};
use battalion_services_api::{names, ContainerRuntime, Principal, Refusal, ServiceManifest};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// The manager's numbers for these ops (`manager.json` `settings`), each with a default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpSettings {
    /// `reserveMb`: memory kept for the OS and Docker, out of the plan's fit check.
    pub reserve_mb: u64,
    /// `domain`: `${target.domain}` (B6). Absent: no edge routes.
    pub domain: Option<String>,
    /// `logTailDefault` / `logTailMax`: log lines a read answers.
    pub log_tail_default: u64,
    pub log_tail_max: u64,
    /// `maxManifests`: manifests one plan may carry (the service and its dependencies).
    pub max_manifests: usize,
}

impl Default for OpSettings {
    fn default() -> Self {
        OpSettings { reserve_mb: 256, domain: None, log_tail_default: 200, log_tail_max: 5_000, max_manifests: 32 }
    }
}

impl OpSettings {
    pub fn from_map(m: &serde_json::Map<String, Value>) -> OpSettings {
        let d = OpSettings::default();
        let n = |k: &str, def: u64| m.get(k).and_then(Value::as_u64).unwrap_or(def);
        OpSettings {
            reserve_mb: n("reserveMb", d.reserve_mb),
            domain: m.get("domain").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string),
            log_tail_default: n("logTailDefault", d.log_tail_default).max(1),
            log_tail_max: n("logTailMax", d.log_tail_max).max(1),
            max_manifests: n("maxManifests", d.max_manifests as u64).max(1) as usize,
        }
    }
}

/// The engine's image signature check (`battalion-cosign` over the registry v2 API).
static COSIGN: battalion_services::cosign::CosignVerifier = battalion_services::cosign::CosignVerifier;

fn internal<E: std::fmt::Display>(what: &str, e: E) -> Refusal {
    crate::log(&format!("{what}: {e}"));
    Refusal::Internal
}

/// The engine over the manager's runtime and state.
pub struct Services<'a> {
    pub rt: &'a dyn ContainerRuntime,
    pub store: &'a StateStore,
}

/// A parsed install request: the manifest asked for, the catalog of every manifest sent, the typed secrets.
struct InstallArgs {
    manifest: ServiceManifest,
    catalog: MemoryCatalog,
    asked: BTreeMap<(String, String), String>,
}

impl Services<'_> {
    fn settings(&self) -> Result<(OpSettings, EngineSettings), Refusal> {
        let m = self.store.manager().map_err(|e| internal("manager.json", e))?;
        Ok((OpSettings::from_map(&m.settings), EngineSettings::from_settings(&m.settings)))
    }

    /// The engine, with the cosign verifier: a manifest that names a cosign key is checked against it before its image
    /// is pulled (without a verifier the engine refuses every signed manifest, `image-signature`; CM-E2E-1).
    ///
    /// CM-BKP-1: with the backup helper of `backupImage` / `backupCosignKey` / `keepBackups` (signed `settings.set`),
    /// when set; without it an update that needs a snapshot is refused `no-snapshot`.
    fn engine(&self) -> Result<Engine<'_>, Refusal> {
        let (s, es) = self.settings()?;
        let engine = Engine::new(self.rt, self.store, Target { domain: s.domain, reserve_mb: s.reserve_mb, edge_network: None })?.with_settings(es).with_verifier(&COSIGN);
        let m = self.store.manager().map_err(|e| internal("manager.json", e))?;
        Ok(match battalion_services::BackupConfig::from_settings(&m.settings) {
            Ok(Some(cfg)) => engine.with_backups(cfg),
            Ok(None) => engine,
            Err(why) => {
                crate::log(&format!("no backups: {why}"));
                engine
            }
        })
    }

    /// Settle what a crash left open (the engine's journal), once at start.
    pub fn recover(&self) {
        match self.engine().and_then(|e| e.recover()) {
            Ok(done) => {
                for r in done {
                    crate::log(&format!("recovered {} {}: {}", r.op, r.subject, r.outcome));
                }
            }
            Err(r) => crate::log(&format!("recovery failed: {}", r.code())),
        }
    }

    fn install_args(&self, req: &CommandRequest) -> Result<InstallArgs, Refusal> {
        let (s, _) = self.settings()?;
        let list = req.args.get("manifests").and_then(Value::as_array).ok_or(Refusal::BadRequest)?;
        if list.is_empty() || list.len() > s.max_manifests {
            return Err(Refusal::BadRequest);
        }
        let mut catalog = MemoryCatalog::new();
        let mut asked_for = None;
        for v in list {
            // The manifest's own checks (refused fields, ids, placeholders), as for a catalog read on the device.
            let m = ServiceManifest::from_value(v.clone()).map_err(|e| battalion_services::planner::manifest_refusal(&e))?;
            if m.id == req.subject {
                if asked_for.is_some() {
                    return Err(Refusal::BadRequest);
                }
                asked_for = Some(m.clone());
            }
            catalog.add(m);
        }
        let manifest = asked_for.ok_or(Refusal::BadRequest)?;
        let mut asked = BTreeMap::new();
        for a in req.args.get("asked").and_then(Value::as_array).into_iter().flatten() {
            let get = |k: &str| a.get(k).and_then(Value::as_str).map(str::to_string).ok_or(Refusal::BadRequest);
            asked.insert((get("service")?, get("name")?), get("value")?);
        }
        Ok(InstallArgs { manifest, catalog, asked })
    }

    /// The new manifest of an `update`: one manifest, of the service `subject`, through the manifest's own checks.
    fn update_manifest(&self, req: &CommandRequest) -> Result<ServiceManifest, Refusal> {
        let v = req.args.get("manifest").ok_or(Refusal::BadRequest)?;
        let m = ServiceManifest::from_value(v.clone()).map_err(|e| battalion_services::planner::manifest_refusal(&e))?;
        if m.id != req.subject {
            return Err(Refusal::BadRequest);
        }
        Ok(m)
    }

    /// A fresh plan of `req` (op `plan`, `install`, `remove`, `update` or `rollback`): the plan and its hash.
    fn fresh_plan(&self, req: &CommandRequest, op: &str) -> Result<(Value, String), Refusal> {
        let engine = self.engine()?;
        let plan = match op {
            "install" => {
                let a = self.install_args(req)?;
                engine.plan_install(&InstallRequest { manifest: &a.manifest, manifest_json: None, catalog: &a.catalog, asked: &a.asked })?
            }
            "remove" => engine.plan_remove(&req.subject, req.args.get("deleteData").and_then(Value::as_bool).unwrap_or(false))?,
            "update" => engine.plan_update(&UpdateRequest { manifest: &self.update_manifest(req)?, manifest_json: None, allow: update_allow(req) })?,
            "rollback" => engine.plan_rollback(&req.subject)?,
            _ => return Err(Refusal::BadRequest),
        };
        let sha = plan.sha256();
        Ok((serde_json::to_value(&plan).map_err(|e| internal("plan", e))?, sha))
    }

    /// `plan`: a dry run, for the device to show and sign.
    pub fn plan(&self, req: &CommandRequest) -> CommandResult {
        let op = req.args.get("op").and_then(Value::as_str).unwrap_or("");
        match self.fresh_plan(req, op) {
            Ok((plan, sha)) => {
                let mut v = json!({"plan": plan, "planSha256": sha});
                if plan["backup"] == true {
                    match self.engine().and_then(|e| e.backup_estimate(&req.subject)) {
                        Ok(Some(n)) => v["backupEstimateBytes"] = json!(n),
                        Ok(None) => {}
                        Err(r) => crate::log(&format!("backup estimate of {}: {}", req.subject, r.code())),
                    }
                }
                CommandResult::ok(None, Some(v))
            }
            Err(r) => CommandResult::refused(r, None),
        }
    }

    /// The hash of a fresh plan for a signed `install` / `remove`, which the authorizer compares with the signed one
    /// (check 7). `None` (fail closed) when no plan can be made.
    pub fn fresh_sha(&self, req: &CommandRequest, op: Op) -> Option<String> {
        let name = match op {
            Op::Install => "install",
            Op::Remove => "remove",
            Op::Update => "update",
            Op::Rollback => "rollback",
            _ => return None,
        };
        self.fresh_plan(req, name).ok().map(|(_, sha)| sha)
    }

    /// `install` / `remove` / `update` / `rollback`, after the authorizer accepted the signature over `signed`. The engine re-plans inside its
    /// lock and runs only when the hash still matches.
    pub fn apply(&self, req: &CommandRequest, op: Op, principal: &Principal) -> CommandResult {
        let Some(signed) = req.plan_sha256.as_deref() else { return CommandResult::refused(Refusal::BadRequest, None) };
        let engine = match self.engine() {
            Ok(e) => e,
            Err(r) => return CommandResult::refused(r, None),
        };
        let actor = principal.actor();
        let r = match op {
            Op::Install => self.install_args(req).and_then(|a| {
                engine
                    .install(&InstallRequest { manifest: &a.manifest, manifest_json: None, catalog: &a.catalog, asked: &a.asked }, signed, &actor)
                    .map(|rep| json!({"rid": rep.rid, "installed": rep.installed}))
            }),
            Op::Remove => engine.remove(&req.subject, req.args.get("deleteData").and_then(Value::as_bool).unwrap_or(false), signed, &actor).map(|rep| json!({"rid": rep.rid})),
            // A failed new version is rolled back by the engine; the answer says so (`outcome`), it is not a refusal.
            Op::Update => self.update_manifest(req).and_then(|m| engine.update(&UpdateRequest { manifest: &m, manifest_json: None, allow: update_allow(req) }, signed, &actor)).map(|rep| {
                let mut v = json!({"rid": rep.rid, "outcome": rep.outcome});
                if rep.outcome != UpdateOutcome::Updated {
                    v["reason"] = json!(rep.reason.map(|r| r.code()));
                    v["failedStep"] = json!(rep.failed_step);
                }
                v
            }),
            Op::Rollback => engine.rollback(&req.subject, signed, &actor).map(|rep| json!({"rid": rep.rid})),
            _ => Err(Refusal::UnknownOp),
        };
        match r {
            Ok(v) => {
                crate::log(&format!("{} {} by {actor}: done", op.name(), req.subject));
                CommandResult::ok(None, Some(v))
            }
            Err(r) => {
                crate::log(&format!("{} {} by {actor}: {}", op.name(), req.subject, r.code()));
                CommandResult::refused(r, None)
            }
        }
    }

    /// `services.list`: each installed service, its manifest, and what its container is now.
    pub fn list(&self) -> CommandResult {
        let all = match self.store.installed_all() {
            Ok(a) => a,
            Err(e) => return CommandResult::refused(internal("services.list", e), None),
        };
        let out: Vec<Value> = all
            .into_iter()
            .map(|(id, inst, m)| {
                let cid = if inst.container_id.is_empty() { names::container(&id) } else { inst.container_id.clone() };
                let live = self.rt.inspect(&cid).ok().map(|c| json!({"status": c.status, "health": c.health, "exitCode": c.exit_code, "ports": c.ports}));
                json!({"id": id, "installed": inst, "manifest": m, "live": live})
            })
            .collect();
        CommandResult::ok(None, Some(json!({"services": out})))
    }

    /// `logs`: the last `tail` lines of a service (bounded by `logTailMax`).
    pub fn logs(&self, req: &CommandRequest) -> CommandResult {
        let r = (|| {
            let (s, _) = self.settings()?;
            let inst = self.store.installed(&req.subject).map_err(|e| internal("logs", e))?.ok_or(Refusal::UnknownService)?;
            let cid = if inst.container_id.is_empty() { names::container(&req.subject) } else { inst.container_id };
            let tail = req.args.get("tail").and_then(Value::as_u64).unwrap_or(s.log_tail_default).min(s.log_tail_max);
            let mut lines = Vec::new();
            for l in self.rt.logs(&cid, &LogOptions { since: None, tail: Some(tail), follow: false }).map_err(|e| e.refusal())? {
                let l = l.map_err(|e| e.refusal())?;
                lines.push(json!({"at": l.at, "stream": if l.source == LogSource::Stderr { "stderr" } else { "stdout" }, "text": l.text}));
            }
            Ok::<_, Refusal>(json!({"lines": lines}))
        })();
        match r {
            Ok(v) => CommandResult::ok(None, Some(v)),
            Err(r) => CommandResult::refused(r, None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_default_and_read() {
        assert_eq!(OpSettings::from_map(&Default::default()), OpSettings::default());
        let m = json!({"reserveMb": 64, "domain": "srv.example", "logTailMax": 10, "maxManifests": 0});
        let s = OpSettings::from_map(m.as_object().unwrap());
        assert_eq!((s.reserve_mb, s.domain.as_deref(), s.log_tail_max, s.max_manifests), (64, Some("srv.example"), 10, 1));
    }
}

/// What the person explicitly accepts on an update (CM-SEC4 M2, M3): the same `downgrade` and `acceptKeyChange`
/// flags the desktop host reads. Plan and execute read the same request, so the signed plan covers them.
fn update_allow(req: &CommandRequest) -> UpdateAllow {
    let flag = |k: &str| req.args.get(k).and_then(Value::as_bool).unwrap_or(false);
    UpdateAllow { downgrade: flag("downgrade"), key_change: flag("acceptKeyChange") }
}
