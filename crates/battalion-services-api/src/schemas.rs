// SPDX-License-Identifier: Apache-2.0
//! JSON schemas (draft 2020-12) of the contract files, for editors and the CI of catalog repos. The Rust checks in
//! [`crate::manifest`] are the authority; the schemas describe the same shapes.

pub const SERVICE_JSON: &str = include_str!("../schemas/service.schema.json");
pub const CATALOG_JSON: &str = include_str!("../schemas/catalog.schema.json");
pub const COMMAND_JSON: &str = include_str!("../schemas/command.schema.json");
pub const PLAN_JSON: &str = include_str!("../schemas/plan.schema.json");
pub const DIALHOME_JSON: &str = include_str!("../schemas/dialhome.schema.json");

pub const ALL: &[(&str, &str)] = &[("service", SERVICE_JSON), ("catalog", CATALOG_JSON), ("command", COMMAND_JSON), ("plan", PLAN_JSON), ("dialhome", DIALHOME_JSON)];

/// The example manifests (`fixtures/`), valid against the checks and the schema.
pub mod fixtures {
    pub const POSTGRES: &str = include_str!("../fixtures/postgres.json");
    pub const STARBASE: &str = include_str!("../fixtures/starbase.json");
    pub const CADDY: &str = include_str!("../fixtures/caddy.json");
    pub const ALL: &[(&str, &str)] = &[("postgres", POSTGRES), ("starbase", STARBASE), ("caddy", CADDY)];
}
