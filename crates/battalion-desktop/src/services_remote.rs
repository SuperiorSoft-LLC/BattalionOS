// SPDX-License-Identifier: MPL-2.0
//! CM-B4: the server targets of the Services app. The flow and the tunnel live in `battalion-services-remote`; this module
//! answers the page calls for a target other than This PC in the shapes of `apps/services/src/types.ts`, reusing This
//! PC's catalog (verified on this device) and plan sheet.
//!
//! - `os_services_server_probe` / `_trust` / `_install` / `_pair`: "Add server" ([`battalion_services_remote::add`]). The
//!   manager image is `os.json` `services.managerImage` in this PC's Docker (default `bos-cloud-manager:local`), or a
//!   signed registry digest `<repository>@sha256:<hex>` checked against `services.managerCosignKey` (CM-E2E-1).
//! - `os_services_targets`: This PC, then each saved server with online/offline.
//! - `os_services_list` / `_logs` / `_plan` / `_apply` for a server: over the tunnel. The plan carries the chosen
//!   manifest and its dependencies' manifests from this PC's verified catalog; `apply` is signed by the vault's services
//!   key over the hash the person was shown, and runs on its own thread with the same progress and done events.

use crate::services_calls::{self as c, THIS_PC};
use crate::services_host::{self as host, LocalServices};
use battalion_services::resolver::Catalog as _;
use battalion_services_api::{Plan, ServiceManifest};
use battalion_services_remote::{ImageSource, LocalDockerImage, Remote, SignedRegistryImage};
use serde_json::{json, Value};
use std::sync::Arc;

/// The manager image when `services.managerImage` is not set.
pub const DEFAULT_MANAGER_IMAGE: &str = "bos-cloud-manager:local";

/// The remote side of the Services calls.
pub struct RemoteServices {
    pub remote: Remote,
    pub pc: Arc<LocalServices>,
}

impl RemoteServices {
    fn manager_image(&self) -> String {
        self.pc.os_section().get("managerImage").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(DEFAULT_MANAGER_IMAGE).to_string()
    }

    /// This PC (from the embedded engine) and every saved server.
    pub fn targets(&self) -> Value {
        let mut out: Vec<Value> = self.pc.targets().as_array().cloned().unwrap_or_default().into_iter().filter(|t| t["kind"] == "local").collect();
        out.extend(self.remote.targets());
        Value::Array(out)
    }

    pub fn server_probe(&self, args: &Value) -> Result<Value, String> {
        let host = c::need(args, "host", c::SERVER_PROBE)?;
        let user = c::need(args, "user", c::SERVER_PROBE)?;
        let port = args.get("port").and_then(Value::as_u64).unwrap_or(22);
        let port = u16::try_from(port).map_err(|_| "bad_args: the port is 1 to 65535".to_string())?;
        to_value(self.remote.probe(&host, port, &user)?)
    }

    pub fn server_trust(&self, args: &Value) -> Result<Value, String> {
        let check = self.remote.trust(&c::need(args, "probeId", c::SERVER_TRUST)?, &c::need(args, "fingerprint", c::SERVER_TRUST)?)?;
        let mut v = to_value(&check)?;
        // The page's `manager` is `none` or `unpaired`; a manager that already knows a device is not ours to pair.
        if check.manager == "paired" {
            v["manager"] = json!("unpaired");
        }
        Ok(v)
    }

    /// The manager image to install: a digest-pinned `services.managerImage` is a signed registry image, checked against
    /// `services.managerCosignKey` (refused without one); any other reference is an image in this PC's Docker.
    fn manager_source(&self) -> Result<Box<dyn ImageSource>, String> {
        let reference = self.manager_image();
        if !reference.contains('@') {
            return Ok(Box::new(LocalDockerImage { reference }));
        }
        let key = self.pc.os_section().get("managerCosignKey").and_then(Value::as_str).filter(|k| !k.trim().is_empty()).map(str::to_string);
        let key = key.ok_or("bad_args: services.managerImage is a registry digest; set services.managerCosignKey to the key it is signed with")?;
        SignedRegistryImage::parse(&reference, &key).map(|i| Box::new(i) as Box<dyn ImageSource>).ok_or_else(|| format!("bad_args: services.managerImage '{reference}' is not <repository>@sha256:<hex>"))
    }

