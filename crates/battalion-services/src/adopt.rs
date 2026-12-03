// SPDX-License-Identifier: MPL-2.0
//! Adoption of existing containers (design section 6, slice B5).
//!
//! - [`adoptable_list`]: every container without `org.battalionos.managed=true`, read-only, compose projects grouped.
//! - [`plan_adopt`] / [`apply_adopt`]: `watch` or `manage`, one container or a whole compose project
//!   (`compose:<project>`). Adoption records; it changes nothing in Docker.
//! - [`plan_release`] / [`apply_release`]: forget the record; the container keeps running as it is.
//! - [`status`], [`logs`], [`act`]: what an adopted container offers (start, stop, restart).
//!
//! The one rule: a container that is not adopted is never touched. Every call that acts on a container takes its id
//! from an adoption record and checks that Docker still has that exact container before it acts.

use crate::planner::verify_plan;
use crate::state::{Installed, StateStore};
use battalion_services_api::adopt::{
    AdoptMode, AdoptableContainer, AdoptableList, AdoptedImage, AdoptedManifest, AdoptedRecord, ComposeGroup, ComposeRef, WatchOnlyReason,
    ADOPTED_SCHEMA, COMPOSE_SUBJECT_PREFIX, SOURCE_PLAIN,
};
use battalion_services_api::command::ServiceState;
use battalion_services_api::manifest::DOCKER_SOCKET_MARKS;
use battalion_services_api::names::{self, LABEL_MANAGED};
use battalion_services_api::plan::{warnings, AdoptAction, PlanAdopt, PlanWarning};
use battalion_services_api::runtime::{
    ContainerInspect, ContainerRuntime, ContainerStatus, ContainerView, HealthStatus, ImageRef, ListFilter, LogOptions, LogStream,
    RuntimeErrorKind,
};
use battalion_services_api::{ids, Plan, Refusal};
use std::collections::{BTreeMap, BTreeSet};

/// `version` in an adopted service's `installed.json` (it has no catalog version until its first update).
pub const ADOPTED_VERSION: &str = "adopted";
/// Docker's short container id length: the shortest id prefix a subject may use.
pub const MIN_ID_PREFIX: usize = 12;

