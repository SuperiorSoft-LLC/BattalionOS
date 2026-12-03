// SPDX-License-Identifier: Apache-2.0
//! BattalionOS Cloud Manager contract v1 (Apache-2.0). Design: `docs/plans/CLOUD-MANAGER.md`.
//!
//! The wire contract every Cloud Manager piece builds against: the desktop's embedded engine, the headless
//! `bos-cloud-manager`, the phone and later WebServices. It mirrors `battalion-app-api`: no I/O, unknown fields are
//! ignored, every refusal has one code and one fixed sentence.
//!
//! - [`manifest`]: `service.json` schema 1 and its checks (refused fields, id rules, placeholders).
//! - [`catalog`]: catalog file types (lenient read).
//! - [`command`]: ops, auth kinds, roles, the request and result envelopes.
//! - [`refusal`]: the refusal codes.
//! - [`plan`]: the plan a device is shown; [`canonical`]: canonical JSON and `planSha256`.
//! - [`message`]: the signed message builders and parsers (`battalionos-services-v1` and friends).
//! - [`runtime`] and [`authorizer`]: the `ContainerRuntime` and `Authorizer` traits the engine takes from its host.
//!   The design lists them under `battalion-services`; their signatures live here so the engine, the Docker client and
//!   the desktop can be built in parallel against one definition.
//! - [`names`]: labels and object names (section 7.1).
//! - [`dialhome`]: the dial-home channel (phase D): bootstrap, connect auth, frames.
//! - [`adopt`]: adoption of existing containers (section 6): `adoptable.list`, `adopt`, the adopted record and manifest.

pub mod adopt;
pub mod authorizer;
pub mod canonical;
pub mod catalog;
pub mod command;
pub mod dialhome;
pub mod ids;
pub mod manifest;
pub mod message;
pub mod names;
pub mod placeholder;
pub mod plan;
pub mod range;
pub mod refusal;
pub mod runtime;
pub mod schemas;
pub mod settings;

pub use authorizer::{Authorizer, Principal};
pub use canonical::{canonical_json, plan_sha256, sha256_hex};
pub use catalog::{ServiceCatalog, ServiceCatalogEntry};
pub use command::{CommandRequest, CommandResult, ErrorBody, Op, Proof, Role};
pub use manifest::{ManifestError, ServiceManifest};
pub use message::{MessageError, SignedFields};
pub use plan::Plan;
pub use range::VersionRange;
pub use refusal::Refusal;
pub use runtime::{ContainerRuntime, RuntimeError};

/// The `service.json` schema this crate reads.
pub const SCHEMA: u32 = 1;
