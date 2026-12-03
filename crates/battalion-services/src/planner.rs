// SPDX-License-Identifier: MPL-2.0
//! The planner (design sections 3.1 and 7.2): what an install would do, and its `planSha256`.
//!
//! ```text
//! plan: resolve deps -> fit check -> names free? -> images to pull, containers, networks, volumes, secrets to
//!       generate, bindings to provision, routes, warnings -> planSha256
//! ```
//!
//! Planning is pure with respect to the target: it reads the runtime (`info`, `list`) and the state store, and changes
//! nothing. `apply` (a later slice) plans again and runs only when the fresh plan hashes the same ([`verify_plan`]),
//! so a device signs exactly what it saw.
//!
//! **Fit check.** `need` is the sum of `memoryMinMb` of the services this plan adds (`memoryMb` when no minimum is
//! given). `free` is the target's total memory, minus [`Target::reserve_mb`] (the OS and Docker), minus the
//! `memoryMinMb` of every installed service. The plan is refused (`does-not-fit`) when `need > free`; it carries the
//! `low-memory` warning when the minimums fit but the `memoryMb` limits do not (`fit.ok` is then false).

use crate::resolver::{resolve, Catalog, Node, Resolution};
use crate::state::StateStore;
use battalion_services_api::manifest::{Expose, ManifestError, PortRef, SecretTarget};
use battalion_services_api::names::{self, owned_by};
use battalion_services_api::placeholder::{self, Context, Placeholder};
use battalion_services_api::plan::{
    warnings, ContainerAction, PlanBinding, PlanContainer, PlanFit, PlanImage, PlanRoute, PlanSecret, PlanVolume, PlanWarning, SecretAction,
    VolumeAction,
};
use battalion_services_api::runtime::ListFilter;
use battalion_services_api::{ContainerRuntime, Plan, Refusal, ServiceManifest};
use std::collections::{BTreeMap, BTreeSet};

/// What the planner knows about the target besides the runtime. Every value is a setting of the host with a default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Target {
    /// `${target.domain}`; `domain: "auto"` routes become `<id>.<domain>`. None: no Caddy routes (This PC).
    pub domain: Option<String>,
    /// Memory kept for the OS and Docker, out of the fit check's `free`.
    pub reserve_mb: u64,
    /// The network the edge and its upstreams share. `None`: `bos-edge` (section 7.1). A test sets its own.
    pub edge_network: Option<String>,
}

impl Target {
    /// The edge network's name.
    pub fn edge_network(&self) -> &str {
        self.edge_network.as_deref().unwrap_or(names::NETWORK_EDGE)
    }
}

/// The binding key a provider template may use (`${binding.password}`): generated per binding at apply.
pub const BINDING_KEYS: &[&str] = &["password"];
/// The keys `${self.<key>}` may name.
pub const SELF_KEYS: &[&str] = &["id", "name", "version", "container"];

pub struct PlanInput<'a> {
    /// The service to install (validated here).
    pub manifest: &'a ServiceManifest,
    pub catalog: &'a dyn Catalog,
    pub target: &'a Target,
    /// sha256 of each `ask` secret the person typed: (instance id, secret name) → sha256. Never the value.
    pub asked: &'a BTreeMap<(String, String), String>,
}

/// The refusal a manifest error maps to.
pub fn manifest_refusal(e: &ManifestError) -> Refusal {
    match e {
        ManifestError::Refused(_) => Refusal::ManifestRefused,
        ManifestError::Placeholder { .. } => Refusal::UnknownPlaceholder,
        _ => Refusal::ManifestInvalid,
    }
}

fn internal<E>(_: E) -> Refusal {
    Refusal::Internal
}

