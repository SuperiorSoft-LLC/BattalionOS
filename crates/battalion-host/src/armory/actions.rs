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
//! CM-UI2: a write action may name a read action as its `preview` (manifest). The OS then hands the page that read first,
//! with the same arguments (`previewOf` = the write action); its answer is the plan the prompt shows (what will change,
//! warnings, a refusal). Allow waits until the plan is in, and a plan the app refuses (`refused`) cannot be allowed. The plan
//! comes from the app the request names, never from the request.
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
    /// CM-UI2: the read action that answers this write's plan (the manifest's `preview`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_action: Option<String>,
    /// CM-UI2: the plan the app answered to the preview action, shown on the prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<Value>,
    /// CM-UI2: why the app could not answer the plan (the prompt says so and shows the arguments).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_error: Option<String>,
    /// ALWAYS-ALLOW-1: the prompt may offer "Always allow" (the action is a write the OS lets a standing rule cover; see
    /// `action_rules::never_offered`). Decided by the OS from the app's manifest, never from the request.
    #[serde(default)]
    pub always_ok: bool,
    /// ALWAYS-ALLOW-2: this PC's name in the request ("" when the action names no machine); what a standing rule is keyed on.
    #[serde(default)]
    pub target: String,
}

/// What the app's page takes (`os_app_action_take`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionCall {
    pub rid: String,
    pub action: String,
    pub args: Value,
    /// CM-UI2: set on a preview call: the write action whose plan is asked (the page answers the plan, it changes nothing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_of: Option<String>,
}

impl ActionOffer {
    /// CM-UI2: a write whose plan the app has not answered yet: its preview call waits for the page.
    pub fn previewing(&self) -> bool {
        !self.handed && self.preview_action.is_some() && self.preview.is_none() && self.preview_error.is_none()
    }

    /// CM-UI2: the reason the app refuses this plan (its `refused` text), if it does.
    pub fn refused(&self) -> Option<&str> {
        self.preview.as_ref()?.get("refused")?.as_str().map(str::trim).filter(|r| !r.is_empty())
    }

    /// OS-APPROVE-REMOTE-1: what a paired phone's approval sheet shows for this prompt: the app, the agent, the title, the
    /// exact arguments and the plan, bound by their hash. A write whose plan is still asked is offered with `planPending`
    /// (Decline works; it is offered again when the plan is in).
    pub fn approval_request(&self, now: u64) -> super::pcrepo::approvals::ApprovalRequest {
        super::pcrepo::approvals::ApprovalRequest::request(super::pcrepo::approvals::KIND_ACTION, &self.rid, &self.id, &self.name, &self.agent, &self.action, &self.title, Some(self.args.clone()), self.preview.clone(), self.preview_error.clone(), self.previewing(), now, 0)
    }

    pub fn call(&self) -> ActionCall {
        match (&self.preview_action, self.previewing()) {
            (Some(p), true) => ActionCall { rid: self.rid.clone(), action: p.clone(), args: self.args.clone(), preview_of: Some(self.action.clone()) },
            _ => ActionCall { rid: self.rid.clone(), action: self.action.clone(), args: self.args.clone(), preview_of: None },
        }
    }
}

impl Armory {
    pub(super) fn action_record(&self, rid: &str) -> Option<ActionOffer> {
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

    pub(super) fn action_answer_state(&self, rid: &str, state: &str, id: Option<&str>, message: String, result: Option<Value>) -> InboxResult {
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
            preview_action: spec.preview.clone().filter(|_| spec.write),
            preview: None,
            preview_error: None,
            always_ok: super::action_rules::never_offered(spec, &req.args.clone().unwrap_or(Value::Null)).is_none(),
            target: super::action_rules::target_of(spec, &req.args.clone().unwrap_or(Value::Null)).unwrap_or_default(),
        };
        if let Err(e) = self.save_action(&offer) {
            return InboxEvent::Answered(self.action_answer_state(rid, "failed", Some(id), e.to_string(), None));
        }
        if spec.write {
            let msg = if offer.previewing() { format!("asking '{}' for the plan, then the user's approval: {}", offer.name, offer.title) } else { format!("waiting for the user's approval: {} in '{}'", offer.title, offer.name) };
            self.action_answer_state(rid, "waiting", Some(id), msg, None);
            InboxEvent::ActionOffer(offer)
        } else {
            self.action_answer_state(rid, "waiting", Some(id), format!("handed to '{}'; waiting for its answer", offer.name), None);
            InboxEvent::ActionRun(offer)
        }
    }

