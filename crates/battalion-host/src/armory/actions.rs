// SPDX-License-Identifier: MPL-2.0
//! CAL-AGENT-1: app actions that agents can call. An app declares what it offers in its manifest (`actions`:
//! `{"<name>": {"title", "write"}}`). An agent asks through the same inbox as a personal app:
//!
//! ```text
//! <home>/inbox/<rid>.json                  {"schema":1,"op":"action","id":"<app id>","action":"<name>","args":{...},"agent":"<who>"}
//! <home>/inbox/<rid>.result.json           waiting -> done {result} | declined | refused | failed
//! <home>/inbox/staged/<rid>/action.json    the OS's record of the call (what the prompt shows, and whether it may run)
//! ```
//!
//! A read action (`write: false`) is handed to the app at once. A write action waits for the person: the prompt shows the
//! app, the agent, the action's title and the exact arguments. A list in the arguments (a week of shifts) is still ONE
//! request, so it is ONE approval. Decline = the app is never asked.
//!
//! The app's own page runs the action (`os_app_action_take`, then `os_app_action_done`), so the app's own rules and store
//! apply, and its open window shows the change at once. The OS opens the app when it is not open. Only the app the request
//! names can answer it, and only for a call that was handed to it (approved, or a read).
//!
//! Generic: the OS knows no action by name; it reads `write` from the manifest of the app the request names.

use super::*;
use super::personal::InboxEvent;
use battalion_app_api::Manifest;
use serde_json::Value;

pub const ACTION_OP: &str = "action";
const RECORD: &str = "action.json";

/// The OS's record of one action request: what the prompt shows, and whether it was handed to the app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionOffer {
    pub rid: String,
    /// The app's id and name.
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub action: String,
    /// The manifest's title of the action ("Add events").
    pub title: String,
    pub write: bool,
    pub agent: String,
    /// The exact arguments, as the agent sent them.
    pub args: Value,
    /// Handed to the app (a read, or a write the person approved).
    #[serde(default)]
    pub handed: bool,
}

/// What the app's page takes (`os_app_action_take`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionCall {
    pub rid: String,
    pub action: String,
    pub args: Value,
}

impl ActionOffer {
    pub fn call(&self) -> ActionCall {
        ActionCall { rid: self.rid.clone(), action: self.action.clone(), args: self.args.clone() }
    }
}

impl Armory {
    fn action_record(&self, rid: &str) -> Option<ActionOffer> {
        if !personal::valid_rid(rid) {
            return None;
        }
        store::read_json(&self.staged_dir(rid).join(RECORD)).ok().flatten()
    }

    fn save_action(&self, o: &ActionOffer) -> Result<()> {
        let dir = self.staged_dir(&o.rid);
        std::fs::create_dir_all(&dir)?;
        store::write_json(&dir.join(RECORD), o)?;
        Ok(())
    }

    fn action_answer_state(&self, rid: &str, state: &str, id: Option<&str>, message: String, result: Option<Value>) -> InboxResult {
        let r = InboxResult { schema: 1, rid: rid.into(), state: state.into(), id: id.map(str::to_string), version: None, from: None, message, result };
        let _ = self.inbox_finish(&r);
        r
    }

    /// An `action` request, with the installed manifest of the app it names (`Err` = not installed). A write is staged for the
    /// person ([`InboxEvent::ActionOffer`]); a read is handed to the app at once ([`InboxEvent::ActionRun`]); a request for an
    /// app or action that does not exist is refused.
    pub fn action_request(&self, req: &InboxRequest, manifest: std::result::Result<Manifest, String>, icon: Option<String>) -> InboxEvent {
        let rid = req.rid.as_str();
        let refuse = |m: String| InboxEvent::Answered(self.action_answer_state(rid, "refused", req.id.as_deref(), m, None));
        let (Some(id), Some(action)) = (req.id.as_deref(), req.action.as_deref()) else {
            return refuse("an action request names the app (`id`) and the action (`action`)".into());
        };
        let m = match manifest {
            Ok(m) => m,
            Err(e) => return refuse(format!("app '{id}' cannot take actions: {e}")),
        };
        let Some(spec) = m.actions.get(action) else {
            let offered: Vec<&str> = m.actions.keys().map(String::as_str).collect();
            let list = if offered.is_empty() { "none".to_string() } else { offered.join(", ") };
            return refuse(format!("app '{id}' offers no action '{action}' (it offers: {list})"));
        };
        let offer = ActionOffer {
            rid: rid.into(),
            id: id.into(),
            name: m.name.clone(),
            icon,
            action: action.into(),
            title: spec.title.clone(),
            write: spec.write,
            agent: req.agent.clone().filter(|a| !a.trim().is_empty()).unwrap_or_else(|| "an agent".into()),
            args: req.args.clone().unwrap_or(Value::Null),
            handed: !spec.write,
        };
        if let Err(e) = self.save_action(&offer) {
            return InboxEvent::Answered(self.action_answer_state(rid, "failed", Some(id), e.to_string(), None));
        }
        if spec.write {
            self.action_answer_state(rid, "waiting", Some(id), format!("waiting for the user's approval: {} in '{}'", offer.title, offer.name), None);
            InboxEvent::ActionOffer(offer)
        } else {
            self.action_answer_state(rid, "waiting", Some(id), format!("handed to '{}'; waiting for its answer", offer.name), None);
            InboxEvent::ActionRun(offer)
        }
    }