    pub fn server_install(&self, args: &Value) -> Result<Value, String> {
        let image = self.manager_source()?;
        let r = to_value(self.remote.install(&c::need(args, "probeId", c::SERVER_INSTALL)?, &c::need(args, "name", c::SERVER_INSTALL)?, &*image)?);
        self.pc.changed_target("");
        r
    }

    pub fn server_pair(&self, args: &Value) -> Result<Value, String> {
        let r = to_value(self.remote.pair(&c::need(args, "probeId", c::SERVER_PAIR)?, &c::need(args, "name", c::SERVER_PAIR)?, &c::need(args, "code", c::SERVER_PAIR)?)?);
        self.pc.changed_target("");
        r
    }

    /// `services.list` of a server, as the page draws it.
    pub fn list(&self, target: &str) -> Result<Value, String> {
        let v = self.remote.call(target, "services.list", "", Value::Null)?;
        let mut out = Vec::new();
        for s in v.get("services").and_then(Value::as_array).cloned().unwrap_or_default() {
            let Ok(m) = serde_json::from_value::<ServiceManifest>(s["manifest"].clone()) else { continue };
            let status = s.pointer("/live/status").and_then(Value::as_str);
            let health = s.pointer("/live/health").and_then(Value::as_str).unwrap_or("none");
            let state = match (status, health) {
                (None, _) => "failed",
                (Some("running"), "unhealthy") => "unhealthy",
                (Some("running"), _) => "running",
                (Some("restarting"), _) => "starting",
                _ if s.pointer("/installed/state").and_then(Value::as_str) == Some("failed") => "failed",
                _ => "stopped",
            };
            let mut item = json!({
                "id": s["id"], "name": m.name, "version": s.pointer("/installed/version"), "state": state, "health": health, "memoryMb": 0,
                "usedBy": [], "depends": [],
                "image": {"ref": m.image.reference, "digest": s.pointer("/installed/imageDigest"), "signedBy": host::signed_by(&m)},
                "settings": host::settings_of(&m),
            });
            if let Some(mb) = m.resources.as_ref().and_then(|r| r.memory_mb) {
                item["memoryLimitMb"] = json!(mb);
            }
            out.push(item);
        }
        Ok(Value::Array(out))
    }

    /// A server service's last log lines.
    pub fn logs(&self, target: &str, service: &str, tail: Option<u64>) -> Result<Value, String> {
        let s = self.pc.settings();
        let tail = tail.unwrap_or(s.log_tail_default).min(s.log_tail_max);
        let v = self.remote.call(target, "logs", service, json!({"tail": tail}))?;
        let lines = v.get("lines").and_then(Value::as_array).cloned().unwrap_or_default();
        Ok(Value::Array(lines.into_iter().map(|l| json!({"at": host::iso_ms(l["at"].as_u64().unwrap_or(0)), "stream": l["stream"], "text": l["text"]})).collect()))
    }

