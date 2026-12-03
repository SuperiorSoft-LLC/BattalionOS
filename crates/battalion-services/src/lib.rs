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
//! - [`executor`] (slice A4): the journaled install and remove of section 7.2, undo on failure, recovery of a crashed
//!   transaction at the next start, dependency provisioning and secrets. [`spec`] builds a container from a manifest,
//!   [`caddy`] the edge config, [`tar`] the archives `put_archive` takes.
//!
//! - [`catalogs`] (CM-C4): the signed catalog: minisign check, the trusted key list, the last-good copy, `catalog-sign`.
//!
//! - [`backup`]: `backup.run`, `backup.restore`, retention (slice A11), by a helper container.
//!
//! - [`cosign`] (slice B6): the [`SignatureVerifier`] over `battalion-cosign`.
//!
//! - [`adopt`]: adoption of existing containers (section 6, slice B5): `adoptable.list`, `adopt` watch/manage,
//!   compose groups, `release`, and start/stop/restart/logs of an adopted container.
//!
//! - update, automatic rollback and manual rollback (slice A5): `executor/update.rs`, section 7.3; snapshots and
//!   restores through the [`backup`] helper run.

pub mod adopt;
pub mod backup;
pub mod caddy;
pub mod catalogs;
pub mod cosign;
pub mod executor;
pub mod fake;
pub mod planner;
pub mod resolver;
pub mod spec;
pub mod state;
pub mod tar;

pub use battalion_services_api::{ContainerRuntime, Plan, Refusal, ServiceManifest};
pub use backup::{backup_estimate, backup_list, backup_restore, backup_run, BackupConfig, BackupEntry, BackupKind, BackupSubject, DbTarget};
pub use cosign::CosignVerifier;
pub use executor::{Engine, EngineSettings, InstallReport, InstallRequest, Recovered, RemoveReport, RollbackReport, SignatureVerifier, UpdateAllow, UpdateOutcome, UpdateReport, UpdateRequest};
pub use fake::{FakeRuntime, Foreign};
pub use planner::{plan_install, verify_plan, PlanInput, Target};
pub use resolver::{resolve, Binding, Catalog, MemoryCatalog, Node, Resolution};
pub use state::{Installed, StateStore};
pub use catalogs::{CatalogRefusal, CatalogStore, Fetch, KeyOffer, Loaded, LoadOpts, Signer, TrustList, TrustedKey};