/// Plan the install of `input.manifest`. Answers the plan (hash it with [`Plan::sha256`]) and the resolution the
/// executor will walk.
pub fn plan_install(rt: &dyn ContainerRuntime, state: &StateStore, input: &PlanInput) -> Result<(Plan, Resolution), Refusal> {
    let root = input.manifest;
    root.validate().map_err(|e| manifest_refusal(&e))?;
    let instance_id = state.instance_id().map_err(internal)?;

    let installed_all = state.installed_all().map_err(internal)?;
    let installed: BTreeMap<String, ServiceManifest> = installed_all.iter().map(|(id, _, m)| (id.clone(), m.clone())).collect();
    // An adopted container holds its id too (it is not in `installed_all`, having no service.json).
    if installed.contains_key(&root.id) || state.installed(&root.id).map_err(internal)?.is_some() {
        return Err(Refusal::AlreadyInstalled);
    }
    let info = rt.info().map_err(|e| e.refusal())?;
    let bindings = state.bindings().map_err(internal)?;
    let res = resolve(root, &installed, &bindings, input.catalog, &info.platform())?;
    for n in res.new_nodes() {
        if n.id != root.id {
            n.manifest.validate().map_err(|e| manifest_refusal(&e))?;
        }
    }

    // Names free? A container with our name and another instance label (or none) is never touched.
    let existing = rt.list(&ListFilter { all: true, labels: Default::default() }).map_err(|e| e.refusal())?;
    for n in res.new_nodes() {
        let ours = [names::container(&n.id), names::container_next(&n.id), names::container_prev(&n.id)];
        if let Some(c) = existing.iter().find(|c| ours.iter().any(|o| o == c.name.trim_start_matches('/'))) {
            return Err(if owned_by(&c.labels, &instance_id) { Refusal::AlreadyInstalled } else { Refusal::NameConflict });
        }
    }

    let routes = routes(&res, input.target)?;
    // CM-SEC4 M5: a route another service already serves (or that two new services both claim) is refused, so one
    // service can never take over another's traffic.
    let others: Vec<(&str, &ServiceManifest)> = installed.iter().map(|(id, m)| (id.as_str(), m)).collect();
    check_routes_free(&routes.values().cloned().collect::<Vec<_>>(), &others, input.target)?;
    check_placeholders(&res, input.target, &routes)?;

    let mut plan = Plan { op: "install".into(), instance_id, subject: root.id.clone(), ..Default::default() };
    let mut nets = BTreeSet::new();
    for n in res.new_nodes() {
        let m = &n.manifest;
        plan.images.push(PlanImage { service: n.id.clone(), reference: m.image.reference.clone(), digest: m.image.digest.clone(), signed: m.image_signed() });
        plan.containers.push(PlanContainer { name: names::container(&n.id), service: n.id.clone(), version: m.version.clone(), action: ContainerAction::Create });
        if m.is_edge() || m.web.is_some() || m.ports.iter().any(|p| p.expose == Expose::Proxy) {
            nets.insert(input.target.edge_network().to_string());
        }
        // A provider always joins its own network, so a later dependent can reach it.
        if !m.provides.is_empty() {
            nets.insert(names::provider_network(&n.id));
        }
        for v in &m.volumes {
            plan.volumes.push(PlanVolume { name: names::volume(&n.id, &v.name), action: VolumeAction::Create });
        }
        if m.secrets.iter().any(|s| matches!(s.target(), Some(SecretTarget::File(_)))) {
            plan.volumes.push(PlanVolume { name: names::secrets_volume(&n.id), action: VolumeAction::Create });
        }
        let have = state.secrets(&n.id).map_err(internal)?;
        for s in &m.secrets {
            let (action, value_sha256) = if s.ask.is_some() {
                (SecretAction::Ask, input.asked.get(&(n.id.clone(), s.name.clone())).cloned())
            } else if have.contains_key(&s.name) {
                (SecretAction::Keep, None)
            } else {
                (SecretAction::Generate, None)
            };
            plan.secrets.push(PlanSecret { service: n.id.clone(), name: s.name.clone(), action, value_sha256 });
        }
    }
    for b in &res.bindings {
        nets.insert(names::provider_network(&b.provider));
        plan.bindings.push(PlanBinding {
            dependent: b.dependent.clone(),
            alias: b.alias.clone(),
            provider: b.provider.clone(),
            params: b.params.clone(),
            action: if b.existing { battalion_services_api::plan::BindingAction::Keep } else { battalion_services_api::plan::BindingAction::Provision },
        });
    }
    plan.networks = nets.into_iter().collect();
    plan.routes = routes.into_values().collect();

    // Fit check.
    let need_min: u64 = res.new_nodes().map(|n| min_mb(&n.manifest)).sum();
    let need_max: u64 = res.new_nodes().map(|n| max_mb(&n.manifest)).sum();
    let used: u64 = installed.values().map(min_mb).sum();
    let free = info.total_memory_mb.saturating_sub(input.target.reserve_mb).saturating_sub(used);
    if need_min > free {
        return Err(Refusal::DoesNotFit);
    }
    let ok = need_max <= free;
    plan.fit = Some(PlanFit { need_mb: need_min, free_mb: free, ok });

    if plan.images.iter().any(|i| !i.signed) {
        plan.warnings.push(warning(warnings::UNSIGNED_IMAGE));
    }
    if !ok {
        plan.warnings.push(warning(warnings::LOW_MEMORY));
    }
    Ok((plan, res))
}

