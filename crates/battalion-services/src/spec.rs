// SPDX-License-Identifier: MPL-2.0
//! From a manifest to a [`ContainerSpec`] (design sections 2.2, 2.5 and 7.2 step 7): placeholders filled, secrets
//! placed, labels, limits, networks and the Docker `HEALTHCHECK`.
//!
//! An unfilled placeholder fails ([`Refusal::UnknownPlaceholder`]); it never becomes an empty string. Provider
//! templates (`provides.<cap>.provision`, `deprovision`, `outputs`) are filled here too: `${params.*}` are checked
//! against `^[a-z][a-z0-9_]{0,62}$` and every argv goes to `exec` as is, never through a shell.
//!
//! **Health checks.** `exec` becomes `["CMD", ...]`. `http` and `tcp` become a `wget` / `nc` probe inside the
//! container (busybox ships both); an image without them needs an `exec` check.

use crate::state::StoredBinding;
use battalion_services_api::ids::valid_param;
use battalion_services_api::manifest::{Expose, SecretTarget, SECRETS_DIR};
use battalion_services_api::names;
use battalion_services_api::placeholder::{fill, Context, Placeholder};
use battalion_services_api::plan::PlanRoute;
use battalion_services_api::runtime::{ContainerSpec, HealthcheckSpec, ImageRef, Labels, PortSpec, Publish, RestartPolicy, VolumeMount};
use battalion_services_api::{Refusal, ServiceManifest};
use std::collections::BTreeMap;

/// The key of a binding's generated password in the provider's secrets file. The password is never in a plan, a
/// binding record or a log.
pub fn binding_secret_key(dependent: &str, alias: &str) -> String {
    format!("binding.{dependent}.{alias}.password")
}

/// The repository part of `image.ref` (a tag is display text only).
pub fn image_ref(m: &ServiceManifest) -> ImageRef {
    let pull = m.pull_ref();
    let (repo, digest) = pull.rsplit_once('@').expect("pull_ref has @");
    ImageRef { repository: repo.to_string(), digest: digest.to_string() }
}

/// `${self.<key>}` of an instance.
pub fn self_value(id: &str, m: &ServiceManifest, key: &str) -> Option<String> {
    match key {
        "id" => Some(id.to_string()),
        "name" => Some(m.name.clone()),
        "version" => Some(m.version.clone()),
        "container" => Some(names::container(id)),
        _ => None,
    }
}

/// The public URL of a route: `https://<domain><path>` (no trailing `/`).
pub fn route_url(r: &PlanRoute) -> String {
    format!("https://{}{}", r.domain, r.path.trim_end_matches('/'))
}

/// What a service value can name.
pub struct ServiceValues<'a> {
    pub id: &'a str,
    pub manifest: &'a ServiceManifest,
    pub secrets: &'a BTreeMap<String, String>,
    /// alias → the provider's filled `outputs`.
    pub deps: &'a BTreeMap<String, BTreeMap<String, String>>,
    pub domain: Option<&'a str>,
    pub route: Option<&'a PlanRoute>,
}

impl ServiceValues<'_> {
    pub fn fill(&self, template: &str) -> Result<String, Refusal> {
        fill(template, Context::Service, &|p| match p {
            Placeholder::Secret(n) => self.secrets.get(n).cloned(),
            Placeholder::Dep { alias, key } => self.deps.get(alias).and_then(|o| o.get(key)).cloned(),
            Placeholder::SelfKey(k) => self_value(self.id, self.manifest, k),
            Placeholder::TargetDomain => self.domain.map(str::to_string),
            Placeholder::ProxyUrl => self.route.map(route_url),
            Placeholder::Param(_) | Placeholder::Binding(_) => None,
        })
        .map_err(|_| Refusal::UnknownPlaceholder)
    }
}

/// What a provider template can name, for one binding.
pub struct ProviderValues<'a> {
    pub provider_id: &'a str,
    pub provider: &'a ServiceManifest,
    pub params: &'a BTreeMap<String, String>,
    pub password: &'a str,
    pub domain: Option<&'a str>,
}

