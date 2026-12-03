// SPDX-License-Identifier: MPL-2.0
//! Update, automatic rollback and manual rollback (design section 7.3, slice A5).
//!
//! ```text
//! update (signed, journaled; the plan is made again and must hash to what was signed):
//!   pull:<id>  verify:<id>          the new image by digest; the old version keeps running
//!   network:<name>                  the networks the new manifest needs
//!   backup:<id>  snapshot:<bid>     when the plan says backup (update.backup, or stateSchema goes up): a snapshot of
//!                                   the old version's `backup: true` volumes by the helper run (section 7.4). A
//!                                   backup that fails stops the update before any change.
//!   volume:<name> [made:<name>]     volumes the new manifest adds
//!   secrets:<id>                    secrets the new manifest adds (generated; kept ones stay)
//!   recreate:  [drop-prev] stop:<id> rename-prev:<id> create:<id> [secret-files:<id>] start:<id> health:<id>
//!              [route] settle:<id>
//!   parallel:  create:<id> [secret-files:<id>] start:<id> health:<id> [route] settle:<id>
//!              [drop-prev] stop:<id> rename-prev:<id> rename-next:<id> [route]
//!   record:<id>                     installed.json {version: new, previous: old (+ the snapshot id)}, previous/
//!   commit
//!
//! automatic rollback (unsigned, actor `engine`, audited as `health.rollback`), when anything after the pull fails,
//! and at the next start for an update a crash left before its record step:
//!   routes back; every container of this transaction removed; the old container renamed back to bos-<id>;
//!   stateSchema unchanged  -> start the old one                                   `rolled-back`
//!   stateSchema went up    -> restore the snapshot into the volumes, then start   `rolled-back-restored`
//!   went up, no snapshot   -> the service is left `failed`, nothing started       `rollback-failed: no-snapshot`
//!   volumes and secrets the update added are removed. A crash after the record step is finished, not rolled back.
//!
//! manual rollback (signed): back to `previous` while bos-<id>-prev exists.
//!   [backup:<id> snapshot:<bid>]    across a stateSchema change: the current data is backed up first
//!   stop:<id> (current, renamed bos-<id>-next)  [restore:<id> restored]  rename-prev:<id> start:<id> health:<id>
//!   record:<id>  remove:<id>  [route]  commit
//!   Refused when the stateSchema differs and the update left no snapshot. A crash is finished at the next start.
//! ```
//!
//! Containers are followed by their Docker id, which a rename keeps, so every step can run again after a crash.
//!
//! CM-BKP-1: a service "has data" when it has `backup: true` volumes OR a provider provisioned a Postgres database for it
//! (a `database` binding whose `url` output is `postgres://`/`postgresql://`). Every snapshot and restore above covers
//! both: the volumes as tarballs, each database as a `pg_dump -Fc` taken and restored by the `bos-backup` helper on the
//! provider's network. The helper image is checked against its cosign key before a snapshot is taken.

use super::*;
use crate::backup::{self, BackupConfig, BackupKind, BackupSubject, DbTarget};
use crate::planner::{manifest_refusal, max_mb, min_mb};
use crate::state::Previous;
use battalion_services_api::manifest::Strategy;
use battalion_services_api::range::VersionRange;
use battalion_services_api::plan::{PlanFit, PlanImage, PlanSecret};
use battalion_services_api::runtime::{ContainerInspect, ContainerSpec, Labels};

const OP_UPDATE: &str = "update";
const OP_ROLLBACK: &str = "rollback";
const OP_HEALTH_ROLLBACK: &str = "health.rollback";

/// What an update is asked to do: the new manifest of an installed service (same id).
pub struct UpdateRequest<'a> {
    pub manifest: &'a ServiceManifest,
    /// The exact manifest text as signed. `None`: the parsed manifest is written back.
    pub manifest_json: Option<&'a str>,
    /// What the person explicitly accepts (CM-SEC4 M2, M3). Both show in the plan, so the signature covers them.
    pub allow: UpdateAllow,
}

/// Changes an update refuses unless asked for: going back to an older version (the plan then says `downgrade: true`)
/// and dropping or swapping the image's cosign key (the plan then carries `signature-removed` or `key-changed`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UpdateAllow {
    pub downgrade: bool,
    pub key_change: bool,
}

/// How the image signing key changes between two manifests (CM-SEC4 M3). A first key on a so far unsigned image is no
/// change (it only adds a check).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyChange {
    Same,
    /// The installed image was signed; the new one carries no key.
    Removed,
    /// Both are signed, by different keys.
    Changed,
}

fn cosign_key(m: &ServiceManifest) -> Option<String> {
    // PEM text compared without line-ending or surrounding whitespace differences.
    m.signature.as_ref().and_then(|s| s.cosign.as_ref()).map(|k| k.key.split_whitespace().collect::<String>())
}

