// SPDX-License-Identifier: MPL-2.0
//! BattalionOS app contract v1 (MPL-2.0).
//!
//! Rules that keep it cheap to live with: unknown fields are ignored, optional parts stay optional,
//! `contract` is a number an app and the OS compare, nothing here names an app.

pub mod abi;
pub mod catalog;
pub mod compat;
pub mod geometry;
pub mod manifest;
pub mod presentation;
pub mod runtime;
pub mod schemas;
pub mod settings;
pub mod version;
pub mod windows;

pub use catalog::{Catalog, CatalogApp, Feed, FeedPlatform, KeyIntro, KeyRotation};
pub use compat::{ApiRequire, Compat, CompatStatus, OsApi, OS_APIS};
pub use manifest::{Manifest, ManifestError, PeerSpec};
pub use runtime::{env, Health, PrepareAnswer, PrepareRequest, ReadyError, ReadyFile};
pub use version::Version;

/// The contract version this crate speaks.
pub const CONTRACT: u32 = 1;
