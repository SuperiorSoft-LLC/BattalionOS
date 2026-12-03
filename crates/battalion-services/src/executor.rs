// SPDX-License-Identifier: MPL-2.0
//! The executor (design section 7.2): the journaled install and remove, undo, and recovery at start. Update and
//! rollback (section 7.3, slice A5) are in `executor/update.rs`.
//!
//! ```text
//! install (plan again; runs only when the fresh plan hashes to what was signed; each step journaled before it runs):
//!   pull:<id>  verify:<id>          every new image, by digest; a mismatch (or a cosign key nobody can check) stops
//!                                   the install before anything changed
//!   network:<name>                  bos-edge / bos-<provider>
//!   then for each new instance, providers first:
//!   volume:<name> [made:<name>]     `made:` is journaled only when this transaction created the volume
//!   secrets:<id>                    generate missing ones, store the asked ones -> <state>/secrets/<id>.json
//!   provision:<dependent>.<alias>   a binding password into the provider's secrets, then `provides.<cap>.provision`
//!                                   with exec (argv, never a shell), then the binding record
//!   create:<id>  secret-files:<id>  start:<id>  health:<id>  record:<id>
//!   route                           regenerate the Caddyfile, validate, reload, read back (when a new service has a
//!                                   route, or the new service is the edge)
//!   commit                          audit "installed", journal commit
//! undo (on any failure, and at the next start for a crashed install), each part idempotent:
//!   forget the new instances' state; regenerate the routes; stop and remove every container labelled with this
//!   transaction's rid; deprovision the bindings it provisioned on a provider that existed before; remove the binding
//!   records and passwords; remove the volumes journaled `made:`; remove the secrets it generated or stored; keep the
//!   pulled images (cheap to keep, the next try is faster); audit "install-failed: <step>".
//!
//! remove (signed, journaled; `deleteData` defaults to false):
//!   deprovision:<dependent>.<alias> (deleteData only; the service's containers are stopped first so it lets go of
//!                                   its bindings; a failure here starts them again and aborts the remove)
//!   route  stop:<container>  remove:<container>
//!   volume:<name>  secrets:<id>     (deleteData only)
//!   forget:<id>
//!   A remove past its deprovision steps is never undone: a crash is FINISHED at the next start (the person signed
//!   the remove, and deleted data cannot come back).
//! ```
//!
//! A volume is removed by undo only when the journal says this transaction made it. A crash in the instant between
//! Docker creating a volume and the `made:` line keeps that volume: the engine never deletes data it cannot prove it
//! made, and a later install reuses it.
//!
//! **Keeping data.** A remove without `deleteData` keeps the volumes, the secrets file (the data is useless without
//! its passwords) and the binding records (the provider still holds the database), so a reinstall finds them again.
//!
//! **Crash points** (tests only): with the `crash-points` feature, `BATTALION_KILL_AT=<step>` ends the process right
//! after that step is journaled, and [`Engine::kill_at`] panics there (an in-process crash: no undo runs, the lock
//! is released). The step names are the journal's.

mod update;
pub use update::{key_change, KeyChange, RollbackReport, UpdateAllow, UpdateOutcome, UpdateReport, UpdateRequest};

use crate::backup::BackupConfig;
use crate::caddy;
use crate::planner::{plan_install, route_for, verify_plan, PlanInput, Target};
use crate::resolver::{Catalog, Resolution};
use crate::spec::{self, binding_secret_key, ProviderValues, ServiceValues};
use crate::state::{new_uuid, Installed, StateStore, StoredBinding};
use crate::tar;
use battalion_host::journal::Journal;
use battalion_services_api::command::{AuditLine, ServiceState};
use battalion_services_api::manifest::SecretTarget;
use battalion_services_api::names::{self, LABEL_INSTANCE, LABEL_MANAGED, LABEL_RID, LABEL_SERVICE};
use battalion_services_api::plan::{
    warnings, BindingAction, ContainerAction, PlanBinding, PlanContainer, PlanVolume, PlanWarning, SecretAction, VolumeAction,
};
use battalion_services_api::runtime::{ContainerStatus, HealthStatus, ImageRef, ListFilter, RuntimeError, RuntimeErrorKind};
use battalion_services_api::{sha256_hex, ContainerRuntime, Plan, Refusal, ServiceManifest};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

/// The executor's numbers. Each is a key of `manager.json` `settings` (the desktop's `os.json` `services` block)
/// with a default; unknown keys are ignored, missing keys default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineSettings {
    /// `healthPollMs`: how often the health wait inspects a container.
    pub health_poll_ms: u64,
    /// `healthGraceMs`: added to a service's own budget (`startPeriodMs + (retries + 1) x (intervalMs + timeoutMs)`).
    pub health_grace_ms: u64,
    /// `execTimeoutMs`: one provision / deprovision / reload step.
    pub exec_timeout_ms: u64,
    /// `stopTimeoutMs`: a stop, when the manifest gives no `run.stopTimeoutMs`.
    pub stop_timeout_ms: u64,
    /// `bindingPasswordBytes`: random bytes in a binding password (hex encoded).
    pub binding_password_bytes: u32,
    /// `edgeTls`: `auto` (default, public certificates) or `internal` (Caddy's local CA, no public DNS needed).
    pub edge_tls: caddy::EdgeTls,
}

impl Default for EngineSettings {
    fn default() -> Self {
        EngineSettings { health_poll_ms: 1_000, health_grace_ms: 10_000, exec_timeout_ms: 60_000, stop_timeout_ms: 10_000, binding_password_bytes: 24, edge_tls: caddy::EdgeTls::Auto }
    }
}