    /// The manager's args for a page plan request: install carries the chosen manifest and its dependencies' manifests
    /// from this PC's verified catalog.
    fn wire_args(&self, req: &Value) -> Result<(String, Value, Option<ServiceManifest>), String> {
        let op = req.get("op").and_then(Value::as_str).unwrap_or("");
        let service = c::need(req, "service", c::PLAN)?;
        match op {
            "install" => {
                let catalog = self.pc.engine_catalog();
                let m = host::pick_version(&catalog, &service, req.get("version").and_then(Value::as_str))?;
                let mut manifests = vec![m.clone()];
                let mut todo: Vec<String> = m.depends.iter().map(|d| d.service.clone()).collect();
                while let Some(dep) = todo.pop() {
                    for v in catalog.versions(&dep) {
                        if !manifests.iter().any(|x| x.id == v.id && x.version == v.version) {
                            todo.extend(v.depends.iter().map(|d| d.service.clone()));
                            manifests.push(v);
                        }
                    }
                }
                let asked: Vec<Value> = host::asked_of(&m, req).into_iter().map(|((s, n), v)| json!({"service": s, "name": n, "value": v})).collect();
                Ok((service, json!({"op": "install", "manifests": manifests, "asked": asked}), Some(m)))
            }
            "remove" => Ok((service, json!({"op": "remove", "deleteData": c::flag(req, "deleteData")}), None)),
            "update" => {
                let target = c::need(req, "target", c::PLAN)?;
                let installed = self.installed_version(&target, &service)?;
                let m = server_update_version(&self.pc.engine_catalog(), &service, installed.as_deref(), req.get("version").and_then(Value::as_str))?;
                // CM-SEC4 M2, M3: what the person explicitly accepted on the plan sheet; the manager plans with the same flags.
                let mut args = json!({"op": "update", "manifest": m});
                for k in ["downgrade", "acceptKeyChange"] {
                    if c::flag(req, k) {
                        args[k] = json!(true);
                    }
                }
                Ok((service, args, Some(m)))
            }
            "rollback" => Ok((service, json!({"op": "rollback"}), None)),
            "" => Err("bad_args: name an op".into()),
            other => Err(format!("not_available: '{other}' on a server comes in a later version of BattalionOS")),
        }
    }

    /// The version of `service` installed on server `target` (`None`: not installed there).
    fn installed_version(&self, target: &str, service: &str) -> Result<Option<String>, String> {
        let v = self.remote.call(target, "services.list", "", Value::Null)?;
        Ok(v.get("services").and_then(Value::as_array).into_iter().flatten().find(|s| s["id"] == service).and_then(|s| s.pointer("/installed/version")).and_then(Value::as_str).map(str::to_string))
    }

    /// `settings_set` on a server: one `settings.set` key of its manager, signed over `sha256({key, value})`.
    pub fn settings_set(&self, target: &str, key: &str, value: &Value) -> Result<Value, String> {
        let args = battalion_services_api::settings::SettingsSetArgs { key: key.to_string(), value: value.clone() };
        args.validate().map_err(|r| format!("bad_args: {key} cannot be set to that value: {}", r.message()))?;
        let plan = args.plan_sha256();
        let wire = serde_json::to_value(&args).map_err(|e| format!("internal: {e}"))?;
        let r = self.remote.apply(target, battalion_services_api::Op::SettingsSet.name(), battalion_services_api::settings::SUBJECT, wire, &plan)?;
        self.pc.changed_target(target);
        Ok(r)
    }

    /// `manager.update` on a server: a manager release (`service.json` text and its `.minisig`, signed by the release key
    /// the manager pins). The device signs the manifest's sha256; the manager pulls the digest-pinned image and hands over
    /// to it (takeover), the services keep running.
    pub fn manager_update(&self, target: &str, manifest: &str, minisig: &str) -> Result<Value, String> {
        self.manager_update_with(target, manifest, minisig, false)
    }

    /// `manager.update`, `downgrade`: the person approved going back to an older release (CM-SEC4 M2; the plan hash then
    /// covers the downgrade itself, see [`manager_plan_sha256`]).
    fn manager_update_with(&self, target: &str, manifest: &str, minisig: &str, downgrade: bool) -> Result<Value, String> {
        let plan = manager_plan_sha256(manifest, downgrade);
        let mut args = json!({"manifest": manifest, "minisig": minisig});
        if downgrade {
            args["downgrade"] = json!(true);
        }
        let r = self.remote.apply(target, battalion_services_api::Op::ManagerUpdate.name(), battalion_services_api::names::MANAGER_CONTAINER, args, &plan)?;
        self.pc.changed_target("");
        Ok(r)
    }

