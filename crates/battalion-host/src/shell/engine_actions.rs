// SPDX-License-Identifier: MPL-2.0
//! ENGINE-ACTIONS-1: app actions answered by the app's engine, not its window. An app whose manifest names `actionCall` has its
//! action calls (the plan preview read, a read, and a write after the person's Allow) handed by the OS straight to its process
//! part: `POST <actionCall> {rid, action, args, previewOf?}` with the app's per-start token -> `{ok, value}` | `{ok: false,
//! error}`. The OS starts the engine when it is stopped. No page is needed: a headless server answers, and a desktop does not
//! depend on a hidden page. The approval rules are untouched: [`Armory::action_request`] stages a write for the person and
//! [`Armory::action_answer`] hands it to the app only after Allow; this only changes WHO the handed call goes to.
//!
//! [`ShellApi::action_inbox_tick`] is the whole of what a host with no window runs for actions: read the inbox's action
//! requests, stage them (the prompt events a client shows, the phones' approval), and deliver what is handed. The desktop's
//! own inbox poll routes its action requests through [`ShellApi::action_asked`] too, so there is one path.
//!
//! [`Armory::action_request`]: crate::armory::Armory::action_request
//! [`Armory::action_answer`]: crate::armory::Armory::action_answer

use super::{events, ShellApi};
use crate::armory::{InboxEvent, InboxRequest, InboxResult};
use serde_json::{json, Value};

pub(super) fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// What an engine's answer to one call means: `Ok(value)` = done, `Err(text)` = failed (its own words).
fn outcome_of(code: u16, text: &str) -> Result<Value, String> {
    let v: Value = serde_json::from_str(text).map_err(|_| format!("the app's engine answered {code} without a result"))?;
    if v.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(v.get("value").cloned().unwrap_or(Value::Null));
    }
    Err(v.get("error").and_then(Value::as_str).unwrap_or("the app's engine refused the call").to_string())
}

impl ShellApi {
    /// The engine path of app `id`'s actions (`actionCall`), when the installed app has one.
    pub fn action_engine_path(&self, id: &str) -> Option<String> {
        super::manifest::manifest_of(&self.core.paths, id).ok()?.action_call
    }

    /// An `action` request of the inbox: the installed manifest (and icon) of the app it names, then the decision of the
    /// Armory (a write is staged for the person, a read is handed at once, a bad request is refused). The prompt events go
    /// to the person's clients, the phones are offered the approval, and what is handed (a read, a plan preview) is delivered.
    pub fn action_asked(&self, req: InboxRequest) {
        let armory = &self.core.armory;
        let id = req.id.clone().unwrap_or_default();
        let manifest = if super::access::app_label(&id).is_ok() { super::manifest::manifest_of(&self.core.paths, &id) } else { Err(format!("'{id}' is not an app id")) };
        let icon = armory.installed().ok().and_then(|l| l.into_iter().find(|x| x.id == id)).and_then(|x| x.icon);
        let ev = armory.action_request(&req, manifest, icon);
        self.approval_offered(ev.approval_request(now_ms()));
        self.action_event(ev);
    }

    /// What one action event of the inbox asks of the host.
    pub fn action_event(&self, ev: InboxEvent) {
        let uid = self.core.principal().uid;
        match ev {
            InboxEvent::ActionOffer(o) => {
                // ALWAYS-ALLOW-1: a standing rule covers it: it runs at once, no prompt, and the audit logs it.
                if self.auto_allow(uid.as_str(), &o.rid) {
                    return;
                }
                self.bring_to_front_for(uid.as_str());
                self.emit_user(uid.as_str(), events::ACTION_REQUEST, json!({"rid": o.rid, "id": o.id}));
                // CM-UI2: the app answers the plan first (its preview read); the prompt shows it when it is in.
                if o.previewing() {
                    self.deliver_action(uid.as_str(), &o.id);
                }
            }
            InboxEvent::ActionRun(o) => self.deliver_action(uid.as_str(), &o.id),
            _ => {}
        }
    }