/// [`KeyChange`] from `old` to `new`.
pub fn key_change(old: &ServiceManifest, new: &ServiceManifest) -> KeyChange {
    match (cosign_key(old), cosign_key(new)) {
        (Some(_), None) => KeyChange::Removed,
        (Some(a), Some(b)) if a != b => KeyChange::Changed,
        _ => KeyChange::Same,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UpdateOutcome {
    /// The new version settled and is installed.
    Updated,
    /// The new version failed; the old one runs again on its data (`update-failed {rolledBack: true}`).
    RolledBack,
    /// The new version failed after changing the data format; the snapshot was restored and the old one runs.
    RolledBackRestored,
    /// The new version failed and the old one could not be brought back (no snapshot across a schema change, or it
    /// did not become healthy). The service is `failed`; a person decides.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateReport {
    pub rid: String,
    pub outcome: UpdateOutcome,
    /// Why the new version was rolled back (`unhealthy` most often). `None` when updated.
    pub reason: Option<Refusal>,
    /// The step that failed.
    pub failed_step: Option<String>,
    /// The snapshot taken before the update.
    pub backup: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollbackReport {
    pub rid: String,
    /// The snapshot restored (a rollback across a stateSchema change).
    pub restored: Option<String>,
    /// The snapshot of the current data taken before that restore.
    pub backup: Option<String>,
}

/// The journal `detail` of an update: everything rollback and recovery need, including both manifest texts (they
/// hold placeholders, never secret values).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct UpdateRecord {
    rid: String,
    subject: String,
    plan_sha256: String,
    plan: Plan,
    strategy: Strategy,
    old_cid: String,
    old_installed: Installed,
    old_manifest: String,
    new_manifest: String,
    backup: bool,
    /// A bos-<id>-prev from an earlier update, removed to make room.
    drop_prev: Option<String>,
    /// Secrets this update generates (removed again on rollback).
    new_secrets: Vec<String>,
    route_changed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RollbackRecord {
    rid: String,
    subject: String,
    plan_sha256: String,
    plan: Plan,
    cur_cid: String,
    prev_cid: String,
    cur_manifest: String,
    prev_manifest: String,
    prev: Previous,
    /// The snapshot to restore (stateSchema differs).
    restore: Option<String>,
    /// Back up the current data first.
    backup: bool,
    route_changed: bool,
}

struct UpdateCtx {
    old_cid: String,
    old_installed: Installed,
    old_manifest: String,
    new_manifest: String,
    backup: bool,
    drop_prev: Option<String>,
    new_secrets: Vec<String>,
    route_changed: bool,
}

struct RollbackCtx {
    cur_cid: String,
    prev_cid: String,
    cur_manifest: String,
    prev_manifest: String,
    prev: Previous,
    restore: Option<String>,
    backup: bool,
    route_changed: bool,
}

fn warning((code, message): (&str, &str)) -> PlanWarning {
    PlanWarning { code: code.into(), message: message.into() }
}

fn parse_text(t: &str) -> Result<ServiceManifest, Refusal> {
    ServiceManifest::parse(t).map_err(|_| Refusal::Internal)
}

/// `(manifest volume name, docker volume name)` of each `backup: true` volume.
fn backup_volumes(id: &str, m: &ServiceManifest) -> Vec<(String, String)> {
    m.volumes.iter().filter(|v| v.backup).map(|v| (v.name.clone(), names::volume(id, &v.name))).collect()
}

/// Whether a provider's outputs describe a Postgres database (`bos-backup` dumps those).
fn is_postgres(outputs: &BTreeMap<String, String>) -> bool {
    outputs.get("url").is_some_and(|u| u.starts_with("postgres://") || u.starts_with("postgresql://"))
}

fn snapshot_of(steps: &[String]) -> Option<String> {
    steps.iter().rev().find_map(|s| s.strip_prefix("snapshot:")).map(str::to_string)
}

impl Engine<'_> {
    // ---------------------------------------------------------------- snapshots (CM-BKP-1)

    /// The Postgres databases providers provisioned for `id` under manifest `m`, with the binding's connection values.
    fn db_targets(&self, id: &str, m: &ServiceManifest) -> Result<Vec<DbTarget>, Refusal> {
        let mut out = Vec::new();
        for b in self.state.bindings().map_err(io_internal)?.into_iter().filter(|b| b.dependent == id && m.depends.iter().any(|d| d.alias == b.alias)) {
            let pm = self.state.manifest(&b.provider).map_err(io_internal)?.ok_or(Refusal::NoProvider)?;
            let psec = self.state.secrets(&b.provider).map_err(io_internal)?;
            let password = psec.get(&binding_secret_key(&b.dependent, &b.alias)).ok_or(Refusal::Internal)?;
            let pv = ProviderValues { provider_id: &b.provider, provider: &pm, params: &b.params, password, domain: self.target.domain.as_deref() };
            let o = pv.outputs(&b.capability)?;
            if !is_postgres(&o) {
                continue;
            }
            let get = |k: &str| o.get(k).cloned().filter(|v| !v.is_empty()).ok_or(Refusal::Internal);
            out.push(DbTarget {
                alias: b.alias.clone(),
                network: names::provider_network(&b.provider),
                host: get("host")?,
                port: get("port")?.parse().map_err(|_| Refusal::Internal)?,
                database: get("database")?,
                user: get("user")?,
                password: password.clone(),
            });
        }
        Ok(out)
    }

    /// What a snapshot of `id` (manifest `m`, container `container`) holds: its backup volumes and its databases.
    fn subject(&self, id: &str, m: &ServiceManifest, container: &str) -> Result<BackupSubject, Refusal> {
        Ok(BackupSubject {
            service: id.to_string(),
            version: m.version.clone(),
            image_digest: m.image.digest.clone(),
            state_schema: m.state_schema,
            container: container.to_string(),
            volumes: backup_volumes(id, m),
            dump: None,
            databases: self.db_targets(id, m)?,
        })
    }

    /// The backups config for taking a snapshot: the helper image checked against its cosign key first (the helper
    /// mounts all of a service's data). A restore within the same transaction uses the image already pulled by digest.
    fn checked_backups(&self) -> Result<&BackupConfig, Refusal> {
        let cfg = self.backups.as_ref().ok_or(Refusal::NoSnapshot)?;
        if let Some(key) = &cfg.cosign_key {
            self.verifier.ok_or(Refusal::ImageSignature)?.verify(&cfg.helper, key)?;
        }
        Ok(cfg)
    }

    /// The size the snapshot an update or rollback of `id` takes would have before compression (plan preview,
    /// "Backup before update: <size>"). `None` when no snapshot would be taken or no helper is configured. Not part of
    /// the signed plan: the size changes while the service runs.
    pub fn backup_estimate(&self, id: &str) -> Result<Option<u64>, Refusal> {
        if self.backups.is_none() || !battalion_services_api::ids::valid_service_id(id) {
            return Ok(None);
        }
        let inst = self.state.installed(id).map_err(io_internal)?.ok_or(Refusal::NotInstalled)?;
        let m = self.state.manifest(id).map_err(io_internal)?.ok_or(Refusal::Internal)?;
        let subject = self.subject(id, &m, &inst.container_id)?;
        if !subject.has_data() {
            return Ok(None);
        }
        let cfg = self.checked_backups()?;
        backup::backup_estimate(self.rt, cfg, &subject).map(Some)
    }

    // ---------------------------------------------------------------- shared parts

    fn stop_ms(&self, m: &ServiceManifest) -> u64 {
        m.run.as_ref().and_then(|r| r.stop_timeout_ms).unwrap_or(self.settings.stop_timeout_ms)
    }

    /// A container we own by this exact name, or `None` when there is none. A foreign one is a conflict.
    fn owned_named(&self, name: &str) -> Result<Option<String>, Refusal> {
        let instance = self.instance_id()?;
        match self.rt.inspect(name) {
            Ok(i) if names::owned_by(&i.labels, &instance) => Ok(Some(i.id)),
            Ok(_) => Err(Refusal::NameConflict),
            Err(e) if e.kind == RuntimeErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.refusal()),
        }
    }

    fn rid_filter(&self, rid: &str) -> Result<ListFilter, Refusal> {
        let instance = self.instance_id()?;
        Ok(ListFilter {
            all: true,
            labels: [(LABEL_MANAGED, "true"), (LABEL_INSTANCE, instance.as_str()), (LABEL_RID, rid)].into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        })
    }

    /// The container spec of `id` from manifest `m` under `name`, with `${dep.*}` from its stored bindings.
    fn service_spec(&self, id: &str, m: &ServiceManifest, name: &str, secrets: &BTreeMap<String, String>, labels: Labels) -> Result<ContainerSpec, Refusal> {
        let bindings: Vec<StoredBinding> = self.state.bindings().map_err(io_internal)?.into_iter().filter(|b| b.dependent == id && m.depends.iter().any(|d| d.alias == b.alias)).collect();
        let mut deps = BTreeMap::new();
        for b in &bindings {
            let pm = self.state.manifest(&b.provider).map_err(io_internal)?.ok_or(Refusal::NoProvider)?;
            let psec = self.state.secrets(&b.provider).map_err(io_internal)?;
            let password = psec.get(&binding_secret_key(&b.dependent, &b.alias)).ok_or(Refusal::Internal)?;
            let pv = ProviderValues { provider_id: &b.provider, provider: &pm, params: &b.params, password, domain: self.target.domain.as_deref() };
            deps.insert(b.alias.clone(), pv.outputs(&b.capability)?);
        }
        let route = route_for(id, m, &self.target)?;
        let values = ServiceValues { id, manifest: m, secrets, deps: &deps, domain: self.target.domain.as_deref(), route: route.as_ref() };
        let mut cspec = spec::container_spec(&values, labels, spec::networks(id, m, &bindings, self.target.edge_network()), self.settings.stop_timeout_ms)?;
        cspec.name = name.to_string();
        Ok(cspec)
    }

    /// Watch a container for `m`'s `update.settleMs`: an exit, a restart or `unhealthy` fails at once.
    fn settle(&self, cid: &str, m: &ServiceManifest) -> Result<(), Refusal> {
        let deadline = Instant::now() + Duration::from_millis(m.settle_ms());
        let restarts = self.rt.inspect(cid).map_err(rt_err)?.restart_count;
        loop {
            let i = self.rt.inspect(cid).map_err(rt_err)?;
            if i.status != ContainerStatus::Running || i.health == HealthStatus::Unhealthy || i.restart_count != restarts {
                return Err(Refusal::Unhealthy);
            }
            if Instant::now() >= deadline {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(self.settings.health_poll_ms));
        }
    }

    /// Dependents' version ranges must still hold for `m` (a provider update), and `m`'s own dependencies must be
    /// bound to installed providers in range. A new dependency is not set up by an update (remove and reinstall).
    fn check_update_deps(&self, id: &str, m: &ServiceManifest) -> Result<(), Refusal> {
        let bindings = self.state.bindings().map_err(io_internal)?;
        for d in &m.depends {
            let b = bindings.iter().find(|b| b.dependent == id && b.alias == d.alias).ok_or(Refusal::NoProvider)?;
            let pm = self.state.manifest(&b.provider).map_err(io_internal)?.ok_or(Refusal::NoProvider)?;
            let range = VersionRange::parse(&d.version).ok_or(Refusal::ManifestInvalid)?;
            if pm.id != d.service || !pm.provides.contains_key(&d.needs) {
                return Err(Refusal::NoProvider);
            }
            if !range.matches(&pm.semver()) {
                return Err(Refusal::VersionOutOfRange);
            }
        }
        for b in bindings.iter().filter(|b| b.provider == id && b.dependent != id) {
            let Some(dm) = self.state.manifest(&b.dependent).map_err(io_internal)? else { continue };
            if !m.provides.contains_key(&b.capability) {
                return Err(Refusal::NoProvider);
            }
            if let Some(d) = dm.depends.iter().find(|d| d.alias == b.alias) {
                let range = VersionRange::parse(&d.version).ok_or(Refusal::ManifestInvalid)?;
                if !range.matches(&m.semver()) {
                    return Err(Refusal::VersionOutOfRange);
                }
            }
        }
        Ok(())
    }

    // ---------------------------------------------------------------- update

    /// The update plan (what a device is shown and signs). An open transaction is settled first.
    pub fn plan_update(&self, req: &UpdateRequest) -> Result<Plan, Refusal> {
        let _lock = self.state.lock()?;
        self.recover_locked()?;
        self.plan_update_inner(req).map(|(p, _)| p)
    }

    fn plan_update_inner(&self, req: &UpdateRequest) -> Result<(Plan, UpdateCtx), Refusal> {
        let m = req.manifest;
        m.validate().map_err(|e| manifest_refusal(&e))?;
        let id = m.id.as_str();
        let inst = self.state.installed(id).map_err(io_internal)?.ok_or(Refusal::NotInstalled)?;
        if inst.adopted.is_some() || inst.service.is_some() {
            return Err(Refusal::BadRequest);
        }
        let old_text = self.state.manifest_text(id).map_err(io_internal)?.ok_or(Refusal::Internal)?;
        let old = parse_text(&old_text)?;
        if old.version == m.version && old.image.digest == m.image.digest {
            return Err(Refusal::AlreadyInstalled);
        }
        // CM-SEC4 M2: an older signed release is a rollback attack unless the person asked for exactly that.
        let downgrade = m.semver() < old.semver();
        if downgrade && !req.allow.downgrade {
            return Err(Refusal::Downgrade);
        }
        // CM-SEC4 M3: dropping or swapping the image key would let a catalog publish an image nobody signed.
        let keys = key_change(&old, m);
        if keys != KeyChange::Same && !req.allow.key_change {
            return Err(Refusal::ImageKeyChanged);
        }
        let info = self.rt.info().map_err(rt_err)?;
        if !m.supports(&info.platform()) {
            return Err(Refusal::PlatformUnsupported);
        }
        let strategy = m.strategy();
        let schema_up = m.state_schema > old.state_schema;
        // Two versions on one data format only: a parallel update shares the volumes while both run.
        if strategy == Strategy::Parallel && (m.is_edge() || m.state_schema != old.state_schema) {
            return Err(Refusal::ManifestInvalid);
        }
        self.check_update_deps(id, m)?;

        let old_cid = self.rt.inspect(&inst.container_id).map_err(rt_err)?.id;
        let drop_prev = self.owned_named(&names::container_prev(id))?;
        if strategy == Strategy::Parallel && self.owned_named(&names::container_next(id))?.is_some() {
            return Err(Refusal::NameConflict);
        }

        // Secrets: kept ones stay, new generated ones are made; a new `ask` secret needs `configure`.
        let have = self.state.secrets(id).map_err(io_internal)?;
        let mut secrets = Vec::new();
        let mut new_secrets = Vec::new();
        let mut dry = have.clone();
        for s in &m.secrets {
            let action = if have.contains_key(&s.name) {
                SecretAction::Keep
            } else if s.ask.is_some() {
                return Err(Refusal::BadRequest);
            } else {
                new_secrets.push(s.name.clone());
                dry.insert(s.name.clone(), String::new());
                SecretAction::Generate
            };
            secrets.push(PlanSecret { service: id.to_string(), name: s.name.clone(), action, value_sha256: None });
        }
        // Every placeholder must fill now, not fail after the old version was stopped.
        self.service_spec(id, m, &names::container(id), &dry, Labels::new())?;

        let backup = self.subject(id, &old, &old_cid)?.has_data() && (m.update_backup() || schema_up);
        if backup && self.backups.is_none() {
            return Err(Refusal::NoSnapshot);
        }

        let mut plan = Plan { op: OP_UPDATE.into(), instance_id: self.instance_id()?, subject: id.to_string(), backup, downgrade, ..Default::default() };
        plan.images.push(PlanImage { service: id.to_string(), reference: m.image.reference.clone(), digest: m.image.digest.clone(), signed: m.image_signed() });
        if drop_prev.is_some() {
            plan.containers.push(PlanContainer { name: names::container_prev(id), service: id.to_string(), version: String::new(), action: ContainerAction::Remove });
        }
        match strategy {
            Strategy::Recreate => {
                plan.containers.push(PlanContainer { name: names::container(id), service: id.to_string(), version: old.version.clone(), action: ContainerAction::Rename });
                plan.containers.push(PlanContainer { name: names::container(id), service: id.to_string(), version: m.version.clone(), action: ContainerAction::Recreate });
            }
            Strategy::Parallel => {
                plan.containers.push(PlanContainer { name: names::container_next(id), service: id.to_string(), version: m.version.clone(), action: ContainerAction::Create });
                plan.containers.push(PlanContainer { name: names::container(id), service: id.to_string(), version: old.version.clone(), action: ContainerAction::Rename });
            }
        }
        let bindings = self.state.bindings().map_err(io_internal)?;
        let mine: Vec<StoredBinding> = bindings.iter().filter(|b| b.dependent == id && m.depends.iter().any(|d| d.alias == b.alias)).cloned().collect();
        plan.networks = spec::networks(id, m, &mine, self.target.edge_network());
        let old_vols: BTreeSet<String> = old.volumes.iter().map(|v| v.name.clone()).collect();
        for v in &m.volumes {
            let action = if old_vols.contains(&v.name) { VolumeAction::Keep } else { VolumeAction::Create };
            plan.volumes.push(PlanVolume { name: names::volume(id, &v.name), action });
        }
        if m.secrets.iter().any(|s| matches!(s.target(), Some(SecretTarget::File(_)))) {
            plan.volumes.push(PlanVolume { name: names::secrets_volume(id), action: VolumeAction::Keep });
        }
        plan.secrets = secrets;
        for b in bindings.iter().filter(|b| b.dependent == id || b.provider == id) {
            plan.bindings.push(PlanBinding { dependent: b.dependent.clone(), alias: b.alias.clone(), provider: b.provider.clone(), params: b.params.clone(), action: BindingAction::Keep });
        }
        let new_route = route_for(id, m, &self.target)?;
        let route_changed = new_route != route_for(id, &old, &self.target)?;
        // CM-SEC4 M5: the new version may not move onto a route another installed service serves.
        if let Some(r) = new_route.as_ref().filter(|_| route_changed) {
            let all = self.state.installed_all().map_err(io_internal)?;
            let others: Vec<(&str, &ServiceManifest)> = all.iter().filter(|(oid, _, _)| oid != id).map(|(oid, _, om)| (oid.as_str(), om)).collect();
            crate::planner::check_routes_free(std::slice::from_ref(r), &others, &self.target)?;
        }
        plan.routes = new_route.into_iter().collect();

        // Fit: a recreate swaps the old version's memory for the new one's; a parallel update needs both at once.
        let used: u64 = self.state.installed_all().map_err(io_internal)?.iter().map(|(_, _, im)| min_mb(im)).sum();
        let base = info.total_memory_mb.saturating_sub(self.target.reserve_mb);
        let free = match strategy {
            Strategy::Recreate => base.saturating_sub(used.saturating_sub(min_mb(&old))),
            Strategy::Parallel => base.saturating_sub(used),
        };
        if min_mb(m) > free {
            return Err(Refusal::DoesNotFit);
        }
        let ok = max_mb(m) <= free;
        plan.fit = Some(PlanFit { need_mb: min_mb(m), free_mb: free, ok });
        if downgrade {
            plan.warnings.push(warning(warnings::DOWNGRADE));
        }
        match keys {
            KeyChange::Removed => plan.warnings.push(warning(warnings::SIGNATURE_REMOVED)),
            KeyChange::Changed => plan.warnings.push(warning(warnings::KEY_CHANGED)),
            KeyChange::Same => {}
        }
        if !m.image_signed() {
            plan.warnings.push(warning(warnings::UNSIGNED_IMAGE));
        }
        if !ok {
            plan.warnings.push(warning(warnings::LOW_MEMORY));
        }
        if schema_up {
            plan.warnings.push(warning(warnings::STATE_SCHEMA_UP));
        }
        let new_text = match req.manifest_json {
            Some(t) => t.to_string(),
            None => serde_json::to_string_pretty(m).map_err(io_internal)?,
        };
        Ok((plan, UpdateCtx { old_cid, old_installed: inst, old_manifest: old_text, new_manifest: new_text, backup, drop_prev, new_secrets, route_changed }))
    }

    /// Update to `req`, if a fresh plan still hashes to `signed_sha256`. A failure before anything changed (pull,
    /// verify, backup) is refused. A failure after that rolls back on its own and is answered as a report with the
    /// outcome; when the rollback itself cannot finish (Docker went away) it is refused and the next start finishes it.
    pub fn update(&self, req: &UpdateRequest, signed_sha256: &str, actor: &str) -> Result<UpdateReport, Refusal> {
        let _lock = self.state.lock()?;
        self.recover_locked()?;
        let (plan, ctx) = self.plan_update_inner(req)?;
        verify_plan(&plan, signed_sha256)?;
        let rec = UpdateRecord {
            rid: new_uuid().map_err(io_internal)?,
            subject: req.manifest.id.clone(),
            plan_sha256: signed_sha256.to_string(),
            plan,
            strategy: req.manifest.strategy(),
            old_cid: ctx.old_cid,
            old_installed: ctx.old_installed,
            old_manifest: ctx.old_manifest,
            new_manifest: ctx.new_manifest,
            backup: ctx.backup,
            drop_prev: ctx.drop_prev,
            new_secrets: ctx.new_secrets,
            route_changed: ctx.route_changed,
        };
        let detail = serde_json::to_string(&TxRecord::Update(rec.clone())).map_err(io_internal)?;
        let mut journal = self.state.journal().map_err(io_internal)?;
        let txn = journal.begin(&rec.subject, OP_UPDATE, &detail).map_err(io_internal)?;
        let tx = Tx { engine: self, journal, tx: txn, steps: RefCell::new(Vec::new()) };
        let id = rec.subject.as_str();
        self.write_state(id, &rec.old_installed, ServiceState::Updating)?;

        match self.run_update(&tx, &rec) {
            Ok(cid) => {
                let steps = tx.steps.borrow().clone();
                tx.step(&format!("record:{id}"))?;
                self.record_update(&rec, &cid, snapshot_of(&steps))?;
                tx.step("commit")?;
                self.audit(actor, OP_UPDATE, id, &rec.rid, Some(&rec.plan_sha256), "updated", None)?;
                tx.journal.commit(txn).map_err(io_internal)?;
                Ok(UpdateReport { rid: rec.rid, outcome: UpdateOutcome::Updated, reason: None, failed_step: None, backup: snapshot_of(&steps) })
            }
            Err(reason) => {
                let last = tx.last();
                let steps = tx.steps.borrow().clone();
                let changed = steps.iter().any(|s| s == "drop-prev" || s.starts_with("create:") || s.starts_with("stop:") || s.starts_with("made:"));
                let _ = self.audit(actor, OP_UPDATE, id, &rec.rid, Some(&rec.plan_sha256), &format!("update-failed: {last}"), Some(reason));
                let outcome = self.roll_back_update(&rec, &steps)?;
                if outcome != UpdateOutcome::Failed {
                    self.audit(ACTOR_ENGINE, OP_HEALTH_ROLLBACK, id, &rec.rid, Some(&rec.plan_sha256), rollback_word(outcome), Some(reason))?;
                }
                let _ = tx.journal.abort(txn, &format!("{}: {last}", reason.code()));
                if !changed {
                    return Err(reason);
                }
                Ok(UpdateReport { rid: rec.rid, outcome, reason: Some(reason), failed_step: Some(last), backup: snapshot_of(&steps) })
            }
        }
    }

    fn write_state(&self, id: &str, base: &Installed, state: ServiceState) -> Result<(), Refusal> {
        let mut i = base.clone();
        i.state = state;
        self.state.write_installed(id, &i).map_err(io_internal)
    }

    /// Everything up to (not including) the record step. Answers the new container's id.
    fn run_update(&self, tx: &Tx, rec: &UpdateRecord) -> Result<String, Refusal> {
        let id = rec.subject.as_str();
        let m = parse_text(&rec.new_manifest)?;
        let old = parse_text(&rec.old_manifest)?;

        tx.step(&format!("pull:{id}"))?;
        let img = spec::image_ref(&m);
        let got = self.rt.pull(&img, None).map_err(rt_err)?;
        tx.step(&format!("verify:{id}"))?;
        if got != img.digest {
            return Err(Refusal::DigestMismatch);
        }
        if let Some(key) = m.signature.as_ref().and_then(|s| s.cosign.as_ref()) {
            self.verifier.ok_or(Refusal::ImageSignature)?.verify(&img, &key.key)?;
        }
        for net in &rec.plan.networks {
            tx.step(&format!("network:{net}"))?;
            self.rt.ensure_network(net, false).map_err(rt_err)?;
        }
        if rec.backup {
            tx.step(&format!("backup:{id}"))?;
            let cfg = self.checked_backups()?;
            let entry = backup::backup_run(self.rt, cfg, &self.subject(id, &old, &rec.old_cid)?, BackupKind::PreUpdate)?;
            tx.step(&format!("snapshot:{}", entry.id))?;
        }

        let labels = names::labels(&rec.plan.instance_id, id, &m.version, &rec.rid);
        for v in rec.plan.volumes.iter().filter(|v| v.action == VolumeAction::Create) {
            tx.step(&format!("volume:{}", v.name))?;
            if self.rt.ensure_volume(&v.name, &labels).map_err(rt_err)?.created {
                tx.step(&format!("made:{}", v.name))?;
            }
        }
        tx.step(&format!("secrets:{id}"))?;
        let mut secrets = self.state.secrets(id).map_err(io_internal)?;
        for s in &m.secrets {
            if let (Some(g), false) = (&s.generate, secrets.contains_key(&s.name)) {
                secrets.insert(s.name.clone(), random_hex(g.bytes)?);
            }
        }
        self.state.write_secrets(id, &secrets).map_err(io_internal)?;
        let files = spec::secret_files(&m, &secrets)?;
        let stop_old_ms = self.stop_ms(&old);

        let drop_prev = |tx: &Tx| -> Result<(), Refusal> {
            if let Some(p) = &rec.drop_prev {
                tx.step("drop-prev")?;
                gone_ok(self.rt.stop(p, 1_000))?;
                gone_ok(self.rt.remove(p))?;
            }
            Ok(())
        };
        let create_start = |tx: &Tx, name: &str| -> Result<String, Refusal> {
            tx.step(&format!("create:{id}"))?;
            let cid = self.rt.create(&self.service_spec(id, &m, name, &secrets, labels.clone())?).map_err(rt_err)?;
            if !files.is_empty() {
                tx.step(&format!("secret-files:{id}"))?;
                self.put_secret_files(id, &m, &labels, &files)?;
            }
            tx.step(&format!("start:{id}"))?;
            self.rt.start(&cid).map_err(rt_err)?;
            tx.step(&format!("health:{id}"))?;
            self.wait_healthy(&cid, &m)?;
            Ok(cid)
        };

        match rec.strategy {
            Strategy::Recreate => {
                drop_prev(tx)?;
                tx.step(&format!("stop:{id}"))?;
                self.rt.stop(&rec.old_cid, stop_old_ms).map_err(rt_err)?;
                tx.step(&format!("rename-prev:{id}"))?;
                self.rt.rename(&rec.old_cid, &names::container_prev(id)).map_err(rt_err)?;
                let cid = create_start(tx, &names::container(id))?;
                // The edge's Caddyfile lives in its container (put there by the engine), so a new edge container starts
                // with none of the routes: it gets them all again (CM-E2E-1: a Caddy update left every site unrouted).
                if rec.route_changed || m.is_edge() {
                    tx.step("route")?;
                    self.apply_routes_with(&[], Some((id, &m, &names::container(id))))?;
                }
                tx.step(&format!("settle:{id}"))?;
                self.settle(&cid, &m)?;
                Ok(cid)
            }
            Strategy::Parallel => {
                let cid = create_start(tx, &names::container_next(id))?;
                let routed = !rec.plan.routes.is_empty() || rec.route_changed;
                if routed {
                    tx.step("route")?;
                    self.apply_routes_with(&[], Some((id, &m, &names::container_next(id))))?;
                }
                tx.step(&format!("settle:{id}"))?;
                self.settle(&cid, &m)?;
                drop_prev(tx)?;
                tx.step(&format!("stop:{id}"))?;
                self.rt.stop(&rec.old_cid, stop_old_ms).map_err(rt_err)?;
                tx.step(&format!("rename-prev:{id}"))?;
                self.rt.rename(&rec.old_cid, &names::container_prev(id)).map_err(rt_err)?;
                tx.step(&format!("rename-next:{id}"))?;
                self.rt.rename(&cid, &names::container(id)).map_err(rt_err)?;
                if routed {
                    tx.step("route-final")?;
                    self.apply_routes_with(&[], Some((id, &m, &names::container(id))))?;
                }
                Ok(cid)
            }
        }
    }

    /// The record step: idempotent (it writes from the journal record, never copies what is current).
    fn record_update(&self, rec: &UpdateRecord, cid: &str, snapshot: Option<String>) -> Result<(), Refusal> {
        let id = rec.subject.as_str();
        let m = parse_text(&rec.new_manifest)?;
        let old = parse_text(&rec.old_manifest)?;
        self.state.write_previous_manifest(id, &rec.old_manifest).map_err(io_internal)?;
        let sha = self.state.write_manifest(id, &rec.new_manifest, None).map_err(io_internal)?;
        let installed = Installed {
            version: m.version.clone(),
            manifest_sha256: sha,
            image_digest: m.image.digest.clone(),
            container_id: cid.to_string(),
            state: ServiceState::Running,
            service: None,
            previous: Some(Previous {
                version: old.version.clone(),
                manifest_sha256: rec.old_installed.manifest_sha256.clone(),
                image_digest: old.image.digest.clone(),
                state_schema: old.state_schema,
                backup_id: snapshot,
            }),
            adopted: None,
        };
        self.state.write_installed(id, &installed).map_err(io_internal)
    }

    /// Put the old version back (automatic rollback, and recovery of an update that had not reached its record step).
    /// Idempotent. Fails only when Docker or the state cannot be reached, so the transaction stays open.
    fn roll_back_update(&self, rec: &UpdateRecord, steps: &[String]) -> Result<UpdateOutcome, Refusal> {
        let id = rec.subject.as_str();
        let began = |s: &str| steps.iter().any(|x| x == s);
        let old = parse_text(&rec.old_manifest)?;
        let new = parse_text(&rec.new_manifest)?;
        let fail = |why: &str, r: Refusal| -> Result<UpdateOutcome, Refusal> {
            self.write_state(id, &Installed { previous: None, ..rec.old_installed.clone() }, ServiceState::Failed)?;
            self.audit(ACTOR_ENGINE, OP_HEALTH_ROLLBACK, id, &rec.rid, Some(&rec.plan_sha256), &format!("rollback-failed: {why}"), Some(r))?;
            Ok(UpdateOutcome::Failed)
        };

        // Routes back to what the state says (the old manifest, bos-<id>).
        if began("route") || began("route-final") {
            self.apply_routes(&[])?;
        }
        if began(&format!("backup:{id}")) {
            backup::remove_stale_helpers(self.rt)?;
        }
        // Every container of this transaction (the new one, a secrets helper).
        for c in self.rt.list(&self.rid_filter(&rec.rid)?).map_err(rt_err)? {
            gone_ok(self.rt.stop(&c.id, self.stop_ms(&new)))?;
            gone_ok(self.rt.remove(&c.id))?;
        }
        let i = match self.rt.inspect(&rec.old_cid) {
            Ok(i) => i,
            Err(e) if e.kind == RuntimeErrorKind::NotFound => return fail("the old container is gone", Refusal::NoPrevious),
            Err(e) => return Err(e.refusal()),
        };
        if i.name.trim_start_matches('/') != names::container(id) {
            self.rt.rename(&rec.old_cid, &names::container(id)).map_err(rt_err)?;
        }

        // The data: the new version may have changed its format once it started.
        let mut outcome = UpdateOutcome::RolledBack;
        if began(&format!("start:{id}")) && new.state_schema > old.state_schema {
            let Some(snap) = snapshot_of(steps) else {
                if i.status == ContainerStatus::Running {
                    gone_ok(self.rt.stop(&rec.old_cid, self.stop_ms(&old)))?;
                }
                return fail("no-snapshot", Refusal::NoSnapshot);
            };
            let cfg = self.backups.as_ref().ok_or(Refusal::NoSnapshot)?;
            backup::backup_restore(self.rt, cfg, &self.subject(id, &old, &rec.old_cid)?, &snap)?;
            outcome = UpdateOutcome::RolledBackRestored;
        }

        if self.rt.inspect(&rec.old_cid).map_err(rt_err)?.status != ContainerStatus::Running {
            self.rt.start(&rec.old_cid).map_err(rt_err)?;
        }
        if let Err(r) = self.wait_healthy(&rec.old_cid, &old) {
            if r == Refusal::RuntimeUnavailable {
                return Err(r);
            }
            return fail("the old version did not become healthy", r);
        }

        // What the update added.
        for s in steps {
            if let Some(v) = s.strip_prefix("made:") {
                gone_ok(self.rt.remove_volume(v))?;
            }
        }
        if !rec.new_secrets.is_empty() {
            let mut sec = self.state.secrets(id).map_err(io_internal)?;
            for n in &rec.new_secrets {
                sec.remove(n);
            }
            self.state.write_secrets(id, &sec).map_err(io_internal)?;
        }
        // A dropped bos-<id>-prev took the older previous version with it.
        let previous = if began("drop-prev") { None } else { rec.old_installed.previous.clone() };
        self.state.write_installed(id, &Installed { container_id: rec.old_cid.clone(), state: ServiceState::Running, previous, ..rec.old_installed.clone() }).map_err(io_internal)?;
        Ok(outcome)
    }

    /// Recovery of an update a crash left open: finished when its record step began, rolled back otherwise.
    pub(super) fn recover_update(&self, rec: &UpdateRecord, steps: &[String]) -> Result<(&'static str, bool), Refusal> {
        let id = rec.subject.as_str();
        if steps.iter().any(|s| *s == format!("record:{id}") || s == "commit") {
            let cid = self
                .rt
                .list(&self.rid_filter(&rec.rid)?)
                .map_err(rt_err)?
                .into_iter()
                .find(|c| c.name.trim_start_matches('/') == names::container(id))
                .map(|c| c.id)
                .ok_or(Refusal::Internal)?;
            self.record_update(rec, &cid, snapshot_of(steps))?;
            self.audit(ACTOR_ENGINE, OP_UPDATE, id, &rec.rid, Some(&rec.plan_sha256), "update-finished", None)?;
            return Ok(("update-finished", true));
        }
        let outcome = self.roll_back_update(rec, steps)?;
        if outcome != UpdateOutcome::Failed {
            let last = steps.last().map(String::as_str).unwrap_or("begin");
            self.audit(ACTOR_ENGINE, OP_HEALTH_ROLLBACK, id, &rec.rid, Some(&rec.plan_sha256), &format!("{} (at start, after {last})", rollback_word(outcome)), None)?;
        }
        Ok((if outcome == UpdateOutcome::Failed { "update-failed" } else { "update-rolled-back" }, false))
    }

    // ---------------------------------------------------------------- manual rollback

    /// The plan of a manual rollback to `previous`. An open transaction is settled first.
    pub fn plan_rollback(&self, id: &str) -> Result<Plan, Refusal> {
        let _lock = self.state.lock()?;
        self.recover_locked()?;
        self.plan_rollback_inner(id).map(|(p, _)| p)
    }

    fn plan_rollback_inner(&self, id: &str) -> Result<(Plan, RollbackCtx), Refusal> {
        if !battalion_services_api::ids::valid_service_id(id) {
            return Err(Refusal::BadRequest);
        }
        let inst = self.state.installed(id).map_err(io_internal)?.ok_or(Refusal::NotInstalled)?;
        let prev = inst.previous.clone().ok_or(Refusal::NoPrevious)?;
        let prev_text = self.state.previous_manifest_text(id).map_err(io_internal)?.ok_or(Refusal::NoPrevious)?;
        let pm = parse_text(&prev_text)?;
        let cur_text = self.state.manifest_text(id).map_err(io_internal)?.ok_or(Refusal::Internal)?;
        let cm = parse_text(&cur_text)?;
        let prev_cid = self.owned_named(&names::container_prev(id))?.ok_or(Refusal::NoPrevious)?;
        if self.rt.inspect(&prev_cid).map_err(rt_err)?.labels.get(names::LABEL_VERSION) != Some(&prev.version) {
            return Err(Refusal::NoPrevious);
        }
        if self.owned_named(&names::container_next(id))?.is_some() {
            return Err(Refusal::NameConflict);
        }
        let cur_cid = self.rt.inspect(&inst.container_id).map_err(rt_err)?.id;
        let restore = if cm.state_schema != pm.state_schema && self.subject(id, &pm, &prev_cid)?.has_data() {
            let snap = prev.backup_id.clone().ok_or(Refusal::NoSnapshot)?;
            self.backups.as_ref().ok_or(Refusal::NoSnapshot)?;
            Some(snap)
        } else {
            None
        };
        let backup = restore.is_some() && self.subject(id, &cm, &cur_cid)?.has_data();
        self.check_update_deps(id, &pm)?;

        let mut plan = Plan { op: OP_ROLLBACK.into(), instance_id: self.instance_id()?, subject: id.to_string(), backup, ..Default::default() };
        plan.images.push(PlanImage { service: id.to_string(), reference: pm.image.reference.clone(), digest: pm.image.digest.clone(), signed: pm.image_signed() });
        plan.containers.push(PlanContainer { name: names::container(id), service: id.to_string(), version: cm.version.clone(), action: ContainerAction::Remove });
        plan.containers.push(PlanContainer { name: names::container_prev(id), service: id.to_string(), version: pm.version.clone(), action: ContainerAction::Rename });
        for v in &pm.volumes {
            let action = if restore.is_some() && v.backup { VolumeAction::Restore } else { VolumeAction::Keep };
            plan.volumes.push(PlanVolume { name: names::volume(id, &v.name), action });
        }
        let new_route = route_for(id, &pm, &self.target)?;
        let route_changed = new_route != route_for(id, &cm, &self.target)?;
        plan.routes = new_route.into_iter().collect();
        if restore.is_some() {
            plan.warnings.push(warning(warnings::RESTORE_DATA));
        }
        Ok((plan, RollbackCtx { cur_cid, prev_cid, cur_manifest: cur_text, prev_manifest: prev_text, prev, restore, backup, route_changed }))
    }

    /// Roll `id` back to its previous version, if a fresh plan still hashes to `signed_sha256`.
    pub fn rollback(&self, id: &str, signed_sha256: &str, actor: &str) -> Result<RollbackReport, Refusal> {
        let _lock = self.state.lock()?;
        self.recover_locked()?;
        let (plan, ctx) = self.plan_rollback_inner(id)?;
        verify_plan(&plan, signed_sha256)?;
        // The snapshot must be there before anything changes.
        if let Some(snap) = &ctx.restore {
            let cfg = self.checked_backups()?;
            if !backup::backup_list(self.rt, cfg, id)?.iter().any(|b| &b.id == snap) {
                return Err(Refusal::NoSnapshot);
            }
        }
        let rec = RollbackRecord {
            rid: new_uuid().map_err(io_internal)?,
            subject: id.to_string(),
            plan_sha256: signed_sha256.to_string(),
            plan,
            cur_cid: ctx.cur_cid,
            prev_cid: ctx.prev_cid,
            cur_manifest: ctx.cur_manifest,
            prev_manifest: ctx.prev_manifest,
            prev: ctx.prev,
            restore: ctx.restore,
            backup: ctx.backup,
            route_changed: ctx.route_changed,
        };
        let detail = serde_json::to_string(&TxRecord::Rollback(rec.clone())).map_err(io_internal)?;
        let mut journal = self.state.journal().map_err(io_internal)?;
        let txn = journal.begin(id, OP_ROLLBACK, &detail).map_err(io_internal)?;
        let tx = Tx { engine: self, journal, tx: txn, steps: RefCell::new(Vec::new()) };
        match self.finish_rollback(&rec, Some(&tx), &[]) {
            Ok(snapshot) => {
                self.audit(actor, OP_ROLLBACK, id, &rec.rid, Some(&rec.plan_sha256), if rec.restore.is_some() { "rolled-back-restored" } else { "rolled-back" }, None)?;
                tx.journal.commit(txn).map_err(io_internal)?;
                Ok(RollbackReport { rid: rec.rid, restored: rec.restore, backup: snapshot })
            }
            Err(r) if r == Refusal::RuntimeUnavailable || r == Refusal::Internal => {
                // Left open: the next start (or write) finishes the signed rollback.
                let _ = self.audit(actor, OP_ROLLBACK, id, &rec.rid, Some(&rec.plan_sha256), &format!("rollback-interrupted: {}", tx.last()), Some(r));
                Err(r)
            }
            Err(r) => {
                let _ = self.audit(actor, OP_ROLLBACK, id, &rec.rid, Some(&rec.plan_sha256), &format!("rollback-failed: {}", tx.last()), Some(r));
                let _ = tx.journal.abort(txn, r.code());
                Err(r)
            }
        }
    }

    /// The steps of a manual rollback, each safe to run again (`done`: the steps journaled before a crash). Answers the
    /// snapshot of the current data, when one was taken. When the previous version does not become healthy: without a
    /// restore, the current version is put back and runs; after a restore, the service is left `failed`.
    fn finish_rollback(&self, rec: &RollbackRecord, tx: Option<&Tx>, done: &[String]) -> Result<Option<String>, Refusal> {
        let id = rec.subject.as_str();
        let step = |name: &str| -> Result<(), Refusal> {
            match tx {
                Some(t) => t.step(name),
                None => Ok(()),
            }
        };
        let did = |s: &str| done.iter().any(|x| x == s);
        let cm = parse_text(&rec.cur_manifest)?;
        let pm = parse_text(&rec.prev_manifest)?;
        let recorded = did(&format!("record:{id}"));
        let exists = |cid: &str| -> Result<Option<ContainerInspect>, Refusal> {
            match self.rt.inspect(cid) {
                Ok(i) => Ok(Some(i)),
                Err(e) if e.kind == RuntimeErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.refusal()),
            }
        };

        let mut snapshot = snapshot_of(done);
        if rec.backup && snapshot.is_none() && !recorded && !did("restored") {
            step(&format!("backup:{id}"))?;
            let cfg = self.checked_backups()?;
            let entry = backup::backup_run(self.rt, cfg, &self.subject(id, &cm, &rec.cur_cid)?, BackupKind::PreUpdate)?;
            step(&format!("snapshot:{}", entry.id))?;
            snapshot = Some(entry.id);
        }
        if !recorded {
            step(&format!("stop:{id}"))?;
            if let Some(i) = exists(&rec.cur_cid)? {
                gone_ok(self.rt.stop(&rec.cur_cid, self.stop_ms(&cm)))?;
                if i.name.trim_start_matches('/') == names::container(id) {
                    self.rt.rename(&rec.cur_cid, &names::container_next(id)).map_err(rt_err)?;
                }
            }
            if let (Some(snap), false) = (&rec.restore, did("restored")) {
                step(&format!("restore:{id}"))?;
                let cfg = self.backups.as_ref().ok_or(Refusal::NoSnapshot)?;
                backup::backup_restore(self.rt, cfg, &self.subject(id, &pm, &rec.prev_cid)?, snap)?;
                step("restored")?;
            }
            step(&format!("rename-prev:{id}"))?;
            let pi = exists(&rec.prev_cid)?.ok_or(Refusal::NoPrevious)?;
            if pi.name.trim_start_matches('/') != names::container(id) {
                self.rt.rename(&rec.prev_cid, &names::container(id)).map_err(rt_err)?;
            }
            step(&format!("start:{id}"))?;
            if pi.status != ContainerStatus::Running {
                self.rt.start(&rec.prev_cid).map_err(rt_err)?;
            }
            step(&format!("health:{id}"))?;
            if let Err(r) = self.wait_healthy(&rec.prev_cid, &pm) {
                if r == Refusal::RuntimeUnavailable {
                    return Err(r);
                }
                return self.rollback_unhealthy(rec, &cm, r);
            }
            step(&format!("record:{id}"))?;
        }
        let sha = self.state.write_manifest(id, &rec.prev_manifest, None).map_err(io_internal)?;
        self.state
            .write_installed(
                id,
                &Installed {
                    version: pm.version.clone(),
                    manifest_sha256: sha,
                    image_digest: pm.image.digest.clone(),
                    container_id: rec.prev_cid.clone(),
                    state: ServiceState::Running,
                    service: None,
                    previous: None,
                    adopted: None,
                },
            )
            .map_err(io_internal)?;
        self.state.remove_previous(id).map_err(io_internal)?;
        step(&format!("remove:{id}"))?;
        gone_ok(self.rt.stop(&rec.cur_cid, self.stop_ms(&cm)))?;
        gone_ok(self.rt.remove(&rec.cur_cid))?;
        // An edge that is back serves the Caddyfile it had then: it gets today's routes (CM-E2E-1).
        if rec.route_changed || pm.is_edge() {
            step("route")?;
            self.apply_routes(&[])?;
        }
        step("commit")?;
        Ok(snapshot)
    }

    /// The previous version did not come up. Without a restore the data is untouched: put the current version back.
    /// After a restore the current version cannot read the data: leave the service `failed`.
    fn rollback_unhealthy(&self, rec: &RollbackRecord, cm: &ServiceManifest, r: Refusal) -> Result<Option<String>, Refusal> {
        let id = rec.subject.as_str();
        gone_ok(self.rt.stop(&rec.prev_cid, 1_000))?;
        let inst = self.state.installed(id).map_err(io_internal)?.ok_or(Refusal::Internal)?;
        if rec.restore.is_some() {
            self.write_state(id, &inst, ServiceState::Failed)?;
            return Err(r);
        }
        self.rt.rename(&rec.prev_cid, &names::container_prev(id)).map_err(rt_err)?;
        self.rt.rename(&rec.cur_cid, &names::container(id)).map_err(rt_err)?;
        self.rt.start(&rec.cur_cid).map_err(rt_err)?;
        if self.wait_healthy(&rec.cur_cid, cm).is_err() {
            self.write_state(id, &inst, ServiceState::Failed)?;
        }
        Err(r)
    }

    /// Recovery of a manual rollback a crash left open: it was signed, so it is finished.
    pub(super) fn recover_rollback(&self, rec: &RollbackRecord, steps: &[String]) -> Result<&'static str, Refusal> {
        let id = rec.subject.as_str();
        if steps.iter().any(|s| s.starts_with("backup:") || s.starts_with("restore:")) {
            backup::remove_stale_helpers(self.rt)?;
        }
        match self.finish_rollback(rec, None, steps) {
            Ok(_) => {
                self.audit(ACTOR_ENGINE, OP_ROLLBACK, id, &rec.rid, Some(&rec.plan_sha256), "rollback-finished", None)?;
                Ok("rollback-finished")
            }
            Err(r) if r == Refusal::RuntimeUnavailable || r == Refusal::Internal => Err(r),
            Err(r) => {
                self.audit(ACTOR_ENGINE, OP_ROLLBACK, id, &rec.rid, Some(&rec.plan_sha256), "rollback-failed", Some(r))?;
                Ok("rollback-failed")
            }
        }
    }
}

fn rollback_word(o: UpdateOutcome) -> &'static str {
    match o {
        UpdateOutcome::RolledBackRestored => "rolled-back-restored",
        UpdateOutcome::Failed => "rollback-failed",
        _ => "rolled-back",
    }
}