    /// The version of the manager on server `target`, as its last answer said.
    fn manager_version(&self, target: &str) -> Result<Option<String>, String> {
        let t = self.remote.targets().into_iter().find(|t| t["id"] == target).ok_or_else(|| format!("unknown-target: there is no server '{target}'"))?;
        Ok(t.pointer("/server/managerVersion").and_then(Value::as_str).map(str::to_string))
    }

    /// CM-UI4 `os_services_manager_plan` `{target, release, downgrade?}`: what a manager update with that release does.
    /// Changes nothing; the manager checks the release signature again when it is asked to update.
    pub fn manager_plan(&self, args: &Value) -> Result<Value, String> {
        let target = c::need(args, "target", c::MANAGER_PLAN)?;
        if !is_server(&target) {
            return Err("bad_args: This PC has no cloud manager".into());
        }
        let (manifest, minisig) = read_release(args, c::MANAGER_PLAN)?;
        release_plan(&target, &manifest, &minisig, self.manager_version(&target)?.as_deref(), c::flag(args, "downgrade"))
    }

    /// CM-UI4 `os_services_manager_update` `{target, release, downgrade?, planSha256}`: re-reads the release and signs only
    /// when it still hashes to the plan the person saw (`plan-changed` otherwise).
    pub fn manager_update_signed(&self, args: &Value) -> Result<Value, String> {
        let target = c::need(args, "target", c::MANAGER_UPDATE)?;
        let shown = c::need(args, "planSha256", c::MANAGER_UPDATE)?;
        let (manifest, minisig) = read_release(args, c::MANAGER_UPDATE)?;
        let fresh = release_plan(&target, &manifest, &minisig, self.manager_version(&target)?.as_deref(), c::flag(args, "downgrade"))?;
        if fresh["planSha256"] != shown.as_str() {
            return Err("plan-changed: the release file or the manager changed since the plan was shown; look at the new plan".into());
        }
        // The downgrade flag the plan hashed (an approval on a newer release is no downgrade and is not sent).
        self.manager_update_with(&target, &manifest, &minisig, fresh["plan"]["downgrade"] == true)
    }

    /// Remove a server from this PC: its entry, connection, session and pinned host key. What runs on it stays.
    pub fn server_remove(&self, target: &str) -> Result<Value, String> {
        if !is_server(target) {
            return Err("bad_args: This PC is not a server".into());
        }
        let r = self.remote.forget(target, true)?;
        self.pc.changed_target("");
        Ok(json!({"removed": r}))
    }

    /// `plan` on a server: the plan sheet and the manager's plan hash.
    pub fn plan(&self, req: &Value) -> Result<Value, String> {
        let target = c::need(req, "target", c::PLAN)?;
        let (service, args, m) = self.wire_args(req)?;
        let v = self.remote.plan(&target, &service, args)?;
        let plan: Plan = serde_json::from_value(v["plan"].clone()).map_err(|_| "upstream: the server's plan did not read".to_string())?;
        let name = m.as_ref().map(|m| m.name.clone()).unwrap_or_else(|| service.clone());
        let mut page = host::page_plan(&plan, &target, &name);
        if plan.backup {
            host::with_backup_estimate(&mut page, &plan.op, v["backupEstimateBytes"].as_u64());
        }
        if let Some(m) = &m {
            page["toVersion"] = json!(m.version);
        }
        Ok(json!({"plan": page, "planSha256": v["planSha256"]}))
    }

