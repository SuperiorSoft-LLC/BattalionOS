// SPDX-License-Identifier: MPL-2.0
//! CM-B4: the server targets of the Services app. The flow and the tunnel live in `battalion-services-remote`; this module
//! answers the page calls for a target other than This PC in the shapes of `apps/services/src/types.ts`, reusing This
//! PC's catalog (verified on this device) and plan sheet.
//!
//! - `os_services_server_probe` / `_trust` / `_install` / `_pair`: "Add server" ([`battalion_services_remote::add`]). The
//!   manager image is `os.json` `services.managerImage` in this PC's Docker (default `bos-cloud-manager:local`; phase C
//!   moves it to a signed registry digest).
//! - `os_services_targets`: This PC, then each saved server with online/offline.
//! - `os_services_list` / `_logs` / `_plan` / `_apply` for a server: over the tunnel. The plan carries the chosen
//!   manifest and its dependencies' manifests from this PC's verified catalog; `apply` is signed by the vault's services
//!   key over the hash the person was shown, and runs on its own thread with the same progress and done events.

use crate::services_calls::{self as c, THIS_PC};
use crate::services_host::{self as host, LocalServices};
use battalion_services::resolver::Catalog as _;
use battalion_services_api::{Plan, ServiceManifest};
use battalion_services_remote::{LocalDockerImage, Remote};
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

    pub fn server_install(&self, args: &Value) -> Result<Value, String> {
        let image = LocalDockerImage { reference: self.manager_image() };
        let r = to_value(self.remote.install(&c::need(args, "probeId", c::SERVER_INSTALL)?, &c::need(args, "name", c::SERVER_INSTALL)?, &image)?);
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
            "" => Err("bad_args: name an op".into()),
            other => Err(format!("not_available: '{other}' on a server comes in a later version of BattalionOS")),
        }
    }

    /// `plan` on a server: the plan sheet and the manager's plan hash.
    pub fn plan(&self, req: &Value) -> Result<Value, String> {
        let target = c::need(req, "target", c::PLAN)?;
        let (service, args, m) = self.wire_args(req)?;
        let v = self.remote.plan(&target, &service, args)?;
        let plan: Plan = serde_json::from_value(v["plan"].clone()).map_err(|_| "upstream: the server's plan did not read".to_string())?;
        let name = m.as_ref().map(|m| m.name.clone()).unwrap_or_else(|| service.clone());
        let mut page = host::page_plan(&plan, &target, &name);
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
                let word = if op == "remove" { "Removing…" } else { "Installing…" };
                me.pc.emit(c::HOST_PROGRESS, json!({"target": target, "service": service, "op": op, "step": "apply", "text": word, "percent": null, "rid": id}));
                let r = me.remote.apply(&target, &op, &service, args, &signed);
                let mut done = json!({"target": target, "service": service, "op": op, "ok": r.is_ok(), "rid": id});
                if let Err(e) = r {
                    done["error"] = json!(e);
                }
                me.pc.emit(c::HOST_DONE, done);
                me.pc.changed_target(&target);
            })
            .map_err(|e| format!("internal: {e}"))?;
        Ok(json!({"rid": rid}))
    }
}

/// True when `target` names a server (anything but This PC).
pub fn is_server(target: &str) -> bool {
    !target.is_empty() && target != THIS_PC
}

fn to_value<T: serde::Serialize>(v: T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| format!("internal: {e}"))
}