fn internal<E: std::fmt::Display>(_: E) -> Refusal {
    Refusal::Internal
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn names_socket(s: &str) -> bool {
    let s = s.to_ascii_lowercase();
    DOCKER_SOCKET_MARKS.iter().any(|m| s.contains(m))
}

/// Why this container can only be watched, from `inspect` alone (cheap, for the listing). A `manage` plan also asks
/// the registry ([`registry_image`]); an image no registry serves is refused there with `watch-only`.
pub fn watch_only_reasons(c: &ContainerInspect) -> Vec<WatchOnlyReason> {
    let mut r = Vec::new();
    if c.host.privileged {
        r.push(WatchOnlyReason::Privileged);
    }
    if c.mounts.iter().any(|m| names_socket(&m.source) || names_socket(&m.target)) {
        r.push(WatchOnlyReason::DockerSocket);
    }
    if c.host.network_mode == "host" || c.networks.iter().any(|n| n == "host") {
        r.push(WatchOnlyReason::HostNetwork);
    }
    if c.host.pid_mode == "host" {
        r.push(WatchOnlyReason::HostPid);
    }
    if c.host.ipc_mode == "host" {
        r.push(WatchOnlyReason::HostIpc);
    }
    if c.host.devices {
        r.push(WatchOnlyReason::Devices);
    }
    if digest_candidates(c).is_empty() {
        r.push(WatchOnlyReason::NoRegistryDigest);
    }
    r
}

/// The repository without a tag: `postgres:16` → `postgres`, `host:5000/x:1` → `host:5000/x`.
fn strip_tag(image: &str) -> &str {
    let image = image.split_once('@').map_or(image, |(r, _)| r);
    match image.rfind(':') {
        Some(i) if !image[i + 1..].contains('/') => &image[..i],
        _ => image,
    }
}

fn norm_repo(s: &str) -> &str {
    s.trim_start_matches("docker.io/").trim_start_matches("library/")
}

/// Every `repository@digest` a container's image could be pinned by, its own repository first: `RepoDigests`, then a
/// `repo@digest` image reference. Pure; [`registry_image`] asks the registry which one it serves.
pub fn digest_candidates(c: &ContainerInspect) -> Vec<AdoptedImage> {
    let want = norm_repo(strip_tag(&c.image));
    let mut v: Vec<AdoptedImage> = c
        .repo_digests
        .iter()
        .filter_map(|rd| rd.split_once('@'))
        .filter(|(_, d)| ids::valid_digest(d))
        .map(|(r, d)| AdoptedImage { reference: r.to_string(), digest: d.to_string() })
        .collect();
    v.sort_by_key(|i| norm_repo(&i.reference) != want);
    if let (Some((r, _)), Some(d)) = (c.image.split_once('@'), &c.image_digest) {
        if ids::valid_digest(d) && !v.iter().any(|i| i.reference == r && &i.digest == d) {
            v.push(AdoptedImage { reference: r.to_string(), digest: d.clone() });
        }
    }
    v
}

/// The image pinned by a digest a registry really serves, or `None` (a local image: watch only).
pub fn registry_image(rt: &dyn ContainerRuntime, c: &ContainerInspect) -> Result<Option<AdoptedImage>, Refusal> {
    for i in digest_candidates(c) {
        let r = ImageRef { repository: i.reference.clone(), digest: i.digest.clone() };
        if rt.registry_has(&r, None).map_err(|e| e.refusal())? {
            return Ok(Some(i));
        }
    }
    Ok(None)
}

fn env_names(c: &ContainerInspect) -> Vec<String> {
    let mut v: Vec<String> = c.env.iter().map(|e| e.split_once('=').map_or(e.as_str(), |(k, _)| k).to_string()).collect();
    v.sort();
    v.dedup();
    v
}

fn env_values(c: &ContainerInspect) -> BTreeMap<String, String> {
    c.env.iter().filter_map(|e| e.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

fn service_state(c: &ContainerInspect) -> ServiceState {
    match c.status {
        ContainerStatus::Running if c.health == HealthStatus::Unhealthy => ServiceState::Unhealthy,
        ContainerStatus::Running => ServiceState::Running,
        ContainerStatus::Restarting => ServiceState::Starting,
        ContainerStatus::Removing => ServiceState::Removing,
        ContainerStatus::Created | ContainerStatus::Paused | ContainerStatus::Exited | ContainerStatus::Dead => ServiceState::Stopped,
    }
}

/// Ids of containers that already have an adoption record.
fn adopted_ids(state: &StateStore) -> Result<BTreeSet<String>, Refusal> {
    Ok(state.adopted_all().map_err(internal)?.into_iter().map(|(_, _, r)| r.container_id).collect())
}

/// Whether a container is out of reach for adoption: managed by a BattalionOS manager (any instance), or the
/// manager's own container.
fn is_managed(c: &ContainerView) -> bool {
    c.labels.get(LABEL_MANAGED).map(String::as_str) == Some("true") || c.name.trim_start_matches('/') == names::MANAGER_CONTAINER
}

fn all_containers(rt: &dyn ContainerRuntime) -> Result<Vec<ContainerView>, Refusal> {
    rt.list(&ListFilter { all: true, labels: Default::default() }).map_err(|e| e.refusal())
}

/// The unmanaged, unadopted containers.
fn candidates(rt: &dyn ContainerRuntime, state: &StateStore) -> Result<Vec<ContainerView>, Refusal> {
    let adopted = adopted_ids(state)?;
    let mut v: Vec<ContainerView> = all_containers(rt)?.into_iter().filter(|c| !is_managed(c) && !adopted.contains(&c.id)).collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(v)
}

fn view_of(c: &ContainerInspect) -> AdoptableContainer {
    AdoptableContainer {
        id: c.id.clone(),
        name: c.name.trim_start_matches('/').to_string(),
        image: c.image.clone(),
        repo_digests: c.repo_digests.clone(),
        state: c.status,
        health: c.health,
        ports: c.ports.clone(),
        mounts: c.mounts.clone(),
        networks: c.networks.clone(),
        created: c.created.clone(),
        env_names: env_names(c),
        compose: ComposeRef::from_labels(&c.labels),
        watch_only: watch_only_reasons(c),
    }
}

/// `adoptable.list`: read-only. A container that vanishes between list and inspect is left out.
pub fn adoptable_list(rt: &dyn ContainerRuntime, state: &StateStore) -> Result<AdoptableList, Refusal> {
    let mut containers = Vec::new();
    for c in candidates(rt, state)? {
        match rt.inspect(&c.id) {
            Ok(i) => containers.push(view_of(&i)),
            Err(e) if e.kind == RuntimeErrorKind::NotFound => continue,
            Err(e) => return Err(e.refusal()),
        }
    }
    let mut groups: BTreeMap<String, ComposeGroup> = BTreeMap::new();
    for c in &containers {
        if let Some(cr) = &c.compose {
            let g = groups.entry(cr.project.clone()).or_insert_with(|| ComposeGroup { project: cr.project.clone(), containers: vec![], manageable: true });
            g.containers.push(c.id.clone());
            g.manageable &= c.watch_only.is_empty();
        }
    }
    Ok(AdoptableList { containers, groups: groups.into_values().collect() })
}

/// A container a subject names: exact id, name, or an id prefix of at least [`MIN_ID_PREFIX`] that is unique.
fn find<'a>(list: &'a [ContainerView], subject: &str) -> Option<&'a ContainerView> {
    let s = subject.trim_start_matches('/');
    if let Some(c) = list.iter().find(|c| c.id == s || c.name.trim_start_matches('/') == s) {
        return Some(c);
    }
    if s.len() >= MIN_ID_PREFIX {
        let mut m = list.iter().filter(|c| c.id.starts_with(s));
        if let (Some(c), None) = (m.next(), m.next()) {
            return Some(c);
        }
    }
    None
}

/// The containers a subject names, inspected, sorted by name.
fn resolve_subject(rt: &dyn ContainerRuntime, state: &StateStore, subject: &str) -> Result<Vec<ContainerInspect>, Refusal> {
    if !ids::valid_subject(subject) {
        return Err(Refusal::BadRequest);
    }
    let cands = candidates(rt, state)?;
    let picked: Vec<&ContainerView> = if let Some(project) = subject.strip_prefix(COMPOSE_SUBJECT_PREFIX) {
        let mut v = Vec::new();
        for c in &cands {
            if ComposeRef::from_labels(&c.labels).is_some_and(|cr| cr.project == project) {
                v.push(c);
            }
        }
        if v.is_empty() {
            return Err(Refusal::UnknownContainer);
        }
        v
    } else {
        match find(&cands, subject) {
            Some(c) => vec![c],
            // It exists but is managed or already adopted: say so rather than "unknown".
            None if find(&all_containers(rt)?, subject).is_some() => return Err(Refusal::NotAdoptable),
            None => return Err(Refusal::UnknownContainer),
        }
    };
    let mut out = Vec::new();
    for c in picked {
        out.push(rt.inspect(&c.id).map_err(|e| if e.kind == RuntimeErrorKind::NotFound { Refusal::UnknownContainer } else { e.refusal() })?);
    }
    Ok(out)
}

/// A service id from a container: `<project>-<service>` for compose, its name otherwise, made to fit the id rule and
/// unique among `taken`.
pub fn service_id_for(c: &ContainerInspect, taken: &BTreeSet<String>) -> String {
    let base_src = match ComposeRef::from_labels(&c.labels) {
        Some(cr) if !cr.service.is_empty() => format!("{}-{}", cr.project, cr.service),
        _ => c.name.trim_start_matches('/').to_string(),
    };
    let mut base = String::new();
    for ch in base_src.to_ascii_lowercase().chars() {
        let ch = if ch.is_ascii_lowercase() || ch.is_ascii_digit() { ch } else { '-' };
        if !(ch == '-' && (base.is_empty() || base.ends_with('-'))) {
            base.push(ch);
        }
    }
    let mut base = base.trim_end_matches('-').to_string();
    if base.len() < 2 {
        base = format!("adopted-{base}").trim_end_matches('-').to_string();
    }
    base.truncate(63);
    let base = base.trim_end_matches('-').to_string();
    let mut n = 1u32;
    loop {
        let cand = if n == 1 {
            base.clone()
        } else {
            let suffix = format!("-{n}");
            let mut b = base.clone();
            b.truncate(63 - suffix.len());
            format!("{}{suffix}", b.trim_end_matches('-'))
        };
        if !taken.contains(&cand) && ids::valid_service_id(&cand) {
            return cand;
        }
        n += 1;
    }
}

/// One container of an adopt plan, with what apply writes.
struct Prepared {
    service: String,
    inspect: ContainerInspect,
    source: String,
    image: Option<AdoptedImage>,
}

fn build_adopt(rt: &dyn ContainerRuntime, state: &StateStore, subject: &str, mode: AdoptMode) -> Result<(Plan, Vec<Prepared>), Refusal> {
    let instance_id = state.instance_id().map_err(internal)?;
    let found = resolve_subject(rt, state, subject)?;
    let mut taken: BTreeSet<String> = state.service_ids().map_err(internal)?.into_iter().collect();
    let mut prepared = Vec::new();
    for c in found {
        let image = match mode {
            AdoptMode::Manage if !watch_only_reasons(&c).is_empty() => return Err(Refusal::WatchOnly),
            AdoptMode::Manage => Some(registry_image(rt, &c)?.ok_or(Refusal::WatchOnly)?),
            AdoptMode::Watch => None,
        };
        let service = service_id_for(&c, &taken);
        taken.insert(service.clone());
        let source = ComposeRef::from_labels(&c.labels).map_or_else(|| SOURCE_PLAIN.to_string(), |cr| cr.source());
        prepared.push(Prepared { service, inspect: c, source, image });
    }
    let mut plan = Plan { op: "adopt".into(), instance_id, subject: subject.to_string(), ..Default::default() };
    for p in &prepared {
        let c = &p.inspect;
        plan.adopt.push(PlanAdopt {
            container_id: c.id.clone(),
            name: c.name.trim_start_matches('/').to_string(),
            service: p.service.clone(),
            mode,
            source: p.source.clone(),
            reference: c.image.clone(),
            digest: p.image.as_ref().map(|i| i.digest.clone()),
            binds: c.mounts.iter().filter(|m| m.kind == "bind").map(|m| m.target.clone()).collect(),
            env: if mode == AdoptMode::Manage { env_names(c) } else { vec![] },
            action: AdoptAction::Adopt,
        });
    }
    let w = |(code, message): (&str, &str)| PlanWarning { code: code.into(), message: message.into() };
    if mode == AdoptMode::Manage && prepared.iter().any(|p| p.source != SOURCE_PLAIN) {
        plan.warnings.push(w(warnings::COMPOSE_FIGHT));
    }
    if plan.adopt.iter().any(|a| !a.binds.is_empty()) {
        plan.warnings.push(w(warnings::BIND_MOUNT));
    }
    if plan.adopt.iter().any(|a| !a.env.is_empty()) {
        plan.warnings.push(w(warnings::ENV_TO_SECRETS));
    }
    // CM-SEC4 L2: `adopted.json` keeps these as they are (the recreate needs them), outside the secrets file.
    if mode == AdoptMode::Manage && prepared.iter().any(|p| p.inspect.command.as_ref().is_some_and(|c| !c.is_empty()) || p.inspect.entrypoint.as_ref().is_some_and(|c| !c.is_empty()) || !p.inspect.labels.is_empty()) {
        plan.warnings.push(w(warnings::ARGS_IN_STATE));
    }
    Ok((plan, prepared))
}

/// `plan adopt`: what adopting would record. Pure.
pub fn plan_adopt(rt: &dyn ContainerRuntime, state: &StateStore, subject: &str, mode: AdoptMode) -> Result<Plan, Refusal> {
    build_adopt(rt, state, subject, mode).map(|(p, _)| p)
}

/// `adopt`: re-plans under the one-writer lock and records only if the fresh plan hashes to `plan_sha256`. Answers
/// the service ids recorded. Nothing in Docker changes. On a failed write, every record this call made is removed.
pub fn apply_adopt(rt: &dyn ContainerRuntime, state: &StateStore, subject: &str, mode: AdoptMode, plan_sha256: &str) -> Result<Vec<String>, Refusal> {
    let _lock = state.lock()?;
    let (plan, prepared) = build_adopt(rt, state, subject, mode)?;
    verify_plan(&plan, plan_sha256)?;
    let at = now_ms();
    let mut done: Vec<String> = Vec::new();
    let r = (|| -> std::io::Result<()> {
        for p in &prepared {
            let c = &p.inspect;
            done.push(p.service.clone());
            let record = AdoptedRecord {
                container_id: c.id.clone(),
                container_name: c.name.trim_start_matches('/').to_string(),
                mode,
                adopted_at: at,
                source: p.source.clone(),
            };
            let (manifest_sha256, image_digest) = match (&p.image, mode) {
                (Some(img), AdoptMode::Manage) => {
                    state.write_secrets(&p.service, &env_values(c))?;
                    let m = AdoptedManifest {
                        schema: ADOPTED_SCHEMA,
                        id: p.service.clone(),
                        container_name: record.container_name.clone(),
                        image: img.clone(),
                        ports: c.ports.clone(),
                        mounts: c.mounts.clone(),
                        env: env_names(c),
                        restart: c.host.restart_policy.clone(),
                        networks: c.networks.clone(),
                        command: c.command.clone(),
                        entrypoint: c.entrypoint.clone(),
                        user: c.user.clone(),
                        labels: c.labels.clone(),
                    };
                    (state.write_adopted_manifest(&p.service, &m)?, img.digest.clone())
                }
                _ => (String::new(), c.image_digest.clone().unwrap_or_default()),
            };
            let inst = Installed {
                version: ADOPTED_VERSION.into(),
                manifest_sha256,
                image_digest,
                container_id: c.id.clone(),
                state: service_state(c),
                service: None,
                previous: None,
                adopted: Some(record),
            };
            state.write_installed(&p.service, &inst)?;
        }
        Ok(())
    })();
    if r.is_err() {
        for id in &done {
            let _ = state.remove_service(id);
            let _ = state.remove_secrets(id);
        }
        return Err(Refusal::Internal);
    }
    Ok(done)
}

/// The adopted services a release subject names: a service id, or `compose:<project>` (every adopted member).
fn release_targets(state: &StateStore, subject: &str) -> Result<Vec<(String, AdoptedRecord)>, Refusal> {
    if !ids::valid_subject(subject) {
        return Err(Refusal::BadRequest);
    }
    if let Some(project) = subject.strip_prefix(COMPOSE_SUBJECT_PREFIX) {
        let v: Vec<(String, AdoptedRecord)> =
            state.adopted_all().map_err(internal)?.into_iter().filter(|(_, _, r)| r.compose_project() == Some(project)).map(|(id, _, r)| (id, r)).collect();
        return if v.is_empty() { Err(Refusal::UnknownService) } else { Ok(v) };
    }
    if !ids::valid_service_id(subject) {
        return Err(Refusal::UnknownService);
    }
    match state.installed(subject).map_err(internal)? {
        None => Err(Refusal::UnknownService),
        Some(Installed { adopted: None, .. }) => Err(Refusal::NotAdopted),
        Some(Installed { adopted: Some(r), .. }) => Ok(vec![(subject.to_string(), r)]),
    }
}

/// `plan release`: built from the records alone, so a container that is gone can still be released.
pub fn plan_release(state: &StateStore, subject: &str) -> Result<Plan, Refusal> {
    let instance_id = state.instance_id().map_err(internal)?;
    let mut plan = Plan { op: "release".into(), instance_id, subject: subject.to_string(), ..Default::default() };
    for (id, r) in release_targets(state, subject)? {
        let m = state.adopted_manifest(&id).map_err(internal)?;
        plan.adopt.push(PlanAdopt {
            container_id: r.container_id.clone(),
            name: r.container_name.clone(),
            service: id,
            mode: r.mode,
            source: r.source.clone(),
            reference: m.as_ref().map(|m| m.image.reference.clone()).unwrap_or_default(),
            digest: m.as_ref().map(|m| m.image.digest.clone()),
            binds: vec![],
            env: vec![],
            action: AdoptAction::Release,
        });
    }
    Ok(plan)
}

/// `release`: forget the records (and a `manage` adoption's secrets copy). The containers keep running as they are.
pub fn apply_release(state: &StateStore, subject: &str, plan_sha256: &str) -> Result<Vec<String>, Refusal> {
    let _lock = state.lock()?;
    let plan = plan_release(state, subject)?;
    verify_plan(&plan, plan_sha256)?;
    let mut out = Vec::new();
    for a in &plan.adopt {
        state.remove_secrets(&a.service).map_err(internal)?;
        state.remove_service(&a.service).map_err(internal)?;
        out.push(a.service.clone());
    }
    Ok(out)
}

/// The adopted record of a service, and Docker's view of exactly that container. Refuses when the record's container
/// is gone or was taken over by a manager since (then it is no longer ours to touch).
fn adopted_container(rt: &dyn ContainerRuntime, state: &StateStore, id: &str) -> Result<(Installed, AdoptedRecord, ContainerInspect), Refusal> {
    if !ids::valid_service_id(id) {
        return Err(Refusal::UnknownService);
    }
    let inst = state.installed(id).map_err(internal)?.ok_or(Refusal::UnknownService)?;
    let rec = inst.adopted.clone().ok_or(Refusal::NotAdopted)?;
    let c = rt.inspect(&rec.container_id).map_err(|e| if e.kind == RuntimeErrorKind::NotFound { Refusal::UnknownContainer } else { e.refusal() })?;
    if c.id != rec.container_id {
        return Err(Refusal::UnknownContainer);
    }
    if c.labels.get(LABEL_MANAGED).map(String::as_str) == Some("true") {
        return Err(Refusal::NotAdoptable);
    }
    Ok((inst, rec, c))
}

/// An adopted service's record and its container now. The stored state is brought up to date.
pub fn status(rt: &dyn ContainerRuntime, state: &StateStore, id: &str) -> Result<(Installed, ContainerInspect), Refusal> {
    let (mut inst, _, c) = adopted_container(rt, state, id)?;
    let now = service_state(&c);
    if inst.state != now {
        inst.state = now;
        state.write_installed(id, &inst).map_err(internal)?;
    }
    Ok((inst, c))
}

pub fn logs(rt: &dyn ContainerRuntime, state: &StateStore, id: &str, opts: &LogOptions) -> Result<LogStream, Refusal> {
    let (_, rec, _) = adopted_container(rt, state, id)?;
    rt.logs(&rec.container_id, opts).map_err(|e| e.refusal())
}

/// What `watch` (and `manage`) offer on an adopted container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Start,
    Stop,
    Restart,
}

/// Start, stop or restart an adopted container (only by its recorded id). Answers the new state.
pub fn act(rt: &dyn ContainerRuntime, state: &StateStore, id: &str, action: Action, stop_timeout_ms: u64) -> Result<ServiceState, Refusal> {
    let _lock = state.lock()?;
    let (mut inst, rec, _) = adopted_container(rt, state, id)?;
    let cid = rec.container_id.as_str();
    let r = match action {
        Action::Start => rt.start(cid),
        Action::Stop => rt.stop(cid, stop_timeout_ms),
        Action::Restart => rt.stop(cid, stop_timeout_ms).and_then(|_| rt.start(cid)),
    };
    r.map_err(|e| e.refusal())?;
    let c = rt.inspect(cid).map_err(|e| e.refusal())?;
    inst.state = service_state(&c);
    state.write_installed(id, &inst).map_err(internal)?;
    Ok(inst.state)
}