    /// `apply` on a server: signed over the hash shown; runs on its own thread, the page hears progress and done.
    pub fn apply(self: &Arc<Self>, req: &Value) -> Result<Value, String> {
        let target = c::need(req, "target", c::APPLY)?;
        let signed = c::need(req, "planSha256", c::APPLY)?;
        let (service, args, _) = self.wire_args(req)?;
        let op = req.get("op").and_then(Value::as_str).unwrap_or("").to_string();
        let rid = battalion_services::state::new_uuid().map_err(|e| format!("internal: {e}"))?;
        let (me, id) = (self.clone(), rid.clone());
        std::thread::Builder::new()
            .name("services-remote-apply".into())
            .spawn(move || {
                let word = match op.as_str() {
                    "remove" => "Removing…",
                    "update" => "Updating…",
                    "rollback" => "Rolling back…",
                    _ => "Installing…",
                };
                me.pc.emit(c::HOST_PROGRESS, json!({"target": target, "service": service, "op": op, "step": "apply", "text": word, "percent": null, "rid": id}));
                let r = me.remote.apply(&target, &op, &service, args, &signed);
                let mut done = json!({"target": target, "service": service, "op": op, "ok": r.is_ok(), "rid": id});
                match r {
                    // An update whose new version failed: the manager put the old one back.
                    Ok(v) if op == "update" && v.get("outcome").and_then(Value::as_str).is_some_and(|o| o != "updated") => {
                        let rolled = v["outcome"] != "failed";
                        done["ok"] = json!(false);
                        done["rolledBack"] = json!(rolled);
                        done["error"] = json!(format!("update-failed: {}{}", v["reason"].as_str().unwrap_or("the new version did not settle"), if rolled { "; the previous version runs again" } else { "" }));
                    }
                    Ok(_) => {}
                    Err(e) => done["error"] = json!(e),
                }
                me.pc.emit(c::HOST_DONE, done);
                me.pc.changed_target(&target);
            })
            .map_err(|e| format!("internal: {e}"))?;
        Ok(json!({"rid": rid}))
    }
}

/// The catalog version a server update goes to: the one named, else the newest newer than `installed`.
fn server_update_version(cat: &battalion_services::resolver::MemoryCatalog, service: &str, installed: Option<&str>, version: Option<&str>) -> Result<ServiceManifest, String> {
    let installed = installed.ok_or_else(|| "not-installed: that service is not installed on this server".to_string())?;
    if version.is_some_and(|v| !v.is_empty()) {
        return host::pick_version(cat, service, version);
    }
    let cur = battalion_app_api::Version::parse(installed);
    cat.versions(service)
        .into_iter()
        .filter_map(|m| battalion_app_api::Version::parse(&m.version).map(|p| (p, m)))
        .filter(|(p, _)| cur.as_ref().is_none_or(|c| p > c))
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, m)| m)
        .ok_or_else(|| "up-to-date: there is no newer version in the catalog".to_string())
}

/// True when `target` names a server (anything but This PC).
pub fn is_server(target: &str) -> bool {
    !target.is_empty() && target != THIS_PC
}

/// The plan a device signs for `manager.update` (the manager's `release::UpdateArgs::plan_sha256`): the release manifest's
/// sha256, or for an approved downgrade the sha256 of the canonical `{"downgrade": true, "manifestSha256": ...}`.
pub fn manager_plan_sha256(manifest: &str, downgrade: bool) -> String {
    let sha = battalion_services_api::sha256_hex(manifest.as_bytes());
    if downgrade {
        battalion_services_api::sha256_hex(battalion_services_api::canonical_json(&json!({"downgrade": true, "manifestSha256": sha})).as_bytes())
    } else {
        sha
    }
}

/// A manager release the page picked: `release` is the `file:` url of its `service.json`; its signature is the
/// `.minisig` beside it.
fn read_release(args: &Value, cmd: &str) -> Result<(String, String), String> {
    let url = c::need(args, "release", cmd)?;
    let path = host::file_url_path(&url).ok_or_else(|| format!("bad_args: {cmd} needs a file: url"))?;
    let manifest = std::fs::read_to_string(&path).map_err(|_| "release-unreadable: that release file could not be read".to_string())?;
    let mut sig = path.into_os_string();
    sig.push(".minisig");
    let minisig = std::fs::read_to_string(&sig).map_err(|_| "release-unsigned: there is no .minisig beside that release file, so it cannot be used".to_string())?;
    Ok((manifest, minisig))
}