impl ProviderValues<'_> {
    pub fn fill(&self, template: &str) -> Result<String, Refusal> {
        if self.params.values().any(|v| !valid_param(v)) {
            return Err(Refusal::ManifestInvalid);
        }
        fill(template, Context::Provider, &|p| match p {
            Placeholder::Param(k) => self.params.get(k).cloned(),
            Placeholder::Binding(k) if k == "password" => Some(self.password.to_string()),
            Placeholder::SelfKey(k) => self_value(self.provider_id, self.provider, k),
            Placeholder::TargetDomain => self.domain.map(str::to_string),
            _ => None,
        })
        .map_err(|_| Refusal::UnknownPlaceholder)
    }

    pub fn argv(&self, argv: &[String]) -> Result<Vec<String>, Refusal> {
        argv.iter().map(|a| self.fill(a)).collect()
    }

    /// The capability's filled `outputs` (what `${dep.<alias>.*}` reads).
    pub fn outputs(&self, capability: &str) -> Result<BTreeMap<String, String>, Refusal> {
        let p = self.provider.provides.get(capability).ok_or(Refusal::NoProvider)?;
        p.outputs.iter().map(|(k, t)| Ok((k.clone(), self.fill(t)?))).collect()
    }
}

/// The networks an instance joins (section 2.5): `edge` (`bos-edge`) when Caddy routes to it, `bos-<provider>` for each
/// provider it binds to, and its own `bos-<id>` when it provides a capability. Sorted, own network first.
pub fn networks(id: &str, m: &ServiceManifest, bindings: &[StoredBinding], edge: &str) -> Vec<String> {
    let mut out = Vec::new();
    if !m.provides.is_empty() {
        out.push(names::provider_network(id));
    }
    let mut rest: Vec<String> = bindings.iter().filter(|b| b.dependent == id).map(|b| names::provider_network(&b.provider)).collect();
    if m.is_edge() || m.web.is_some() || m.ports.iter().any(|p| p.expose == Expose::Proxy) {
        rest.push(edge.to_string());
    }
    rest.sort();
    rest.dedup();
    out.extend(rest.into_iter().filter(|n| !out.contains(n)).collect::<Vec<_>>());
    out
}

/// The Docker `HEALTHCHECK` of a manifest's `health`.
pub fn healthcheck(m: &ServiceManifest) -> Option<HealthcheckSpec> {
    let h = &m.health;
    let test = if let Some(e) = &h.exec {
        std::iter::once("CMD".to_string()).chain(e.iter().cloned()).collect()
    } else if let Some(c) = &h.http {
        let port = crate::planner::port_number(m, &c.port)?;
        vec!["CMD".into(), "wget".into(), "-q".into(), "-O".into(), "/dev/null".into(), format!("http://127.0.0.1:{port}{}", c.path)]
    } else if let Some(c) = &h.tcp {
        let port = crate::planner::port_number(m, &c.port)?;
        vec!["CMD".into(), "nc".into(), "-z".into(), "127.0.0.1".into(), port.to_string()]
    } else {
        return None;
    };
    Some(HealthcheckSpec { test, interval_ms: h.interval_ms, timeout_ms: h.timeout_ms, retries: h.retries, start_period_ms: h.start_period_ms })
}

/// `run.user` as numeric `uid[:gid]`, when it is numeric (secret files are owned by it).
pub fn numeric_user(m: &ServiceManifest) -> Option<(u32, u32)> {
    let u = m.run.as_ref()?.user.as_deref()?;
    let (a, b) = u.split_once(':').unwrap_or((u, u));
    Some((a.parse().ok()?, b.parse().ok()?))
}

/// The secrets that go into files (`as: file:/run/secrets/<leaf>`): (leaf, value).
pub fn secret_files<'a>(m: &ServiceManifest, secrets: &'a BTreeMap<String, String>) -> Result<Vec<(String, &'a str)>, Refusal> {
    let mut out = Vec::new();
    for s in &m.secrets {
        if let Some(SecretTarget::File(p)) = s.target() {
            let leaf = p.strip_prefix(SECRETS_DIR).ok_or(Refusal::ManifestInvalid)?.to_string();
            let v = secrets.get(&s.name).ok_or(Refusal::UnknownPlaceholder)?;
            out.push((leaf, v.as_str()));
        }
    }
    Ok(out)
}

