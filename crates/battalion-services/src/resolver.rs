// SPDX-License-Identifier: MPL-2.0
//! The dependency resolver (design section 2.4).
//!
//! - It reads `depends`, picks an installed provider that satisfies the `version` range, or adds one from the catalog
//!   (the newest version in range that supports the target's platform and provides the capability).
//! - It orders creation topologically (providers before their dependents, the asked service last) and refuses cycles.
//! - Shared by default: one provider instance (id = the provider's service id) serves every dependent. `shared: false`
//!   gives the dependent its own instance `<service>-<dependent>`.
//!
//! Pure: no runtime, no files. The planner feeds it the installed services and the stored bindings.

use crate::state::StoredBinding;
use battalion_services_api::ids::valid_service_id;
use battalion_services_api::names::own_provider_id;
use battalion_services_api::{Refusal, ServiceManifest, VersionRange};
use std::collections::BTreeMap;

/// Where the resolver finds services that are not installed. A real catalog (signed sources, last good copy) comes
/// with the catalog slice; [`MemoryCatalog`] serves tests and "add from file".
pub trait Catalog {
    /// Every version of `service` this catalog offers (any order).
    fn versions(&self, service: &str) -> Vec<ServiceManifest>;
}

/// Manifests held in memory.
#[derive(Debug, Clone, Default)]
pub struct MemoryCatalog {
    by_id: BTreeMap<String, Vec<ServiceManifest>>,
}

impl MemoryCatalog {
    pub fn new() -> MemoryCatalog {
        MemoryCatalog::default()
    }

    pub fn add(&mut self, m: ServiceManifest) -> &mut MemoryCatalog {
        self.by_id.entry(m.id.clone()).or_default().push(m);
        self
    }

    pub fn with(mut self, m: ServiceManifest) -> MemoryCatalog {
        self.add(m);
        self
    }
}

impl Catalog for MemoryCatalog {
    fn versions(&self, service: &str) -> Vec<ServiceManifest> {
        self.by_id.get(service).cloned().unwrap_or_default()
    }
}

/// One service instance in the resolution.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// The instance id: names its container (`bos-<id>`), volumes and state folder.
    pub id: String,
    pub manifest: ServiceManifest,
    /// Already installed: nothing to pull or create.
    pub installed: bool,
}

/// A dependent's alias served by a provider instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub dependent: String,
    pub alias: String,
    pub provider: String,
    /// The capability (`needs`), a key of the provider's `provides`.
    pub capability: String,
    pub params: BTreeMap<String, String>,
    /// Already in `bindings.json`: kept, not provisioned again.
    pub existing: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Resolution {
    /// Creation order: every provider before its dependents; the asked service is last.
    pub order: Vec<Node>,
    pub bindings: Vec<Binding>,
}

impl Resolution {
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.order.iter().find(|n| n.id == id)
    }

    /// The nodes this plan makes (not installed yet), in creation order.
    pub fn new_nodes(&self) -> impl Iterator<Item = &Node> {
        self.order.iter().filter(|n| !n.installed)
    }
}

struct Walk<'a> {
    installed: &'a BTreeMap<String, ServiceManifest>,
    existing: &'a [StoredBinding],
    catalog: &'a dyn Catalog,
    platform: &'a str,
    order: Vec<Node>,
    bindings: Vec<Binding>,
}

/// Resolve `root` (to be installed as instance `root.id`). `installed` maps instance id → its manifest.
pub fn resolve(
    root: &ServiceManifest,
    installed: &BTreeMap<String, ServiceManifest>,
    existing: &[StoredBinding],
    catalog: &dyn Catalog,
    platform: &str,
) -> Result<Resolution, Refusal> {
    if !root.supports(platform) {
        return Err(Refusal::PlatformUnsupported);
    }
    let mut w = Walk { installed, existing, catalog, platform, order: Vec::new(), bindings: Vec::new() };
    let mut path = Vec::new();
    w.visit(&root.id, root, &mut path)?;
    Ok(Resolution { order: w.order, bindings: w.bindings })
}

impl Walk<'_> {
    /// Post-order: dependencies first, then this node. `path` holds the manifest ids on the way down (a cycle check by
    /// service, so an own-instance chain `a -> b -> a` is caught too).
    fn visit(&mut self, id: &str, m: &ServiceManifest, path: &mut Vec<String>) -> Result<(), Refusal> {
        path.push(m.id.clone());
        for dep in &m.depends {
            if path.contains(&dep.service) {
                return Err(Refusal::DependencyCycle);
            }
            let provider = if dep.shared { dep.service.clone() } else { own_provider_id(&dep.service, id) };
            if !valid_service_id(&provider) {
                return Err(Refusal::ManifestInvalid);
            }
            let range = VersionRange::parse(&dep.version).ok_or(Refusal::ManifestInvalid)?;
            let provider_manifest = if let Some(n) = self.order.iter().find(|n| n.id == provider) {
                // Already in this plan (a shared provider a second dependent needs): its version must fit this range too.
                if n.manifest.id != dep.service || !range.matches(&n.manifest.semver()) {
                    return Err(Refusal::NoProvider);
                }
                n.manifest.clone()
            } else if let Some(im) = self.installed.get(&provider) {
                if im.id != dep.service || !range.matches(&im.semver()) {
                    return Err(Refusal::NoProvider);
                }
                self.order.push(Node { id: provider.clone(), manifest: im.clone(), installed: true });
                im.clone()
            } else {
                let pick = self.pick(&dep.service, &range, &dep.needs)?;
                self.visit(&provider, &pick, path)?;
                pick
            };
            if !provider_manifest.provides.contains_key(&dep.needs) {
                return Err(Refusal::NoProvider);
            }
            let existing = self.existing.iter().any(|b| b.dependent == id && b.alias == dep.alias && b.provider == provider);
            self.bindings.push(Binding {
                dependent: id.to_string(),
                alias: dep.alias.clone(),
                provider,
                capability: dep.needs.clone(),
                params: dep.params.clone(),
                existing,
            });
        }
        path.pop();
        if !self.order.iter().any(|n| n.id == id) {
            self.order.push(Node { id: id.to_string(), manifest: m.clone(), installed: self.installed.contains_key(id) });
        }
        Ok(())
    }

    /// The newest catalog version of `service` in `range` that provides `needs` and supports the platform.
    fn pick(&self, service: &str, range: &VersionRange, needs: &str) -> Result<ServiceManifest, Refusal> {
        let fitting: Vec<ServiceManifest> =
            self.catalog.versions(service).into_iter().filter(|m| m.id == service && range.matches(&m.semver()) && m.provides.contains_key(needs)).collect();
        if fitting.is_empty() {
            return Err(Refusal::NoProvider);
        }
        fitting.into_iter().filter(|m| m.supports(self.platform)).max_by(|a, b| a.semver().cmp(&b.semver())).ok_or(Refusal::PlatformUnsupported)
    }
}