/// The page's manager update plan (pure): current -> new version, the digest-pinned image, who the signature says signed it,
/// the SEC4 downgrade warning, and the hash to sign. An older release without `downgrade` is refused `downgrade`.
pub fn release_plan(target: &str, manifest: &str, minisig: &str, current: Option<&str>, downgrade: bool) -> Result<Value, String> {
    let m = ServiceManifest::parse(manifest).map_err(|_| "manifest-invalid: that file is not a service.json".to_string())?;
    if m.id != battalion_services_api::names::MANAGER_CONTAINER {
        return Err(format!("manifest-invalid: that release is '{}', not the cloud manager", m.id));
    }
    let sig = minisign_verify::Signature::decode(minisig).map_err(|_| "release-unsigned: the .minisig beside that release does not read as a signature".to_string())?;
    let cur = current.and_then(battalion_app_api::Version::parse);
    let older = cur.as_ref().is_some_and(|c| m.semver() < *c);
    if cur.as_ref().is_some_and(|c| m.semver() == *c) {
        return Err(format!("up-to-date: the manager already runs {}", m.version));
    }
    if older && !downgrade {
        return Err("downgrade: this release is older than the manager that runs; approve it as a downgrade to go back".into());
    }
    let mut warnings = Vec::new();
    if older {
        warnings.push(json!({"level": "warn", "code": "downgrade", "text": "This goes back to an older manager than the one that runs."}));
    }
    if cur.is_none() {
        warnings.push(json!({"level": "info", "code": "version-unknown", "text": "The manager's version is not known; it refuses an older release unless you approve a downgrade."}));
    }
    let trusted = sig.trusted_comment().trim();
    Ok(json!({
        "plan": {
            "target": target, "fromVersion": current, "toVersion": m.version, "downgrade": older,
            "image": {"ref": m.image.reference, "digest": m.image.digest},
            "signedAs": if trusted.is_empty() { Value::Null } else { json!(trusted) },
            "warnings": warnings,
        },
        "planSha256": manager_plan_sha256(manifest, older),
    }))
}