/// Everything `create` needs for instance `values.id`.
pub fn container_spec(values: &ServiceValues, labels: Labels, networks: Vec<String>, default_stop_timeout_ms: u64) -> Result<ContainerSpec, Refusal> {
    let m = values.manifest;
    let mut env = BTreeMap::new();
    for (k, v) in &m.env {
        env.insert(k.clone(), values.fill(v)?);
    }
    let mut has_files = false;
    for s in &m.secrets {
        match s.target() {
            Some(SecretTarget::Env(var)) => {
                env.insert(var, values.secrets.get(&s.name).cloned().ok_or(Refusal::UnknownPlaceholder)?);
            }
            Some(SecretTarget::File(_)) => has_files = true,
            None => return Err(Refusal::ManifestInvalid),
        }
    }
    let run = m.run.clone().unwrap_or_default();
    let argv = |a: &Option<Vec<String>>| -> Result<Option<Vec<String>>, Refusal> { a.as_ref().map(|v| v.iter().map(|x| values.fill(x)).collect()).transpose() };
    let ports = m
        .ports
        .iter()
        .map(|p| {
            let (publish, host_port) = match p.expose {
                Expose::Internal | Expose::Proxy => (None, 0),
                Expose::Loopback => (Some(Publish::Loopback), 0),
                Expose::Host => (Some(Publish::All), p.container),
            };
            PortSpec { container: p.container, protocol: p.protocol, publish, host_port }
        })
        .collect();
    let mut volumes: Vec<VolumeMount> =
        m.volumes.iter().map(|v| VolumeMount { volume: names::volume(values.id, &v.name), target: v.mount.clone(), read_only: false }).collect();
    if has_files {
        volumes.push(VolumeMount { volume: names::secrets_volume(values.id), target: SECRETS_DIR.trim_end_matches('/').to_string(), read_only: true });
    }
    Ok(ContainerSpec {
        name: names::container(values.id),
        image: image_ref(m),
        labels,
        env,
        command: argv(&run.command)?,
        entrypoint: argv(&run.entrypoint)?,
        user: run.user.clone(),
        ports,
        volumes,
        tmpfs: run.tmpfs.clone(),
        networks,
        network_alias: Some(m.id.clone()),
        memory_mb: m.resources.as_ref().and_then(|r| r.memory_mb),
        cpus: m.resources.as_ref().and_then(|r| r.cpus),
        cap_add: run.cap_add.clone(),
        read_only_root: run.read_only_root,
        restart: RestartPolicy::UnlessStopped,
        healthcheck: healthcheck(m),
        stop_timeout_ms: Some(run.stop_timeout_ms.unwrap_or(default_stop_timeout_ms)),
    })
}

/// A short-lived container of the service's own image that mounts the secret volume writable, so `put_archive` can
/// write the secret files (section 7.4: secret files go in through a helper run). It is created, never started, and
/// removed at once. Reusing the service's image means no extra image to pull or trust.
pub fn secrets_helper_spec(id: &str, m: &ServiceManifest, labels: Labels) -> ContainerSpec {
    ContainerSpec {
        name: format!("{}-secrets-helper", names::container(id)),
        image: image_ref(m),
        labels,
        env: BTreeMap::new(),
        command: None,
        entrypoint: None,
        user: None,
        ports: vec![],
        volumes: vec![VolumeMount { volume: names::secrets_volume(id), target: SECRETS_DIR.trim_end_matches('/').to_string(), read_only: false }],
        tmpfs: vec![],
        networks: vec![],
        network_alias: None,
        memory_mb: None,
        cpus: None,
        cap_add: vec![],
        read_only_root: false,
        restart: RestartPolicy::No,
        healthcheck: None,
        stop_timeout_ms: None,
    }
}