impl EngineSettings {
    pub fn from_settings(s: &serde_json::Map<String, Value>) -> EngineSettings {
        let d = EngineSettings::default();
        let n = |k: &str, def: u64| s.get(k).and_then(Value::as_u64).unwrap_or(def);
        EngineSettings {
            health_poll_ms: n("healthPollMs", d.health_poll_ms).max(1),
            health_grace_ms: n("healthGraceMs", d.health_grace_ms),
            exec_timeout_ms: n("execTimeoutMs", d.exec_timeout_ms).max(1),
            stop_timeout_ms: n("stopTimeoutMs", d.stop_timeout_ms),
            binding_password_bytes: n("bindingPasswordBytes", d.binding_password_bytes as u64).clamp(16, 1024) as u32,
            edge_tls: caddy::EdgeTls::from_setting(s.get("edgeTls").and_then(Value::as_str)),
        }
    }
}

/// Checks an image's cosign signature against the key its manifest names (phase C). Without one, a manifest that
/// names a key is refused (`image-signature`): the engine never claims a signature it did not check.
pub trait SignatureVerifier: Send + Sync {
    fn verify(&self, image: &ImageRef, cosign_key_pem: &str) -> Result<(), Refusal>;
}

/// What an install is asked to do.
pub struct InstallRequest<'a> {
    pub manifest: &'a ServiceManifest,
    /// The exact manifest text as signed (stored as `manifest.json`). `None`: the parsed manifest is written back.
    pub manifest_json: Option<&'a str>,
    pub catalog: &'a dyn Catalog,
    /// `ask` secrets the person typed: (instance id, secret name) → value. Only their sha256 enters the plan.
    pub asked: &'a BTreeMap<(String, String), String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallReport {
    pub rid: String,
    /// (instance id, container id) of each instance made, in creation order.
    pub installed: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveReport {
    pub rid: String,
}

/// What recovery did with one transaction left open by a crash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovered {
    pub tx: u64,
    pub op: String,
    pub subject: String,
    /// `install-undone` or `remove-finished`.
    pub outcome: String,
    /// The last step journaled before the crash.
    pub last_step: Option<String>,
}

