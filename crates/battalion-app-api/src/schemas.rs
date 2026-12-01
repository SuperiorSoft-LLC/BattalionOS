// SPDX-License-Identifier: Apache-2.0
//! JSON schemas (draft 2020-12) of the contract files, for editors and CI of catalog repos.

pub const APP_JSON: &str = include_str!("../schemas/app.schema.json");
pub const READY_JSON: &str = include_str!("../schemas/ready.schema.json");
pub const HEALTH_JSON: &str = include_str!("../schemas/health.schema.json");
pub const CATALOG_JSON: &str = include_str!("../schemas/catalog.schema.json");
pub const FEED_JSON: &str = include_str!("../schemas/feed.schema.json");
pub const WINDOW_JSON: &str = include_str!("../schemas/window.schema.json");
/// APP-API-1: the page file calls (FS-API-1/2) and the per-app store.
pub const FS_JSON: &str = include_str!("../schemas/fs.schema.json");
pub const STORE_JSON: &str = include_str!("../schemas/store.schema.json");
/// OPEN-WITH-1: the open-with calls, the `os_open_file` event and `fileTypes`.
pub const OPEN_JSON: &str = include_str!("../schemas/open.schema.json");
/// CAL-AGENT-1: the app action calls, the `os_app_action` event and `actions`.
pub const ACTIONS_JSON: &str = include_str!("../schemas/actions.schema.json");

pub const ALL: &[(&str, &str)] = &[
    ("app", APP_JSON),
    ("ready", READY_JSON),
    ("health", HEALTH_JSON),
    ("catalog", CATALOG_JSON),
    ("feed", FEED_JSON),
    ("window", WINDOW_JSON),
    ("fs", FS_JSON),
    ("store", STORE_JSON),
    ("open", OPEN_JSON),
    ("actions", ACTIONS_JSON),
];