    /// ALWAYS-ALLOW-1: run write request `rid` by a standing rule (`true` = it ran, so no prompt is shown). The phones' copy of
    /// the request is closed and the PC audit says which rule answered.
    fn auto_allow(&self, uid: &str, rid: &str) -> bool {
        let Some(o) = self.core.armory.action_auto_allow(rid) else { return false };
        self.approval_answered_here(rid.to_string(), o.id.clone(), true, "handed by an always-allow rule".to_string());
        self.deliver_action(uid, &o.id);
        true
    }

    /// A host with no window: read the action requests of the inbox once and stage them. The other requests (a personal app,
    /// a developer op) stay unanswered for a host that can show the person their prompt.
    pub fn action_inbox_tick(&self) {
        for ev in self.core.armory.process_action_inbox() {
            if let InboxEvent::ActionAsked(req) = ev {
                self.action_asked(req);
            }
        }
    }

    /// Run every call handed to app `id` (and the preview calls of its writes) on its engine, on a thread of its own (the
    /// engine may start, and a change may take minutes). A call is sent once: one already on its way is left to its thread.
    pub(super) fn run_actions_on_engine(&self, uid: &str, id: &str, path: String) {
        let Some(me) = self.me.upgrade() else { return };
        let (uid, id) = (uid.to_string(), id.to_string());
        std::thread::spawn(move || {
            for call in me.core.armory.action_handed(&id) {
                let rid = call.rid.clone();
                if !me.engine_calls.lock().unwrap_or_else(|p| p.into_inner()).insert(rid.clone()) {
                    continue;
                }
                let outcome = me.engine_call(&uid, &id, &path, &call.call());
                me.engine_calls.lock().unwrap_or_else(|p| p.into_inner()).remove(&rid);
                let _ = me.action_answered(&uid, &id, &rid, outcome);
            }
        });
    }

    /// One call to the engine of app `id`: its answer, or why it could not answer (the engine could not start, it timed out).
    fn engine_call(&self, uid: &str, id: &str, path: &str, call: &crate::armory::ActionCall) -> Result<Value, String> {
        let user = crate::UserId::new(uid).map_err(|e| e.to_string())?;
        let body = json!({"rid": call.rid, "action": call.action, "args": call.args, "previewOf": call.preview_of}).to_string();
        let timeout = self.core.armory.settings().action_engine_timeout_ms;
        let (code, text) = self.core.sups.for_user(&user).peer_call(id, path, &body, timeout).map_err(|e| format!("'{id}' could not answer: {e}"))?;
        outcome_of(code, &text)
    }

    /// App `id` answered call `rid` (its page through `os_app_action_done`, or its engine): the agent reads it. A plan
    /// (the answer to a preview) keeps the request waiting for the person, and the clients and phones are told.
    pub(super) fn action_answered(&self, uid: &str, id: &str, rid: &str, outcome: Result<Value, String>) -> Result<InboxResult, crate::armory::ArmoryError> {
        let r = self.core.armory.action_done(id, rid, outcome)?;
        if r.state == "waiting" && self.auto_allow(uid, rid) {
            // ALWAYS-ALLOW-1: the plan came in clean and a standing rule covers it: it was handed on, no prompt.
        } else if r.state == "waiting" {
            // OS-APPROVE-REMOTE-1: the plan is in: the phones get the request again with it (a new hash; Allow now works there).
            self.approval_offered(self.core.armory.action_approval_request(rid, now_ms()));
            self.emit_user(uid, events::ACTION_REQUEST, json!({"rid": rid, "id": id}));
        }
        Ok(r)
    }
}

/// An action call that is on its way to an engine, by `rid`.
pub(super) type EngineCalls = std::sync::Mutex<std::collections::HashSet<String>>;