/// The journal `detail` of a transaction: what undo or finish needs, without any secret value.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum TxRecord {
    #[serde(rename = "install")]
    Install(InstallRecord),
    #[serde(rename = "remove")]
    Remove(RemoveRecord),
    #[serde(rename = "update")]
    Update(update::UpdateRecord),
    #[serde(rename = "rollback")]
    Rollback(update::RollbackRecord),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstallRecord {
    rid: String,
    subject: String,
    plan_sha256: String,
    plan: Plan,
    /// Instance ids this transaction makes, in creation order.
    new_nodes: Vec<String>,
    /// Bindings it provisions.
    provisioned: Vec<StoredBinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoveRecord {
    rid: String,
    subject: String,
    plan_sha256: String,
    plan: Plan,
    delete_data: bool,
    /// The bindings the plan deprovisions, with their capability (the plan does not carry it).
    deprovision: Vec<StoredBinding>,
    /// installed.json before the remove, to put back when the remove is refused before any change.
    before: Option<Installed>,
}

const OP_INSTALL: &str = "install";
const OP_REMOVE: &str = "remove";
const ACTOR_ENGINE: &str = "engine";

fn io_internal<E>(_: E) -> Refusal {
    Refusal::Internal
}

fn rt_err(e: RuntimeError) -> Refusal {
    e.refusal()
}

/// A runtime call where "already gone" is success (undo and finish are idempotent).
fn gone_ok(r: Result<(), RuntimeError>) -> Result<(), Refusal> {
    match r {
        Err(e) if e.kind != RuntimeErrorKind::NotFound => Err(e.refusal()),
        _ => Ok(()),
    }
}

/// `n` random bytes, hex.
fn random_hex(n: u32) -> Result<String, Refusal> {
    let mut b = vec![0u8; n as usize];
    getrandom::getrandom(&mut b).map_err(io_internal)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// One open transaction: journals each step before it runs, and stops at a crash point (tests).
struct Tx<'e, 'a> {
    engine: &'e Engine<'a>,
    journal: Journal,
    tx: u64,
    steps: RefCell<Vec<String>>,
}

impl Tx<'_, '_> {
    fn step(&self, name: &str) -> Result<(), Refusal> {
        self.journal.step(self.tx, name).map_err(io_internal)?;
        self.steps.borrow_mut().push(name.to_string());
        self.engine.point(name);
        Ok(())
    }

    fn last(&self) -> String {
        self.steps.borrow().last().cloned().unwrap_or_else(|| "begin".into())
    }
}

/// The engine over one runtime and one state store.
pub struct Engine<'a> {
    rt: &'a dyn ContainerRuntime,
    state: &'a StateStore,
    target: Target,
    settings: EngineSettings,
    verifier: Option<&'a dyn SignatureVerifier>,
    /// Where update snapshots go and the helper image that takes them (section 7.4). Without it, an update that
    /// needs a backup is refused (`no-snapshot`).
    backups: Option<BackupConfig>,
    #[cfg(feature = "crash-points")]
    kill_at: Option<String>,
}

impl<'a> Engine<'a> {
    /// The engine with the settings of the store's `manager.json`.
    pub fn new(rt: &'a dyn ContainerRuntime, state: &'a StateStore, target: Target) -> Result<Engine<'a>, Refusal> {
        let settings = EngineSettings::from_settings(&state.manager().map_err(io_internal)?.settings);
        Ok(Engine {
            rt,
            state,
            target,
            settings,
            verifier: None,
            backups: None,
            #[cfg(feature = "crash-points")]
            kill_at: None,
        })
    }

    /// The backups volume and helper image update snapshots use.
    pub fn with_backups(mut self, cfg: BackupConfig) -> Self {
        self.backups = Some(cfg);
        self
    }

    pub fn with_settings(mut self, settings: EngineSettings) -> Self {
        self.settings = settings;
        self
    }

    pub fn with_verifier(mut self, verifier: &'a dyn SignatureVerifier) -> Self {
        self.verifier = Some(verifier);
        self
    }

    /// Tests: panic right after the step `step` is journaled, as if the process died there.
    #[cfg(feature = "crash-points")]
    pub fn kill_at(mut self, step: &str) -> Self {
        self.kill_at = Some(step.to_string());
        self
    }

    pub fn settings(&self) -> &EngineSettings {
        &self.settings
    }

    #[allow(unused_variables)]
    fn point(&self, step: &str) {
        #[cfg(feature = "crash-points")]
        {
            if std::env::var("BATTALION_KILL_AT").is_ok_and(|v| v == step) {
                std::process::exit(99);
            }
            if self.kill_at.as_deref() == Some(step) {
                panic!("crash point {step}");
            }
        }
    }

    fn instance_id(&self) -> Result<String, Refusal> {
        self.state.instance_id().map_err(io_internal)
    }

    // ---------------------------------------------------------------- install

    /// The install plan for `req` (what a device is shown and signs). A transaction a crash left open is settled
    /// first, so the plan shows the target as it really is.
    pub fn plan_install(&self, req: &InstallRequest) -> Result<Plan, Refusal> {
        let _lock = self.state.lock()?;
        self.recover_locked()?;
        self.plan_install_inner(req).map(|(p, _)| p)
    }

    fn plan_install_inner(&self, req: &InstallRequest) -> Result<(Plan, Resolution), Refusal> {
        let asked: BTreeMap<(String, String), String> = req.asked.iter().map(|(k, v)| (k.clone(), sha256_hex(v.as_bytes()))).collect();
        plan_install(self.rt, self.state, &PlanInput { manifest: req.manifest, catalog: req.catalog, target: &self.target, asked: &asked })
    }

    /// Install `req`, if a fresh plan still hashes to `signed_sha256`. Any failure undoes what this install did;
    /// a transaction left open by a crash is settled first.
    pub fn install(&self, req: &InstallRequest, signed_sha256: &str, actor: &str) -> Result<InstallReport, Refusal> {
        let _lock = self.state.lock()?;
        self.recover_locked()?;
        let (plan, res) = self.plan_install_inner(req)?;
        verify_plan(&plan, signed_sha256)?;
        for s in plan.secrets.iter().filter(|s| s.action == SecretAction::Ask) {
            let v = req.asked.get(&(s.service.clone(), s.name.clone())).ok_or(Refusal::BadRequest)?;
            if s.value_sha256.as_deref() != Some(sha256_hex(v.as_bytes()).as_str()) {
                return Err(Refusal::PlanChanged);
            }
        }
        let rec = InstallRecord {
            rid: new_uuid().map_err(io_internal)?,
            subject: req.manifest.id.clone(),
            plan_sha256: signed_sha256.to_string(),
            plan: plan.clone(),
            new_nodes: res.new_nodes().map(|n| n.id.clone()).collect(),
            provisioned: res
                .bindings
                .iter()
                .filter(|b| !b.existing)
                .map(|b| StoredBinding {
                    dependent: b.dependent.clone(),
                    alias: b.alias.clone(),
                    provider: b.provider.clone(),
                    capability: b.capability.clone(),
                    params: b.params.clone(),
                })
                .collect(),
        };
        let detail = serde_json::to_string(&TxRecord::Install(rec.clone())).map_err(io_internal)?;
        let mut journal = self.state.journal().map_err(io_internal)?;
        let txn = journal.begin(&rec.subject, OP_INSTALL, &detail).map_err(io_internal)?;
        let tx = Tx { engine: self, journal, tx: txn, steps: RefCell::new(Vec::new()) };
        match self.run_install(&tx, &rec, &res, req) {
            Ok(installed) => {
                self.audit(actor, OP_INSTALL, &rec.subject, &rec.rid, Some(&rec.plan_sha256), "installed", None)?;
                tx.journal.commit(txn).map_err(io_internal)?;
                Ok(InstallReport { rid: rec.rid, installed })
            }
            Err(refusal) => {
                let last = tx.last();
                let steps = tx.steps.borrow().clone();
                // If the undo itself cannot finish (Docker went away), the transaction stays open and the next start
                // (or the next write) undoes it.
                if self.undo_install(&rec, &steps).is_ok() {
                    let _ = self.audit(ACTOR_ENGINE, OP_INSTALL, &rec.subject, &rec.rid, Some(&rec.plan_sha256), &format!("install-failed: {last}"), Some(refusal));
                    let _ = tx.journal.abort(txn, &format!("{}: {last}", refusal.code()));
                }
                Err(refusal)
            }
        }
    }

    fn run_install(&self, tx: &Tx, rec: &InstallRecord, res: &Resolution, req: &InstallRequest) -> Result<Vec<(String, String)>, Refusal> {
        let plan = &rec.plan;
        let new: Vec<_> = res.new_nodes().collect();

        // pull + verify every image first: a bad image stops the install before anything changed.
        for n in &new {
            tx.step(&format!("pull:{}", n.id))?;
            let img = spec::image_ref(&n.manifest);
            let got = self.rt.pull(&img, None).map_err(rt_err)?;
            tx.step(&format!("verify:{}", n.id))?;
            if got != img.digest {
                return Err(Refusal::DigestMismatch);
            }
            if let Some(key) = n.manifest.signature.as_ref().and_then(|s| s.cosign.as_ref()) {
                self.verifier.ok_or(Refusal::ImageSignature)?.verify(&img, &key.key)?;
            }
        }
        for net in &plan.networks {
            tx.step(&format!("network:{net}"))?;
            self.rt.ensure_network(net, false).map_err(rt_err)?;
        }

        let mut bindings = self.state.bindings().map_err(io_internal)?;
        // Every binding of the resolution, as records: the networks and `${dep.*}` read them.
        let res_bindings: Vec<StoredBinding> = res
            .bindings
            .iter()
            .map(|b| StoredBinding { dependent: b.dependent.clone(), alias: b.alias.clone(), provider: b.provider.clone(), capability: b.capability.clone(), params: b.params.clone() })
            .collect();
        let mut made = Vec::new();
        for n in &new {
            let m = &n.manifest;
            let labels = names::labels(&plan.instance_id, &n.id, &m.version, &rec.rid);

            let mut vols: Vec<String> = m.volumes.iter().map(|v| names::volume(&n.id, &v.name)).collect();
            if m.secrets.iter().any(|s| matches!(s.target(), Some(SecretTarget::File(_)))) {
                vols.push(names::secrets_volume(&n.id));
            }
            for v in &vols {
                tx.step(&format!("volume:{v}"))?;
                if self.rt.ensure_volume(v, &labels).map_err(rt_err)?.created {
                    tx.step(&format!("made:{v}"))?;
                }
            }

            tx.step(&format!("secrets:{}", n.id))?;
            let mut secrets = self.state.secrets(&n.id).map_err(io_internal)?;
            for s in &m.secrets {
                if s.ask.is_some() {
                    let v = req.asked.get(&(n.id.clone(), s.name.clone())).ok_or(Refusal::BadRequest)?;
                    secrets.insert(s.name.clone(), v.clone());
                } else if let (Some(g), false) = (&s.generate, secrets.contains_key(&s.name)) {
                    secrets.insert(s.name.clone(), random_hex(g.bytes)?);
                }
            }
            self.state.write_secrets(&n.id, &secrets).map_err(io_internal)?;

            for b in rec.provisioned.iter().filter(|b| b.dependent == n.id) {
                tx.step(&format!("provision:{}.{}", b.dependent, b.alias))?;
                let pm = res.node(&b.provider).map(|p| &p.manifest).ok_or(Refusal::NoProvider)?;
                let key = binding_secret_key(&b.dependent, &b.alias);
                let mut psec = self.state.secrets(&b.provider).map_err(io_internal)?;
                if !psec.contains_key(&key) {
                    psec.insert(key.clone(), random_hex(self.settings.binding_password_bytes)?);
                    self.state.write_secrets(&b.provider, &psec).map_err(io_internal)?;
                }
                let pv = ProviderValues { provider_id: &b.provider, provider: pm, params: &b.params, password: &psec[&key], domain: self.target.domain.as_deref() };
                let steps = &pm.provides.get(&b.capability).ok_or(Refusal::NoProvider)?.provision;
                self.exec_steps(&b.provider, &pv, steps)?;
                bindings.retain(|x| !(x.dependent == b.dependent && x.alias == b.alias));
                bindings.push(b.clone());
                self.state.write_bindings(&bindings).map_err(io_internal)?;
            }

            // `${dep.<alias>.*}`: each binding's provider outputs.
            let mut deps = BTreeMap::new();
            for b in res_bindings.iter().filter(|b| b.dependent == n.id) {
                let pm = res.node(&b.provider).map(|p| &p.manifest).ok_or(Refusal::NoProvider)?;
                let psec = self.state.secrets(&b.provider).map_err(io_internal)?;
                let password = psec.get(&binding_secret_key(&b.dependent, &b.alias)).ok_or(Refusal::Internal)?;
                let pv = ProviderValues { provider_id: &b.provider, provider: pm, params: &b.params, password, domain: self.target.domain.as_deref() };
                deps.insert(b.alias.clone(), pv.outputs(&b.capability)?);
            }

            tx.step(&format!("create:{}", n.id))?;
            let route = plan.routes.iter().find(|r| r.service == n.id);
            let values = ServiceValues { id: &n.id, manifest: m, secrets: &secrets, deps: &deps, domain: self.target.domain.as_deref(), route };
            let cspec = spec::container_spec(&values, labels.clone(), spec::networks(&n.id, m, &res_bindings, self.target.edge_network()), self.settings.stop_timeout_ms)?;
            let cid = self.rt.create(&cspec).map_err(rt_err)?;

            let files = spec::secret_files(m, &secrets)?;
            if !files.is_empty() {
                tx.step(&format!("secret-files:{}", n.id))?;
                self.put_secret_files(&n.id, m, &labels, &files)?;
            }

            tx.step(&format!("start:{}", n.id))?;
            self.rt.start(&cid).map_err(rt_err)?;
            tx.step(&format!("health:{}", n.id))?;
            self.wait_healthy(&cid, m)?;

            tx.step(&format!("record:{}", n.id))?;
            let text = match (req.manifest_json, n.id == rec.subject) {
                (Some(t), true) => t.to_string(),
                _ => serde_json::to_string_pretty(m).map_err(io_internal)?,
            };
            let sha = self.state.write_manifest(&n.id, &text, None).map_err(io_internal)?;
            self.state
                .write_installed(
                    &n.id,
                    &Installed {
                        version: m.version.clone(),
                        manifest_sha256: sha,
                        image_digest: m.image.digest.clone(),
                        container_id: cid.clone(),
                        state: ServiceState::Running,
                        service: (m.id != n.id).then(|| m.id.clone()),
                        previous: None,
                        adopted: None,
                    },
                )
                .map_err(io_internal)?;
            made.push((n.id.clone(), cid));
        }

        // A new edge picks up the routes of the services installed before it.
        if !plan.routes.is_empty() || new.iter().any(|n| n.manifest.is_edge()) {
            tx.step("route")?;
            self.apply_routes(&[])?;
        }
        tx.step("commit")?;
        Ok(made)
    }

    /// Secret files go into the secret volume through a helper container of the service's own image (created,
    /// never started, removed at once). It carries the transaction's labels, so undo finds a leftover one.
    fn put_secret_files(&self, id: &str, m: &ServiceManifest, labels: &battalion_services_api::runtime::Labels, files: &[(String, &str)]) -> Result<(), Refusal> {
        let (uid, gid, mode) = spec::numeric_user(m).map(|(u, g)| (u, g, 0o400)).unwrap_or((0, 0, 0o444));
        let entries: Vec<tar::TarFile> = files.iter().map(|(leaf, v)| tar::TarFile { name: leaf, body: v.as_bytes(), mode, uid, gid }).collect();
        let archive = tar::archive(&entries).ok_or(Refusal::ManifestInvalid)?;
        let helper = self.rt.create(&spec::secrets_helper_spec(id, m, labels.clone())).map_err(rt_err)?;
        let put = self.rt.put_archive(&helper, "/run/secrets", &archive).map_err(rt_err);
        let removed = self.rt.remove(&helper).map_err(rt_err);
        put.and(removed)
    }

    /// Run provider steps in the provider's container. A non-zero exit is `provision-failed`; its output is never
    /// passed on (it may hold a password).
    fn exec_steps(&self, provider: &str, pv: &ProviderValues, steps: &[Vec<String>]) -> Result<(), Refusal> {
        for argv in steps {
            let argv = pv.argv(argv)?;
            let r = self.rt.exec(&names::container(provider), &argv, self.settings.exec_timeout_ms).map_err(|e| match e.kind {
                RuntimeErrorKind::Unavailable => Refusal::RuntimeUnavailable,
                _ => Refusal::ProvisionFailed,
            })?;
            if r.exit_code != 0 {
                return Err(Refusal::ProvisionFailed);
            }
        }
        Ok(())
    }

    /// Wait until the container is healthy (or running, without a health check), within the service's own budget
    /// plus `healthGraceMs`. Exited, dead or unhealthy fails at once.
    fn wait_healthy(&self, cid: &str, m: &ServiceManifest) -> Result<(), Refusal> {
        let h = &m.health;
        let budget = h.start_period_ms + (h.retries as u64 + 1) * (h.interval_ms + h.timeout_ms) + self.settings.health_grace_ms;
        let deadline = Instant::now() + Duration::from_millis(budget);
        loop {
            let i = self.rt.inspect(cid).map_err(rt_err)?;
            match i.status {
                ContainerStatus::Running | ContainerStatus::Created | ContainerStatus::Restarting => {}
                _ => return Err(Refusal::Unhealthy),
            }
            match (i.status, i.health) {
                (ContainerStatus::Running, HealthStatus::Healthy) | (ContainerStatus::Running, HealthStatus::None) => return Ok(()),
                (_, HealthStatus::Unhealthy) => return Err(Refusal::Unhealthy),
                _ => {}
            }
            if Instant::now() >= deadline {
                return Err(Refusal::Unhealthy);
            }
            std::thread::sleep(Duration::from_millis(self.settings.health_poll_ms));
        }
    }

    /// Regenerate the Caddyfile from every installed service with a route (minus `exclude`), keep it in the state
    /// and, when an edge service is installed, put it into that container and reload Caddy (see [`caddy`]: the staged
    /// file is validated first, and the loaded config is read back and must serve exactly these routes).
    fn apply_routes(&self, exclude: &[&str]) -> Result<(), Refusal> {
        self.apply_routes_with(exclude, None)
    }

    /// [`Engine::apply_routes`], with one service routed from a manifest that is not stored yet and to another
    /// container (an update: `bos-<id>-next` while a parallel update settles).
    fn apply_routes_with(&self, exclude: &[&str], swap: Option<(&str, &ServiceManifest, &str)>) -> Result<(), Refusal> {
        let all = self.state.installed_all().map_err(io_internal)?;
        let mut routes = Vec::new();
        let mut edge = None;
        for (id, _, stored) in all.iter().filter(|(id, _, _)| !exclude.contains(&id.as_str())) {
            let (m, upstream_host) = match swap {
                Some((sid, sm, host)) if sid == id => (sm, Some(host)),
                _ => (stored, None),
            };
            if let Some(mut r) = route_for(id, m, &self.target)? {
                if let Some(host) = upstream_host {
                    let port = r.upstream.rsplit(':').next().unwrap_or_default().to_string();
                    r.upstream = format!("{host}:{port}");
                }
                routes.push(r);
            }
            if m.is_edge() {
                edge = Some(id.clone());
            }
        }
        let text = caddy::caddyfile(&routes, self.settings.edge_tls);
        battalion_host::store::write_atomic(&self.state.caddyfile_path(), text.as_bytes()).map_err(io_internal)?;
        let Some(edge) = edge else { return Ok(()) };
        let c = names::container(&edge);
        let put = |name: &str| -> Result<(), Refusal> {
            let archive = tar::archive(&[tar::TarFile { name, body: text.as_bytes(), mode: 0o644, uid: 0, gid: 0 }]).ok_or(Refusal::Internal)?;
            self.rt.put_archive(&c, caddy::CADDY_DIR, &archive).map_err(rt_err)
        };
        let exec = |argv: Vec<String>| -> Result<Vec<u8>, Refusal> {
            let r = self.rt.exec(&c, &argv, self.settings.exec_timeout_ms).map_err(|e| match e.kind {
                RuntimeErrorKind::Unavailable => Refusal::RuntimeUnavailable,
                _ => Refusal::EdgeReload,
            })?;
            if r.exit_code != 0 {
                return Err(Refusal::EdgeReload);
            }
            Ok(r.stdout)
        };
        put(caddy::CADDYFILE_NEXT)?;
        exec(caddy::validate_argv())?;
        put(caddy::CADDYFILE)?;
        exec(caddy::reload_argv())?;
        let loaded = exec(caddy::loaded_config_argv())?;
        caddy::verify_loaded(&loaded, &routes).map_err(|_| Refusal::EdgeReload)
    }

    /// Undo an install (on failure, and at the next start). Idempotent: every part tolerates "already gone". Fails
    /// only when the runtime or the state cannot be reached, so the transaction stays open for the next try.
    fn undo_install(&self, rec: &InstallRecord, steps: &[String]) -> Result<(), Refusal> {
        let began = |s: &str| steps.iter().any(|x| x == s);
        let new: Vec<&str> = rec.new_nodes.iter().map(String::as_str).collect();

        // The new instances' state first, so a regenerated route set leaves them out.
        for id in &new {
            self.state.remove_service(id).map_err(io_internal)?;
        }
        if began("route") {
            // The state's Caddyfile is rewritten before the edge is touched. An edge that refuses it (the failure
            // that brought us here, often) must not keep the containers below from being cleaned up: it is audited.
            match self.apply_routes(&new) {
                Err(Refusal::EdgeReload) => {
                    self.audit(ACTOR_ENGINE, OP_INSTALL, &rec.subject, &rec.rid, Some(&rec.plan_sha256), "undo-incomplete: route", Some(Refusal::EdgeReload))?;
                }
                r => r?,
            }
        }

        // Every container this transaction made carries its rid (the service containers and a secrets helper).
        let instance = self.instance_id()?;
        let filter = ListFilter {
            all: true,
            labels: [(LABEL_MANAGED, "true"), (LABEL_INSTANCE, instance.as_str()), (LABEL_RID, rec.rid.as_str())]
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        };
        for c in self.rt.list(&filter).map_err(rt_err)? {
            if c.status == ContainerStatus::Running || c.status == ContainerStatus::Restarting || c.status == ContainerStatus::Paused {
                gone_ok(self.rt.stop(&c.id, self.settings.stop_timeout_ms))?;
            }
            gone_ok(self.rt.remove(&c.id))?;
        }

        // Bindings: deprovision on a provider that existed before (a new provider goes away with its volumes).
        let mut bindings = self.state.bindings().map_err(io_internal)?;
        for b in &rec.provisioned {
            if !began(&format!("provision:{}.{}", b.dependent, b.alias)) {
                continue;
            }
            let key = binding_secret_key(&b.dependent, &b.alias);
            let mut psec = self.state.secrets(&b.provider).map_err(io_internal)?;
            if !new.contains(&b.provider.as_str()) {
                if let (Some(pw), Some(pm)) = (psec.get(&key).cloned(), self.state.manifest(&b.provider).map_err(io_internal)?) {
                    let pv = ProviderValues { provider_id: &b.provider, provider: &pm, params: &b.params, password: &pw, domain: self.target.domain.as_deref() };
                    let steps = pm.provides.get(&b.capability).map(|p| p.deprovision.clone()).unwrap_or_default();
                    match self.exec_steps(&b.provider, &pv, &steps) {
                        Err(Refusal::RuntimeUnavailable) => return Err(Refusal::RuntimeUnavailable),
                        Err(r) => {
                            self.audit(ACTOR_ENGINE, OP_INSTALL, &rec.subject, &rec.rid, Some(&rec.plan_sha256), &format!("undo-incomplete: deprovision {}.{}", b.dependent, b.alias), Some(r))?;
                        }
                        Ok(()) => {}
                    }
                }
            }
            if psec.remove(&key).is_some() {
                if psec.is_empty() {
                    self.state.remove_secrets(&b.provider).map_err(io_internal)?;
                } else {
                    self.state.write_secrets(&b.provider, &psec).map_err(io_internal)?;
                }
            }
            bindings.retain(|x| !(x.dependent == b.dependent && x.alias == b.alias && x.provider == b.provider));
        }
        self.state.write_bindings(&bindings).map_err(io_internal)?;

        // Volumes this transaction made (journaled `made:`), never one it found.
        for s in steps {
            if let Some(v) = s.strip_prefix("made:") {
                gone_ok(self.rt.remove_volume(v))?;
            }
        }

        // Secrets it generated or stored for the new instances; a kept one stays.
        for id in &new {
            let mut sec = self.state.secrets(id).map_err(io_internal)?;
            for s in rec.plan.secrets.iter().filter(|s| s.service == *id && s.action != SecretAction::Keep) {
                sec.remove(&s.name);
            }
            if sec.is_empty() {
                self.state.remove_secrets(id).map_err(io_internal)?;
            } else {
                self.state.write_secrets(id, &sec).map_err(io_internal)?;
            }
        }
        Ok(())
    }

    // ---------------------------------------------------------------- remove

    /// The remove plan: containers removed; volumes deleted or kept; bindings deprovisioned or kept; the route.
    /// An open transaction is settled first, as for an install plan.
    pub fn plan_remove(&self, id: &str, delete_data: bool) -> Result<Plan, Refusal> {
        let _lock = self.state.lock()?;
        self.recover_locked()?;
        self.plan_remove_inner(id, delete_data).map(|(p, _)| p)
    }

    fn plan_remove_inner(&self, id: &str, delete_data: bool) -> Result<(Plan, Vec<StoredBinding>), Refusal> {
        if !battalion_services_api::ids::valid_service_id(id) {
            return Err(Refusal::BadRequest);
        }
        self.state.installed(id).map_err(io_internal)?.ok_or(Refusal::NotInstalled)?;
        let m = self.state.manifest(id).map_err(io_internal)?.ok_or(Refusal::Internal)?;
        let installed: BTreeSet<String> = self.state.service_ids().map_err(io_internal)?.into_iter().collect();
        let bindings = self.state.bindings().map_err(io_internal)?;
        if bindings.iter().any(|b| b.provider == id && b.dependent != id && installed.contains(&b.dependent)) {
            return Err(Refusal::HasDependents);
        }
        let instance = self.instance_id()?;
        let filter = ListFilter {
            all: true,
            labels: [(LABEL_MANAGED, "true"), (LABEL_INSTANCE, instance.as_str()), (LABEL_SERVICE, id)].into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        };
        let mut containers: Vec<String> = self.rt.list(&filter).map_err(rt_err)?.into_iter().map(|c| c.name.trim_start_matches('/').to_string()).collect();
        containers.sort();
        let mut plan = Plan { op: OP_REMOVE.into(), instance_id: instance, subject: id.to_string(), ..Default::default() };
        plan.containers = containers.into_iter().map(|name| PlanContainer { name, service: id.to_string(), version: m.version.clone(), action: ContainerAction::Remove }).collect();
        let vaction = if delete_data { VolumeAction::Delete } else { VolumeAction::Keep };
        plan.volumes = m.volumes.iter().map(|v| PlanVolume { name: names::volume(id, &v.name), action: vaction }).collect();
        if m.secrets.iter().any(|s| matches!(s.target(), Some(SecretTarget::File(_)))) {
            plan.volumes.push(PlanVolume { name: names::secrets_volume(id), action: vaction });
        }
        let baction = if delete_data { BindingAction::Deprovision } else { BindingAction::Keep };
        let mut deprovision = Vec::new();
        for b in bindings.iter().filter(|b| b.dependent == id || b.provider == id) {
            plan.bindings.push(PlanBinding { dependent: b.dependent.clone(), alias: b.alias.clone(), provider: b.provider.clone(), params: b.params.clone(), action: baction });
            if delete_data && b.dependent == id {
                deprovision.push(b.clone());
            }
        }
        if let Some(r) = route_for(id, &m, &self.target)? {
            plan.routes.push(r);
        }
        if delete_data {
            plan.warnings.push(PlanWarning { code: warnings::DELETE_DATA.0.into(), message: warnings::DELETE_DATA.1.into() });
        }
        Ok((plan, deprovision))
    }

    /// Remove `id`, if a fresh plan still hashes to `signed_sha256`. `delete_data` also deprovisions its bindings and
    /// deletes its volumes and secrets. A failure in a deprovision step refuses the remove with the service left as it
    /// was; a failure after that leaves the transaction open, and the next start (or write) finishes it.
    pub fn remove(&self, id: &str, delete_data: bool, signed_sha256: &str, actor: &str) -> Result<RemoveReport, Refusal> {
        let _lock = self.state.lock()?;
        self.recover_locked()?;
        let (plan, deprovision) = self.plan_remove_inner(id, delete_data)?;
        verify_plan(&plan, signed_sha256)?;
        let before = self.state.installed(id).map_err(io_internal)?;
        let rec = RemoveRecord { rid: new_uuid().map_err(io_internal)?, subject: id.to_string(), plan_sha256: signed_sha256.to_string(), plan, delete_data, deprovision, before };
        let detail = serde_json::to_string(&TxRecord::Remove(rec.clone())).map_err(io_internal)?;
        let mut journal = self.state.journal().map_err(io_internal)?;
        let txn = journal.begin(id, OP_REMOVE, &detail).map_err(io_internal)?;
        let tx = Tx { engine: self, journal, tx: txn, steps: RefCell::new(Vec::new()) };
        if let Some(mut inst) = rec.before.clone() {
            inst.state = ServiceState::Removing;
            self.state.write_installed(id, &inst).map_err(io_internal)?;
        }
        // The service must let go of what its bindings hold before they are deprovisioned: a real PostgreSQL refuses to
        // drop a database that has open sessions (CM-E2E-1, reproduced on the simulated server). So its containers stop
        // first; a failed deprovision starts them again, and the service stays as it was.
        let quiesce = !rec.deprovision.is_empty();
        let stop_ms = self.state.manifest(id).ok().flatten().and_then(|m| m.run.and_then(|r| r.stop_timeout_ms)).unwrap_or(self.settings.stop_timeout_ms);
        let deprovisioned = (|| {
            if quiesce {
                for c in &rec.plan.containers {
                    gone_ok(self.rt.stop(&c.name, stop_ms))?;
                }
            }
            self.deprovision_all(&rec, Some(&tx), true)
        })();
        if let Err(r) = deprovisioned {
            if quiesce {
                for c in &rec.plan.containers {
                    let _ = self.rt.start(&c.name);
                }
            }
            // Nothing past the deprovision steps happened: the service stays.
            if let Some(inst) = &rec.before {
                self.state.write_installed(id, inst).map_err(io_internal)?;
            }
            let _ = self.audit(actor, OP_REMOVE, id, &rec.rid, Some(&rec.plan_sha256), &format!("remove-failed: {}", tx.last()), Some(r));
            let _ = tx.journal.abort(txn, r.code());
            return Err(r);
        }
        if let Err(r) = self.finish_remove(&rec, Some(&tx)) {
            let _ = self.audit(actor, OP_REMOVE, id, &rec.rid, Some(&rec.plan_sha256), &format!("remove-interrupted: {}", tx.last()), Some(r));
            return Err(r);
        }
        self.audit(actor, OP_REMOVE, id, &rec.rid, Some(&rec.plan_sha256), if delete_data { "removed-with-data" } else { "removed" }, None)?;
        tx.journal.commit(txn).map_err(io_internal)?;
        Ok(RemoveReport { rid: rec.rid })
    }

    /// The deprovision steps of a remove with data. `strict`: a failure stops (the apply); otherwise it is audited and
    /// the remove goes on (recovery: the person's signed remove is finished).
    fn deprovision_all(&self, rec: &RemoveRecord, tx: Option<&Tx>, strict: bool) -> Result<(), Refusal> {
        for b in &rec.deprovision {
            if let Some(t) = tx {
                t.step(&format!("deprovision:{}.{}", b.dependent, b.alias))?;
            }
            let key = binding_secret_key(&b.dependent, &b.alias);
            let psec = self.state.secrets(&b.provider).map_err(io_internal)?;
            // No password left: a crashed remove already cleaned this binding up.
            let (Some(pw), Some(pm)) = (psec.get(&key), self.state.manifest(&b.provider).map_err(io_internal)?) else { continue };
            let pv = ProviderValues { provider_id: &b.provider, provider: &pm, params: &b.params, password: pw, domain: self.target.domain.as_deref() };
            let steps = pm.provides.get(&b.capability).map(|p| p.deprovision.clone()).unwrap_or_default();
            match self.exec_steps(&b.provider, &pv, &steps) {
                Ok(()) => {}
                Err(r) if strict || r == Refusal::RuntimeUnavailable => return Err(r),
                Err(r) => {
                    self.audit(ACTOR_ENGINE, OP_REMOVE, &rec.subject, &rec.rid, Some(&rec.plan_sha256), &format!("deprovision-failed: {}.{}", b.dependent, b.alias), Some(r))?;
                }
            }
        }
        Ok(())
    }

    /// Everything of a remove after its deprovision steps. Idempotent, so recovery runs it again from the top.
    fn finish_remove(&self, rec: &RemoveRecord, tx: Option<&Tx>) -> Result<(), Refusal> {
        let step = |name: &str| -> Result<(), Refusal> {
            match tx {
                Some(t) => t.step(name),
                None => Ok(()),
            }
        };
        let id = rec.subject.as_str();
        if !rec.plan.routes.is_empty() {
            step("route")?;
            self.apply_routes(&[id])?;
        }
        let stop_ms = self.state.manifest(id).ok().flatten().and_then(|m| m.run.and_then(|r| r.stop_timeout_ms)).unwrap_or(self.settings.stop_timeout_ms);
        for c in &rec.plan.containers {
            step(&format!("stop:{}", c.name))?;
            gone_ok(self.rt.stop(&c.name, stop_ms))?;
            step(&format!("remove:{}", c.name))?;
            gone_ok(self.rt.remove(&c.name))?;
        }
        if rec.delete_data {
            for v in rec.plan.volumes.iter().filter(|v| v.action == VolumeAction::Delete) {
                step(&format!("volume:{}", v.name))?;
                gone_ok(self.rt.remove_volume(&v.name))?;
            }
            step(&format!("secrets:{id}"))?;
            self.state.remove_secrets(id).map_err(io_internal)?;
            for b in &rec.deprovision {
                let key = binding_secret_key(&b.dependent, &b.alias);
                let mut psec = self.state.secrets(&b.provider).map_err(io_internal)?;
                if psec.remove(&key).is_some() {
                    self.state.write_secrets(&b.provider, &psec).map_err(io_internal)?;
                }
            }
            let mut bindings = self.state.bindings().map_err(io_internal)?;
            bindings.retain(|b| b.dependent != id && b.provider != id);
            self.state.write_bindings(&bindings).map_err(io_internal)?;
        }
        step(&format!("forget:{id}"))?;
        self.state.remove_service(id).map_err(io_internal)?;
        Ok(())
    }

    // ---------------------------------------------------------------- recovery

    /// Settle every transaction a crash left open: an install is undone, a remove is finished. Run at start (the
    /// reconcile of section 1.1); every write runs it first too.
    pub fn recover(&self) -> Result<Vec<Recovered>, Refusal> {
        let _lock = self.state.lock()?;
        self.recover_locked()
    }

    fn recover_locked(&self) -> Result<Vec<Recovered>, Refusal> {
        let journal = self.state.journal().map_err(io_internal)?;
        let mut out = Vec::new();
        for p in journal.pending().map_err(io_internal)? {
            let last_step = p.steps.last().cloned();
            let outcome = match serde_json::from_str::<TxRecord>(&p.detail) {
                Ok(TxRecord::Install(rec)) => {
                    self.undo_install(&rec, &p.steps)?;
                    let o = format!("install-undone: {}", last_step.as_deref().unwrap_or("begin"));
                    self.audit(ACTOR_ENGINE, OP_INSTALL, &rec.subject, &rec.rid, Some(&rec.plan_sha256), &o, None)?;
                    journal.abort(p.tx, "undone at start").map_err(io_internal)?;
                    "install-undone"
                }
                Ok(TxRecord::Remove(rec)) => {
                    if rec.delete_data {
                        self.deprovision_all(&rec, None, false)?;
                    }
                    self.finish_remove(&rec, None)?;
                    self.audit(ACTOR_ENGINE, OP_REMOVE, &rec.subject, &rec.rid, Some(&rec.plan_sha256), "remove-finished", None)?;
                    journal.commit(p.tx).map_err(io_internal)?;
                    "remove-finished"
                }
                // An update is finished when its record step began (it had settled), rolled back otherwise. A signed
                // manual rollback is finished.
                Ok(TxRecord::Update(rec)) => {
                    let (o, finished) = self.recover_update(&rec, &p.steps)?;
                    if finished {
                        journal.commit(p.tx).map_err(io_internal)?;
                    } else {
                        journal.abort(p.tx, "rolled back at start").map_err(io_internal)?;
                    }
                    o
                }
                Ok(TxRecord::Rollback(rec)) => {
                    let o = self.recover_rollback(&rec, &p.steps)?;
                    journal.commit(p.tx).map_err(io_internal)?;
                    o
                }
                // Not ours, or unreadable: close it so it cannot block every later write, and say so in the audit.
                Err(_) => {
                    self.audit(ACTOR_ENGINE, &p.op, &p.app, "", None, "journal-entry-unreadable", Some(Refusal::Internal))?;
                    journal.abort(p.tx, "unreadable").map_err(io_internal)?;
                    "unreadable"
                }
            };
            out.push(Recovered { tx: p.tx, op: p.op, subject: p.app, outcome: outcome.into(), last_step });
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn audit(&self, actor: &str, op: &str, subject: &str, rid: &str, plan_sha256: Option<&str>, outcome: &str, refusal: Option<Refusal>) -> Result<(), Refusal> {
        self.state
            .audit_append(AuditLine {
                seq: 0,
                at: 0,
                actor: actor.into(),
                op: op.into(),
                subject: subject.into(),
                rid: (!rid.is_empty()).then(|| rid.to_string()),
                plan_sha256: plan_sha256.map(str::to_string),
                outcome: outcome.into(),
                refusal: refusal.map(|r| r.code().to_string()),
                prev_hash: String::new(),
                hash: String::new(),
            })
            .map(|_| ())
            .map_err(io_internal)
    }
}
