// SPDX-License-Identifier: MPL-2.0
//! MOD-SYNC-2: the canary's dry round. A new version of the `sync.` module must run this before it goes live (the slot's health
//! check): the host hands it a script of edits on a scratch collection, the module runs the rounds on an in-memory replica and
//! remote (so it computes and writes nothing) and answers what it ended with. The host compares that with what the compiled-in
//! engine computes for the same script (`module::canary_expected`, checked by a test); any difference keeps the old version.
//! Built into the module (by path, with the memory doubles) and into the host's tests only.

use super::{sync, MemRemote, MemReplica, Replica, Result, Settings, SyncError};
use serde_json::{json, Map, Value};

/// The peer name of the scratch link.
pub const PEER: &str = "canary";

/// Run `script` on a fresh in-memory replica and remote. Steps: `{"local": id, "values": {..}|null}` (an edit or a delete in the
/// folder), `{"remote": id, "values": {..}|null}` (one on the other device), `{"round": true}`. Answers each round's counts, both
/// sides' heads, the link's bases and its open conflicts (no time stamps, so the answer is the same on every run).
pub fn dry_round(script: &Value, settings: &Settings) -> Result<Value> {
    let mut replica = MemReplica::new(settings.clone());
    let remote = MemRemote::new(settings.clone());
    let mut rounds = Vec::new();
    for s in script.as_array().ok_or_else(|| SyncError::Bad("the canary script is not a list".into()))? {
        let values = s.get("values").filter(|v| !v.is_null()).cloned();
        if let Some(id) = s.get("local").and_then(Value::as_str) {
            match values {
                Some(v) => replica.records.insert(id.to_string(), v),
                None => replica.records.remove(id),
            };
        } else if let Some(id) = s.get("remote").and_then(Value::as_str) {
            remote.edit(id, values);
        } else if s.get("round").is_some() {
            let r = sync(&mut replica, &remote, PEER, settings)?;
            rounds.push(json!({"pulled": r.pulled, "pushed": r.pushed, "converged": r.converged, "conflicts": r.conflicts, "pushConflicts": r.push_conflicts, "refused": r.refused.len()}));
        } else {
            return Err(SyncError::Bad(format!("a canary step is none of local, remote, round: {s}")));
        }
    }
    let local: Map<String, Value> = replica.heads().iter().map(|(id, h)| (id.clone(), json!(h.rev))).collect();
    let theirs: Map<String, Value> = remote.heads().iter().map(|(id, d)| (id.clone(), json!(d.rev))).collect();
    let link = replica.link(PEER).clone();
    Ok(json!({"rounds": rounds, "local": local, "remote": theirs, "bases": link.bases, "conflicts": link.conflicts.keys().collect::<Vec<_>>()}))
}
