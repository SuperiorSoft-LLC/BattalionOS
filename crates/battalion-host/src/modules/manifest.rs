// SPDX-License-Identifier: MPL-2.0
//! OS-MODULES-1: `module.json`, the manifest of a module (docs/os-modules.md section 5). Pure data and checks; the signature
//! check and the file loading are in `armory::modloader` (the Packages module owns trust).

use serde::{Deserialize, Serialize};
use std::path::{Component, Path};

/// The eight purpose categories (owner, 2026-12-10).
pub const CATEGORIES: &[&str] = &["network", "storage", "sync", "devices", "security", "packages", "notifications", "shell"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Api {
    pub api: String,
    pub version: String,
}

/// UR-6: whose data a module's state is. `system` (the default, so every module from before behaves as it did) is one instance
/// for the machine; `user` is one instance per person, with state under that person (`docs/user-roles.md` section 6).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StateScope {
    #[default]
    System,
    User,
}

impl StateScope {
    pub fn name(self) -> &'static str {
        match self {
            StateScope::System => "system",
            StateScope::User => "user",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModuleManifest {
    pub id: String,
    pub version: String,
    pub category: String,
    /// The command prefix it serves on the bus (`notices.`).
    pub prefix: String,
    #[serde(default)]
    pub provides: Vec<Api>,
    #[serde(default)]
    pub requires: Vec<Api>,
    /// `wasm` (a file loaded at run time); a compiled-in module has no manifest file.
    pub runtime: String,
    /// The module file, relative to the module folder.
    pub entry: String,
    /// MOD-HOSTCALL-1: the permissions its host calls need (`syncfs`, `pclink`). A host call runs with what is declared here
    /// AND granted to the module id (`modules.grant`); see `crate::hostcall`. Absent = none (a module from before has none).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<String>,
    /// UR-6: `system` (default) or `user`. A `user` module runs one instance per person; the OS refuses it in a slot it does not
    /// serve per person (its state could not be kept apart).
    #[serde(default, skip_serializing_if = "is_system")]
    pub state_scope: StateScope,
}

fn is_system(s: &StateScope) -> bool {
    *s == StateScope::System
}

impl ModuleManifest {
    pub fn parse(text: &str) -> Result<ModuleManifest, String> {
        let m: ModuleManifest = serde_json::from_str(text).map_err(|e| format!("module.json: {e}"))?;
        m.check()?;
        Ok(m)
    }

    fn check(&self) -> Result<(), String> {
        if !battalion_app_api::manifest::valid_id(&self.id) {
            return Err(format!("module id '{}' is not a valid id", self.id));
        }
        if !CATEGORIES.contains(&self.category.as_str()) {
            return Err(format!("category '{}' is none of {}", self.category, CATEGORIES.join(", ")));
        }
        if !self.prefix.ends_with('.') || self.prefix.len() < 2 || !self.prefix.bytes().all(|b| b.is_ascii_lowercase() || b == b'.') {
            return Err(format!("prefix '{}' must be lowercase letters ending in a dot", self.prefix));
        }
        if self.runtime != "wasm" {
            return Err(format!("runtime '{}' is not supported (wasm)", self.runtime));
        }
        if self.version.split('.').count() != 3 || !self.version.split('.').all(|p| p.parse::<u32>().is_ok()) {
            return Err(format!("version '{}' is not major.minor.patch", self.version));
        }
        if let Some(p) = self.permissions.iter().find(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_lowercase() || b"._-".contains(&b))) {
            return Err(format!("permission '{p}' is not a permission name"));
        }
        let p = Path::new(&self.entry);
        if self.entry.is_empty() || p.is_absolute() || p.components().any(|c| !matches!(c, Component::Normal(_))) {
            return Err(format!("entry '{}' must stay inside the module folder", self.entry));
        }
        Ok(())
    }
}