    /// The write actions waiting for the person (oldest first).
    pub fn action_pending(&self) -> Vec<ActionOffer> {
        let mut v: Vec<ActionOffer> = std::fs::read_dir(self.inbox_dir().join("staged"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| store::read_json::<ActionOffer>(&e.path().join(RECORD)).ok().flatten())
            .filter(|o| !o.handed && self.inbox_result(&o.rid).is_some_and(|r| r.state == "waiting"))
            .collect();
        v.sort_by(|a, b| a.rid.cmp(&b.rid));
        v
    }

    /// The person's answer to the prompt of write action `rid`. Decline: the app is never asked. Approve: the call is handed
    /// to the app (returned, for the caller to deliver). Only the shell's own window calls this.
    pub fn action_answer(&self, rid: &str, approve: bool) -> Result<(InboxResult, Option<ActionOffer>)> {
        let mut o = self.action_record(rid).filter(|o| !o.handed).ok_or_else(|| ArmoryError::WrongState(format!("no action request '{rid}' waits for an answer")))?;
        if self.inbox_result(rid).is_none_or(|r| r.state != "waiting") {
            return Err(ArmoryError::WrongState(format!("action request '{rid}' is already answered")));
        }
        if !approve {
            let r = self.action_answer_state(rid, "declined", Some(&o.id), format!("the user declined: {} in '{}'; nothing was changed", o.title, o.name), None);
            return Ok((r, None));
        }
        o.handed = true;
        self.save_action(&o)?;
        let r = self.action_answer_state(rid, "waiting", Some(&o.id), format!("the user approved; handed to '{}', waiting for its answer", o.name), None);
        Ok((r, Some(o)))
    }

    /// The handed calls of app `id` with no answer yet (after an OS restart the app takes them again).
    pub fn action_handed(&self, id: &str) -> Vec<ActionOffer> {
        let mut v: Vec<ActionOffer> = std::fs::read_dir(self.inbox_dir().join("staged"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| store::read_json::<ActionOffer>(&e.path().join(RECORD)).ok().flatten())
            .filter(|o| o.handed && o.id == id && self.inbox_result(&o.rid).is_some_and(|r| r.state == "waiting"))
            .collect();
        v.sort_by(|a, b| a.rid.cmp(&b.rid));
        v
    }

    /// App `id`'s page answers call `rid`: `Ok(result)` = done, `Err(text)` = failed. Only the app the request named, and only
    /// for a call handed to it.
    pub fn action_done(&self, id: &str, rid: &str, outcome: std::result::Result<Value, String>) -> Result<InboxResult> {
        let o = self.action_record(rid).filter(|o| o.id == id && o.handed).ok_or_else(|| ArmoryError::WrongState(format!("app '{id}' has no action call '{rid}' to answer")))?;
        if self.inbox_result(rid).is_none_or(|r| r.state != "waiting") {
            return Err(ArmoryError::WrongState(format!("action call '{rid}' is already answered")));
        }
        Ok(match outcome {
            Ok(v) => self.action_answer_state(rid, "done", Some(id), format!("'{}' ran {}", o.name, o.action), Some(v)),
            Err(e) => self.action_answer_state(rid, "failed", Some(id), format!("'{}' could not run {}: {e}", o.name, o.action), None),
        })
    }
}
