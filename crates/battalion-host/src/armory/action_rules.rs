// SPDX-License-Identifier: MPL-2.0
//! ALWAYS-ALLOW-1: "Always allow" on an app-action prompt. The person's click makes a standing rule: this asking agent may
//! run this action of this app without a prompt. Rules are kept by the OS in `<home>/etc/action-rules.json`, a file only the
//! shell's own commands write (an agent can write nothing but inbox requests, an app nothing outside its own folders).
//! Settings lists the rules and removes them.
//!
//! A rule is never offered, and a stored one never matches, for an action that can sign, touch secrets, spend money, delete
//! data, make anything public or reach outside the OS folder. The OS knows no action by name, so this is read from facts it
//! holds: the action's manifest `risk` list (any entry, known or not, blocks), the action's `target` (only this PC), and, when
//! the app answered a plan, a destructive step in it. The app's permissions do not decide (ALWAYS-ALLOW-2). A matching request runs at once and is still logged.

use super::actions::ActionOffer;
use super::*;
use battalion_app_api::manifest::ActionSpec;
use battalion_app_api::Manifest;
use serde_json::Value;

/// One standing rule: this agent, this app, this action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionRule {
    pub agent: String,
    pub id: String,
    pub action: String,
    /// What Settings shows: the app's name and the action's title when the rule was made.
    pub name: String,
    pub title: String,
    /// ALWAYS-ALLOW-2: the machine the rule was made for ("" when the action names none); a request for another never matches.
    #[serde(default)]
    pub target: String,
    /// When the person made it (ms since the epoch).
    pub at: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct RuleFile {
    #[serde(default)]
    rules: Vec<ActionRule>,
}

/// Why a standing rule is never offered for this action of this app (`None` = it may be offered).
pub fn never_offered(spec: &ActionSpec, args: &Value) -> Option<String> {
    if !spec.write {
        return Some("a read runs without asking".into());
    }
    if let Some(r) = spec.risk.first() {
        return Some(format!("the app marks this action as touching: {r}"));
    }
    if let Some(t) = &spec.target {
        if target_of(spec, args).is_none() {
            return Some(format!("it does not name this PC in '{}'", t.arg));
        }
    }
    None
}

/// The machine a request names when it is this PC (one of the manifest's `local` values); `None` for any other machine, an
/// action that names none, or a value that is not a string. An action with no `target` in its manifest has no machine: `Some("")`.
pub fn target_of(spec: &ActionSpec, args: &Value) -> Option<String> {
    let Some(t) = &spec.target else { return Some(String::new()) };
    args.get(&t.arg).and_then(Value::as_str).filter(|v| t.local.iter().any(|l| l == v)).map(str::to_string)
}

/// The plan the app answered has a step that loses or overwrites data (a rule never covers it).
fn plan_destructive(plan: &Value) -> bool {
    plan.get("changes").and_then(Value::as_array).is_some_and(|c| c.iter().any(|x| x.get("destructive").and_then(Value::as_bool) == Some(true)))
}

impl Armory {
    fn rules_file(&self) -> PathBuf {
        self.paths.etc().join("action-rules.json")
    }

    /// The standing rules, oldest first.
    pub fn action_rules(&self) -> Vec<ActionRule> {
        store::read_json::<RuleFile>(&self.rules_file()).ok().flatten().unwrap_or_default().rules
    }

    /// Make a rule from the prompt of write action `rid` (the person's "Always allow"). Refused when the action is on the
    /// never list, whatever the window sent. The caller then answers the prompt with Allow.
    pub fn action_rule_add(&self, rid: &str, now: u64) -> Result<ActionRule> {
        let o = self.action_record(rid).filter(|o| o.write && !o.handed).ok_or_else(|| ArmoryError::WrongState(format!("no action request '{rid}' waits for an answer")))?;
        if !o.always_ok || o.preview.as_ref().is_some_and(plan_destructive) {
            return Err(ArmoryError::WrongState(format!("'Always allow' is not offered for {} in '{}'", o.title, o.name)));
        }
        let rule = ActionRule { agent: o.agent.clone(), id: o.id.clone(), action: o.action.clone(), name: o.name.clone(), title: o.title.clone(), target: o.target.clone(), at: now };
        let mut f = store::read_json::<RuleFile>(&self.rules_file()).ok().flatten().unwrap_or_default();
        if !f.rules.iter().any(|r| r.agent == rule.agent && r.id == rule.id && r.action == rule.action && r.target == rule.target) {
            f.rules.push(rule.clone());
            std::fs::create_dir_all(self.paths.etc())?;
            store::write_json(&self.rules_file(), &f)?;
        }
        Ok(rule)
    }

    /// Settings' Remove: the rule for this agent, app and action (the next request asks the person again).
    pub fn action_rule_remove(&self, agent: &str, id: &str, action: &str) -> Result<bool> {
        let mut f = store::read_json::<RuleFile>(&self.rules_file()).ok().flatten().unwrap_or_default();
        let before = f.rules.len();
        f.rules.retain(|r| !(r.agent == agent && r.id == id && r.action == action));
        if f.rules.len() != before {
            store::write_json(&self.rules_file(), &f)?;
        }
        Ok(f.rules.len() != before)
    }

    /// Request `rid` is a write that waits for the person and a standing rule covers it (same agent, app and action; the
    /// action still offered; no destructive plan; the app does not refuse the plan): run it now, as if the person had
    /// pressed Allow. Waits for the plan when the app answers one. Returns the call to deliver; the request's answer line
    /// says it ran by rule, which is the log of it.
    pub fn action_auto_allow(&self, rid: &str) -> Option<ActionOffer> {
        let o = self.action_record(rid).filter(|o| o.write && !o.handed && o.always_ok)?;
        if o.previewing() || o.preview_error.is_some() || o.refused().is_some() || o.preview.as_ref().is_some_and(plan_destructive) {
            return None;
        }
        self.action_rules().iter().find(|r| r.agent == o.agent && r.id == o.id && r.action == o.action && r.target == o.target)?;
        let (_, handed) = self.action_answer(rid, true).ok()?;
        let handed = handed?;
        self.action_answer_state(rid, "waiting", Some(&handed.id), format!("allowed by the always-allow rule for {} in '{}'; handed to '{}', waiting for its answer", handed.title, handed.name, handed.name), None);
        Some(handed)
    }
}
