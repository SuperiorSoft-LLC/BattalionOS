// SPDX-License-Identifier: MPL-2.0
//! SITE-3: an app's process part reaches the computers its person paired (`peer.*`, permission `peers`). The app sends only the
//! calls of the capability its manifest serves (`peer.capability`, e.g. `services` -> `os_services_*`): the same app on the
//! other computer answers them (`peerlink::serve_call` -> `app_call`), behind that computer's grant for this pairing. The OS
//! carries the call; it never reads it.
//!
//! - `peer.list` -> `[{id, name, remoteName, side, status}]`: the caller's person's pairings (only theirs).
//! - `peer.call {peer, cmd, args}` -> the other computer's answer, or its refusal with its code (`permission` when it does not
//!   share the capability, `unreachable` when the link is down, `not_available` when no app there serves it).

use crate::caps::{Caller, CapError, Capability};
use crate::shell::ShellApi;
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock, Weak};

/// The command prefix.
pub const PREFIX: &str = "peer.";

/// The capability; it reaches the shell (made after the capabilities) through the boot cell.
pub struct PeerCap {
    shell: Arc<OnceLock<Weak<ShellApi>>>,
}

impl PeerCap {
    pub fn new(shell: Arc<OnceLock<Weak<ShellApi>>>) -> PeerCap {
        PeerCap { shell }
    }
}

/// The capability `app` serves to paired computers, from its installed manifest.
fn served_by(api: &ShellApi, app: &str) -> Option<&'static crate::peers::Capability> {
    let armory = &api.core.armory;
    let a = armory.installed().ok()?.into_iter().find(|a| a.id == app)?;
    let cap = armory.installed_manifest(&a.id, &a.version)?.peer?.capability;
    crate::peers::CAPABILITIES.iter().find(|c| c.id == cap && c.by_app)
}

impl Capability for PeerCap {
    fn prefix(&self) -> &'static str {
        PREFIX
    }
    fn permission(&self) -> Option<&'static str> {
        Some(battalion_app_api::manifest::PERM_PEERS)
    }
    fn call(&self, caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        let api = self.shell.get().and_then(Weak::upgrade).ok_or_else(|| CapError::new("not_available", "the OS is still starting"))?;
        let uid = caller.user.as_str();
        match cmd {
            "peer.list" => {
                let links = &api.core.peer_links;
                let list: Vec<Value> = api
                    .core
                    .peers
                    .list(uid)
                    .into_iter()
                    .map(|p| json!({"id": p.id, "name": p.name, "remoteName": p.remote_name, "side": p.side, "status": links.status(&p.id)}))
                    .collect();
                Ok(json!(list))
            }
            "peer.call" => {
                let peer = args.get("peer").and_then(Value::as_str).ok_or_else(|| CapError::bad_args("peer.call needs a peer"))?;
                let call = args.get("cmd").and_then(Value::as_str).ok_or_else(|| CapError::bad_args("peer.call needs a cmd"))?;
                let cap = served_by(&api, &caller.id).ok_or_else(|| CapError::new("permission", format!("'{}' serves no capability to paired computers (manifest peer)", caller.id)))?;
                if !call.starts_with(cap.prefix) {
                    return Err(CapError::new("permission", format!("'{}' may send only {}* calls to a paired computer", caller.id, cap.prefix)));
                }
                if !api.core.peers.list(uid).iter().any(|p| p.id == peer) {
                    return Err(CapError::new("not_found", "no such paired computer"));
                }
                let inner = args.get("args").cloned().unwrap_or_else(|| json!({}));
                api.core.peer_links.call(peer, call, inner).map_err(|e| CapError::new(&e.code, e.message))
            }
            _ => Err(CapError::new("unsupported", format!("unknown call {cmd}"))),
        }
    }
}