/// Check 7 of a signed write: the fresh plan must hash to what the device signed.
pub fn verify_plan(fresh: &Plan, signed_sha256: &str) -> Result<(), Refusal> {
    if fresh.sha256() == signed_sha256 {
        Ok(())
    } else {
        Err(Refusal::PlanChanged)
    }
}

fn warning((code, message): (&str, &str)) -> PlanWarning {
    PlanWarning { code: code.into(), message: message.into() }
}

pub(crate) fn min_mb(m: &ServiceManifest) -> u64 {
    m.resources.as_ref().and_then(|r| r.memory_min_mb.or(r.memory_mb)).unwrap_or(0)
}

pub(crate) fn max_mb(m: &ServiceManifest) -> u64 {
    m.resources.as_ref().and_then(|r| r.memory_mb.or(r.memory_min_mb)).unwrap_or(0)
}

/// A port given by name or number → the container port.
pub fn port_number(m: &ServiceManifest, p: &PortRef) -> Option<u16> {
    match p {
        PortRef::Number(n) => Some(*n),
        PortRef::Name(name) => m.ports.iter().find(|x| &x.name == name).map(|x| x.container),
    }
}

/// The Caddy route of each new node with `web`, keyed by instance id. `domain: "auto"` needs the target's domain;
/// without one the service gets no route (This PC reaches it on loopback).
fn routes(res: &Resolution, target: &Target) -> Result<BTreeMap<String, PlanRoute>, Refusal> {
    let mut out = BTreeMap::new();
    for n in res.new_nodes() {
        if let Some(r) = route_for(&n.id, &n.manifest, target)? {
            out.insert(n.id.clone(), r);
        }
    }
    Ok(out)
}

/// What Caddy matches a route on: the domain without case, the path without its trailing `/` (the Caddyfile writes
/// `/api` and `/api/` as the same `/api*` matcher).
pub fn route_key(r: &PlanRoute) -> (String, String) {
    let p = r.path.trim_end_matches('/');
    (r.domain.to_ascii_lowercase(), if p.is_empty() { "/".to_string() } else { p.to_string() })
}

/// CM-SEC4 M5: refuse `route-in-use` when two of `new` share a (domain, path), or one of them is served by a service of
/// `others` (installed services, the ones being planned left out by the caller).
pub fn check_routes_free(new: &[PlanRoute], others: &[(&str, &ServiceManifest)], target: &Target) -> Result<(), Refusal> {
    let mut seen = BTreeSet::new();
    for r in new {
        if !seen.insert(route_key(r)) {
            return Err(Refusal::RouteInUse);
        }
    }
    for (id, m) in others {
        if new.iter().any(|r| r.service == *id) {
            continue;
        }
        if let Some(r) = route_for(id, m, target)? {
            if seen.contains(&route_key(&r)) {
                return Err(Refusal::RouteInUse);
            }
        }
    }
    Ok(())
}