fn to_value<T: serde::Serialize>(v: T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| format!("internal: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use battalion_services::resolver::MemoryCatalog;

    fn m(version: &str) -> ServiceManifest {
        ServiceManifest::from_value(json!({
            "schema": 1, "id": "web", "name": "Web", "version": version,
            "image": {"ref": "127.0.0.1:5000/web", "digest": format!("sha256:{}", "a".repeat(64)), "platforms": ["linux/amd64"]},
            "health": {"exec": ["true"]},
        }))
        .unwrap()
    }

    fn release(version: &str) -> (String, String) {
        let manifest = json!({
            "schema": 1, "id": "battalion-cloud-manager", "name": "BattalionOS Cloud Manager", "version": version, "publisher": "SuperiorSoft",
            "image": {"ref": "ghcr.io/superiorsoft/bos-cloud-manager", "digest": format!("sha256:{}", "b".repeat(64)), "platforms": ["linux/amd64"]},
            "health": {"exec": ["/bos-cloud-manager", "hello"]},
        })
        .to_string();
        let key = battalion_host::armory::devicekey::DeviceKey::generate().unwrap();
        let sig = key.sign_with(manifest.as_bytes(), "manager release 0.2.0", "test release");
        (manifest, sig)
    }

    /// CM-UI4: the manager update plan shows current -> new, the image and the signature's comment; the hash is the
    /// manifest's sha256 (what the manager's `release::UpdateArgs::plan_sha256` checks).
    #[test]
    fn manager_release_plan() {
        let (man, sig) = release("0.2.0");
        let p = release_plan("home", &man, &sig, Some("0.1.0"), false).unwrap();
        assert_eq!(p["plan"]["fromVersion"], "0.1.0");
        assert_eq!(p["plan"]["toVersion"], "0.2.0");
        assert_eq!(p["plan"]["downgrade"], false);
        assert_eq!(p["plan"]["image"]["digest"], format!("sha256:{}", "b".repeat(64)));
        assert_eq!(p["plan"]["signedAs"], "manager release 0.2.0");
        assert_eq!(p["planSha256"], battalion_services_api::sha256_hex(man.as_bytes()));
        // An approval on a newer release is no downgrade: same hash.
        assert_eq!(release_plan("home", &man, &sig, Some("0.1.0"), true).unwrap()["planSha256"], p["planSha256"]);
        assert!(release_plan("home", &man, &sig, Some("0.2.0"), false).unwrap_err().starts_with("up-to-date:"));
        assert!(release_plan("home", &man, "not a signature", Some("0.1.0"), false).unwrap_err().starts_with("release-unsigned:"));
        let other = man.replace("battalion-cloud-manager", "web");
        assert!(release_plan("home", &other, &sig, Some("0.1.0"), false).unwrap_err().starts_with("manifest-invalid:"));
    }

    /// CM-SEC4 M2 on the page: an older release is refused until the person approves the downgrade; then the plan says so
    /// and its hash covers the downgrade (`{"downgrade": true, "manifestSha256"}`).
    #[test]
    fn manager_release_downgrade_needs_approval() {
        let (man, sig) = release("0.0.9");
        assert!(release_plan("home", &man, &sig, Some("0.1.0"), false).unwrap_err().starts_with("downgrade:"));
        let p = release_plan("home", &man, &sig, Some("0.1.0"), true).unwrap();
        assert_eq!(p["plan"]["downgrade"], true);
        assert_eq!(p["plan"]["warnings"][0]["code"], "downgrade");
        assert_eq!(p["planSha256"], manager_plan_sha256(&man, true));
        assert_ne!(manager_plan_sha256(&man, true), manager_plan_sha256(&man, false));
    }

    /// CM-E2E-1: a server update goes to the version named, else the newest newer than the server's.
    #[test]
    fn server_update_picks_the_newest_newer_version() {
        let mut cat = MemoryCatalog::new();
        for v in ["0.1.0", "0.1.1", "0.2.0"] {
            cat.add(m(v));
        }
        assert_eq!(server_update_version(&cat, "web", Some("0.1.0"), None).unwrap().version, "0.2.0");
        assert_eq!(server_update_version(&cat, "web", Some("0.1.0"), Some("0.1.1")).unwrap().version, "0.1.1");
        assert!(server_update_version(&cat, "web", Some("0.2.0"), None).unwrap_err().starts_with("up-to-date:"));
        assert!(server_update_version(&cat, "web", None, None).unwrap_err().starts_with("not-installed:"));
    }

    #[test]
    fn a_digest_pinned_manager_image_reads_as_signed_registry_image() {
        let key = "-----BEGIN PUBLIC KEY-----
-----END PUBLIC KEY-----
";
        let d = format!("sha256:{}", "c".repeat(64));
        let i = SignedRegistryImage::parse(&format!("127.0.0.1:18980/bos/cloud-manager@{d}"), key).unwrap();
        assert_eq!((i.repository.as_str(), i.digest.as_str()), ("127.0.0.1:18980/bos/cloud-manager", d.as_str()));
        assert!(SignedRegistryImage::parse("bos-cloud-manager:local", key).is_none());
        assert!(SignedRegistryImage::parse("r@sha256:abc", key).is_none());
        assert!(SignedRegistryImage::parse(&format!("@{d}"), key).is_none());
    }
}