    /// The write actions waiting for the person (oldest first). A write whose plan is still asked is listed too: its prompt
    /// shows that the plan is coming, and Decline already works.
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

    /// OS-APPROVE-REMOTE-1: the phone request of write action `rid` while it waits for the person (offered again when its
    /// plan comes in).
    pub fn action_approval_request(&self, rid: &str, now: u64) -> Option<super::pcrepo::approvals::ApprovalRequest> {
        let o = self.action_record(rid).filter(|o| o.write && !o.handed)?;
        self.inbox_result(rid).filter(|r| r.state == "waiting")?;
        Some(o.approval_request(now))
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
        if o.previewing() {
            return Err(ArmoryError::WrongState(format!("the plan of '{rid}' is not in yet; allow it once '{}' answers it", o.name)));
        }
        if let Some(why) = o.refused() {
            return Err(ArmoryError::WrongState(format!("'{}' refuses this plan: {why}", o.name)));
        }
        o.handed = true;
        self.save_action(&o)?;
        let r = self.action_answer_state(rid, "waiting", Some(&o.id), format!("the user approved; handed to '{}', waiting for its answer", o.name), None);
        Ok((r, Some(o)))
    }

    /// The plan of `rid` never came (the app's page is not taking calls: closed, locked or stuck): the person decides on the
    /// exact arguments instead. Only a write whose plan is still asked; the record says why (the prompt shows it).
    pub fn action_plan_gave_up(&self, rid: &str, why: &str) -> Result<()> {
        let mut o = self.action_record(rid).ok_or_else(|| ArmoryError::WrongState(format!("no action request '{rid}' waits for an answer")))?;
        if o.previewing() && self.inbox_result(rid).is_some_and(|r| r.state == "waiting") {
            o.preview_error = Some(why.to_string());
            self.save_action(&o)?;
        }
        Ok(())
    }

    /// The handed calls of app `id` with no answer yet (after an OS restart the app takes them again), and the preview calls
    /// of its writes whose plan is still asked (CM-UI2).
    pub fn action_handed(&self, id: &str) -> Vec<ActionOffer> {
        let mut v: Vec<ActionOffer> = std::fs::read_dir(self.inbox_dir().join("staged"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| store::read_json::<ActionOffer>(&e.path().join(RECORD)).ok().flatten())
            .filter(|o| (o.handed || o.previewing()) && o.id == id && self.inbox_result(&o.rid).is_some_and(|r| r.state == "waiting"))
            .collect();
        v.sort_by(|a, b| a.rid.cmp(&b.rid));
        v
    }

    /// App `id`'s page answers call `rid`: `Ok(result)` = done, `Err(text)` = failed. Only the app the request named, and only
    /// for a call handed to it. CM-UI2: the answer to a preview call is the plan: it is kept for the prompt, and the request
    /// stays `waiting` for the person.
    pub fn action_done(&self, id: &str, rid: &str, outcome: std::result::Result<Value, String>) -> Result<InboxResult> {
        let mut o = self.action_record(rid).filter(|o| o.id == id && (o.handed || o.previewing())).ok_or_else(|| ArmoryError::WrongState(format!("app '{id}' has no action call '{rid}' to answer")))?;
        if self.inbox_result(rid).is_none_or(|r| r.state != "waiting") {
            return Err(ArmoryError::WrongState(format!("action call '{rid}' is already answered")));
        }
        if o.previewing() {
            let msg = match outcome {
                Ok(plan) => {
                    o.preview = Some(plan);
                    format!("'{}' answered the plan; waiting for the user's approval: {}", o.name, o.title)
                }
                Err(e) => {
                    let m = format!("'{}' could not answer the plan ({e}); waiting for the user's approval: {}", o.name, o.title);
                    o.preview_error = Some(e);
                    m
                }
            };
            self.save_action(&o)?;
            return Ok(self.action_answer_state(rid, "waiting", Some(id), msg, None));
        }
        Ok(match outcome {
            Ok(v) => self.action_answer_state(rid, "done", Some(id), format!("'{}' ran {}", o.name, o.action), Some(v)),
            Err(e) => self.action_answer_state(rid, "failed", Some(id), format!("'{}' could not run {}: {e}", o.name, o.action), None),
        })
    }
}