/// The Caddy route of one instance, when it has `web` (and, for `domain: "auto"`, the target has a domain).
pub fn route_for(id: &str, m: &ServiceManifest, target: &Target) -> Result<Option<PlanRoute>, Refusal> {
    let Some(web) = &m.web else { return Ok(None) };
    let domain = if web.domain == "auto" {
        match &target.domain {
            Some(d) => format!("{id}.{d}"),
            None => return Ok(None),
        }
    } else {
        web.domain.clone()
    };
    let port = port_number(m, &web.port).ok_or(Refusal::ManifestInvalid)?;
    Ok(Some(PlanRoute { service: id.to_string(), domain, path: web.path.clone(), upstream: format!("{}:{port}", names::container(id)) }))
}

/// An unknown placeholder fails the plan; it never becomes an empty string. Values are not filled here (secrets are
/// made at apply): each placeholder is checked to have a source.
fn check_placeholders(res: &Resolution, target: &Target, routes: &BTreeMap<String, PlanRoute>) -> Result<(), Refusal> {
    for n in res.new_nodes() {
        let m = &n.manifest;
        let ok = |p: &Placeholder| -> bool {
            match p {
                Placeholder::Secret(s) => m.secrets.iter().any(|x| &x.name == s),
                Placeholder::Dep { alias, key } => res
                    .bindings
                    .iter()
                    .find(|b| b.dependent == n.id && &b.alias == alias)
                    .and_then(|b| Some((b, res.node(&b.provider)?)))
                    .and_then(|(b, p)| p.manifest.provides.get(&b.capability))
                    .is_some_and(|pr| pr.outputs.contains_key(key)),
                Placeholder::SelfKey(k) => SELF_KEYS.contains(&k.as_str()),
                Placeholder::TargetDomain => target.domain.is_some(),
                Placeholder::ProxyUrl => routes.contains_key(&n.id),
                Placeholder::Param(_) | Placeholder::Binding(_) => false,
            }
        };
        let mut values: Vec<&String> = m.env.values().collect();
        if let Some(r) = &m.run {
            values.extend(r.command.iter().flatten());
            values.extend(r.entrypoint.iter().flatten());
        }
        if let Some(d) = &m.discover {
            values.push(&d.url);
        }
        for v in values {
            check(v, Context::Service, &ok)?;
        }
    }
    // Provider templates of every binding this plan provisions.
    for b in res.bindings.iter().filter(|b| !b.existing) {
        let Some(Node { manifest: pm, .. }) = res.node(&b.provider) else { return Err(Refusal::NoProvider) };
        let Some(pr) = pm.provides.get(&b.capability) else { return Err(Refusal::NoProvider) };
        if b.params.values().any(|v| !battalion_services_api::ids::valid_param(v)) {
            return Err(Refusal::ManifestInvalid);
        }
        let ok = |p: &Placeholder| -> bool {
            match p {
                Placeholder::Param(k) => b.params.contains_key(k),
                Placeholder::Binding(k) => BINDING_KEYS.contains(&k.as_str()),
                Placeholder::SelfKey(k) => SELF_KEYS.contains(&k.as_str()),
                Placeholder::TargetDomain => target.domain.is_some(),
                _ => false,
            }
        };
        for v in pr.provision.iter().chain(&pr.deprovision).flatten().chain(pr.outputs.values()) {
            check(v, Context::Provider, &ok)?;
        }
    }
    Ok(())
}

fn check(template: &str, ctx: Context, ok: &dyn Fn(&Placeholder) -> bool) -> Result<(), Refusal> {
    let found = placeholder::scan(template, ctx).map_err(|_| Refusal::UnknownPlaceholder)?;
    if found.iter().all(ok) {
        Ok(())
    } else {
        Err(Refusal::UnknownPlaceholder)
    }
}
