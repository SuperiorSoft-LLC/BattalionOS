// SPDX-License-Identifier: Apache-2.0
//! A services catalog file (design section 7.5): `{schema: 1, services: [entry...]}`, the whole file minisign-signed.
//! Read leniently, the Armory's source model: a bad entry is skipped and reported, the rest loads.

use crate::ids::valid_service_id;
use battalion_app_api::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const CATALOG_SCHEMA: u32 = 1;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceCatalog {
    pub schema: u32,
    pub services: Vec<ServiceCatalogEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceCatalogEntry {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// The publisher's minisign public key; it must have signed every `service.json` of this entry.
    pub public_key: String,
    pub versions: Vec<CatalogVersion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogVersion {
    pub version: String,
    /// `https:` or `file:`, or relative to the catalog's own url.
    pub manifest_url: String,
    pub manifest_sig_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogError {
    NotJson(String),
    Schema(u64),
}

impl std::fmt::Display for CatalogError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CatalogError::NotJson(e) => write!(f, "the catalog is not valid: {e}"),
            CatalogError::Schema(s) => write!(f, "catalog schema {s} is not supported (this BattalionOS reads schema 1)"),
        }
    }
}
impl std::error::Error for CatalogError {}

/// One entry that was skipped, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub index: usize,
    pub id: Option<String>,
    pub why: String,
}

impl ServiceCatalogEntry {
    pub fn check(&self) -> Result<(), String> {
        if !valid_service_id(&self.id) {
            return Err("id must be 2 to 63 of a-z, 0-9 and -".into());
        }
        if self.name.trim().is_empty() {
            return Err("name is required".into());
        }
        if self.public_key.trim().is_empty() {
            return Err("publicKey is required".into());
        }
        if self.versions.is_empty() {
            return Err("versions is empty".into());
        }
        for v in &self.versions {
            if Version::parse(&v.version).is_none() {
                return Err(format!("version {} is not semver", v.version));
            }
            if v.manifest_url.is_empty() || v.manifest_sig_url.is_empty() {
                return Err(format!("version {} needs manifestUrl and manifestSigUrl", v.version));
            }
        }
        Ok(())
    }

    /// The newest version.
    pub fn latest(&self) -> Option<&CatalogVersion> {
        self.versions.iter().filter_map(|v| Some((Version::parse(&v.version)?, v))).max_by(|a, b| a.0.cmp(&b.0)).map(|(_, v)| v)
    }
}

impl ServiceCatalog {
    /// Lenient read: the file must be JSON with `schema: 1`; each bad entry is skipped and reported, and a repeated id
    /// keeps the first.
    pub fn parse(json: &str) -> Result<(ServiceCatalog, Vec<Skipped>), CatalogError> {
        let raw: Value = serde_json::from_str(json).map_err(|e| CatalogError::NotJson(e.to_string()))?;
        let schema = raw.get("schema").and_then(Value::as_u64).ok_or_else(|| CatalogError::NotJson("schema is missing".into()))?;
        if schema != CATALOG_SCHEMA as u64 {
            return Err(CatalogError::Schema(schema));
        }
        let mut out = ServiceCatalog { schema: CATALOG_SCHEMA, services: Vec::new() };
        let mut skipped = Vec::new();
        for (index, item) in raw.get("services").and_then(Value::as_array).cloned().unwrap_or_default().into_iter().enumerate() {
            let id = item.get("id").and_then(Value::as_str).map(str::to_string);
            let entry = match serde_json::from_value::<ServiceCatalogEntry>(item) {
                Ok(e) => e,
                Err(e) => {
                    skipped.push(Skipped { index, id, why: e.to_string() });
                    continue;
                }
            };
            if let Err(why) = entry.check() {
                skipped.push(Skipped { index, id, why });
            } else if out.services.iter().any(|s| s.id == entry.id) {
                skipped.push(Skipped { index, id, why: "the id is listed twice; the first is kept".into() });
            } else {
                out.services.push(entry);
            }
        }
        Ok((out, skipped))
    }

    pub fn get(&self, id: &str) -> Option<&ServiceCatalogEntry> {
        self.services.iter().find(|s| s.id == id)
    }
}
