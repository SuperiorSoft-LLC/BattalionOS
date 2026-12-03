// SPDX-License-Identifier: MPL-2.0
//! BattalionOS Cloud Manager engine (MPL-2.0). Design: `docs/plans/CLOUD-MANAGER.md`, sections 1, 2.4, 3 and 7.
//!
//! The engine is a library: it takes a [`ContainerRuntime`] and (later) an `Authorizer` from its host and knows
//! nothing else about where it runs. This crate holds, so far (slice A2):
//!
//! - [`fake`]: an in-memory [`ContainerRuntime`] that runs every unit test (and later the executor's tests).
//! - [`state`]: the state store, the `/state` layout of section 3.2 on `battalion-host`'s atomic store, journal and
//!   lock.
//! - [`resolver`]: dependencies (section 2.4): version ranges, cycles refused, a shared provider by default, an own
//!   instance on `shared: false`, topological order.
//! - [`planner`]: the install plan (section 7.2) and its `planSha256`, including the memory fit check.
//!
//! - [`catalogs`] (CM-C4): the signed catalog: minisign check, the trusted key list, the last-good copy, `catalog-sign`.
//!
//! The executor (journaled apply), health, rollback, adoption and Caddy come in later slices.

pub mod catalogs;
pub mod fake;
pub mod planner;
pub mod resolver;
pub mod state;

pub use battalion_services_api::{ContainerRuntime, Plan, Refusal, ServiceManifest};
pub use fake::FakeRuntime;
pub use planner::{plan_install, verify_plan, PlanInput, Target};
pub use resolver::{resolve, Binding, Catalog, MemoryCatalog, Node, Resolution};
pub use state::{Installed, StateStore};
pub use catalogs::{CatalogRefusal, CatalogStore, Fetch, KeyOffer, Loaded, LoadOpts, Signer, TrustList, TrustedKey};
