// SPDX-License-Identifier: MPL-2.0
//! PERSONAL-APPS-1: an agent hands the OS an app it built; the OS installs it only when the person says yes.
//! Also the developer inbox: in a developer build (cargo feature `dev`), headless install, update, rollback and
//! uninstall of the dev copy, for agents testing an app.
//!
//! ```text
//! <home>/inbox/<rid>.json          a request, written by an agent (bos-app, or an agent tool that writes the same file):
//!                                  {"schema":1,"op":"personal","folder":"<built app>","agent":"<who made it>"}
//!                                  dev builds only: {"op":"install"|"update","folder"} {"op":"rollback"|"uninstall"|"open","id"}
//! <home>/inbox/<rid>.result.json   the OS's answer: {"state":"waiting"|"approved"|"declined"|"refused"|"failed"|"done", ...}
//! <home>/inbox/staged/<rid>/       the OS's snapshot of a personal app: app/ (version stamped), package.bosapp, offer.json
//! <home>/apps/<id>/personal.json   {"agent","repo","requestId"}: the app is a personal app
//! ```
//!
//! The flow of a personal app: the OS reads the request, takes a snapshot of the folder (the same package, manifest and
//! pages-only checks as any install), stamps a version above what it already has, and shows the person a prompt (name,
//! the agent, the permissions the manifest asks for, Install / Decline). Only [`Armory::personal_answer`] with
//! `approve` installs, and only the shell's own window calls it. Approve: the OS signs the snapshot with this device's
//! key ([`super::devicekey`], the key never leaves the OS), publishes it into the local repo "My apps" and installs it
//! from there like any catalog app (the key is pinned; permissions are enforced as for every app). A later request
//! for the same app id is offered as an update; rollback is the Armory's.
//!
//! Never replaced: an app with the same id that is installed and is not a personal app, or that a remote catalog lists.
//! Such a request is refused at once (no prompt): give the app another id.
//!
//! What a request can never do: install. Nothing in it is read as an answer (an `approved` field is ignored), and the
//! dev ops are refused by a build without the `dev` feature. A process running as the same user can still write
//! files; the guarantee is that the OS itself installs from a request only on the person's click.

use super::*;
use super::folder::KeyRule;
use battalion_app_api::Manifest;

/// The ops a request may name. `personal` waits for the person; the rest run in a developer build only.
pub const PERSONAL_OP: &str = "personal";
pub const DEV_OPS: &[&str] = &["install", "update", "rollback", "uninstall", "open"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct InboxRequest {
    #[serde(default)]
    pub schema: u32,
    /// The file name without `.json` (set by the reader, not the writer).
    #[serde(skip)]
    pub rid: String,
    pub op: String,
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    /// uninstall: also delete the app's default state folders.
    #[serde(default)]
    pub purge_state: bool,
    /// CAL-AGENT-1 (`op: "action"`): the app is `id`, the action's name, and its arguments (any JSON the app's action takes).
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub args: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxResult {
    pub schema: u32,
    pub rid: String,
    /// waiting (a personal app is shown to the person) | approved | declined | refused | failed | done (a dev op)
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub message: String,
    /// CAL-AGENT-1: what an app action answered (`done`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
}

/// What the approval prompt shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonalOffer {
    pub rid: String,
    pub id: String,
    pub name: String,
    /// The version the OS will install (stamped above what it has).
    pub version: String,
    /// The version the agent's app.json named.
    pub built_version: String,
    pub agent: String,
    /// The manifest's permissions, exactly as the app asks for them.
    pub permissions: Vec<String>,
    /// `new` or `update`.
    pub kind: String,
    /// The installed version an update replaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// An update from another agent than the one that made the installed app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub sha256: String,
    /// REMOTE-APPROVE-1: an update: the installed version's permissions (the phone is shown only the difference).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_permissions: Option<Vec<String>>,
    /// OS-ENV-1: the variables the app exports to every terminal and process (`exports.env`: name -> path in its data folder).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env_exports: std::collections::BTreeMap<String, String>,
    /// COLL-SYNC-2: the titles of the collections the app declares ("Uses: <title>").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uses: Vec<String>,
}

impl PersonalOffer {
    /// REMOTE-APPROVE-1: what a paired phone's approval sheet shows for this prompt.
    pub fn approval_request(&self, now: u64) -> super::pcrepo::approvals::ApprovalRequest {
        let before = if self.kind == "update" { Some(self.previous_permissions.clone().unwrap_or_default()) } else { None };
        let mut req = super::pcrepo::approvals::ApprovalRequest::of(&self.rid, &self.id, &self.name, &self.agent, &self.version, self.from.as_deref(), &self.permissions, before.as_deref(), &self.sha256, now);
        req.uses = self.uses.clone(); // COLL-SYNC-2: the phone's sheet says it too
        req
    }
}

/// `apps/<id>/personal.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonalApp {
    pub agent: String,
    pub repo: String,
    pub request_id: String,
}

/// What [`Armory::process_inbox`] leaves to the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboxEvent {
    /// A personal app waits for the person: show the prompt.
    Offer(PersonalOffer),
    /// A request was answered without the person (refused, failed, or a dev op done).
    Answered(InboxResult),
    /// Dev build: show app `id` (the shell opens it); finish with [`Armory::inbox_finish`].
    Open { rid: String, id: String },
    /// CAL-AGENT-1: an app action was asked; the caller reads the app's manifest and calls [`Armory::action_request`].
    ActionAsked(InboxRequest),
    /// CAL-AGENT-1: a write action waits for the person: show its prompt.
    ActionOffer(super::actions::ActionOffer),
    /// CAL-AGENT-1: an action may run (a read, or an approved write): open the app and hand it the call.
    ActionRun(super::actions::ActionOffer),
    /// KEYS-UI-1: a release job asks for a signature: show it on the Signing keys page.
    SignOffer(super::signreq::SignOffer),
}

impl InboxEvent {
    /// OS-APPROVE-REMOTE-1: the ONE place that says which inbox events ask the person for an approval. The host offers what
    /// this returns to the paired phones (the same queue, signing, expiry and audit for every kind). The match names every
    /// variant on purpose: a new event kind does not compile until its author decides whether it is an approval.
    pub fn approval_request(&self, now: u64) -> Option<super::pcrepo::approvals::ApprovalRequest> {
        match self {
            InboxEvent::Offer(o) => Some(o.approval_request(now)),
            InboxEvent::ActionOffer(o) => Some(o.approval_request(now)),
            // KEYS-UI-1: Allow needs the keystore passphrase, which a phone's answer cannot carry and which never leaves the PC.
            InboxEvent::SignOffer(_) => None,
            InboxEvent::Answered(_) | InboxEvent::Open { .. } | InboxEvent::ActionAsked(_) | InboxEvent::ActionRun(_) => None,
        }
    }
}

pub fn valid_rid(rid: &str) -> bool {
    !rid.is_empty() && rid.len() <= 64 && rid.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') && !rid.starts_with('-')
}

fn parse_ver(v: &str) -> Option<(u64, u64, u64)> {
    let core = v.trim().split(['-', '+']).next()?;
    let mut it = core.split('.').map(|p| p.parse::<u64>().ok());
    Some((it.next()??, it.next().unwrap_or(Some(0))?, it.next().unwrap_or(Some(0))?))
}

/// The manifest's version, unless something already holds it or a newer one; then one patch above the newest.
pub fn next_version(manifest: &str, taken: &[String]) -> Option<String> {
    let m = parse_ver(manifest)?;
    Some(match taken.iter().filter_map(|v| parse_ver(v)).max() {
        Some(top) if top >= m => format!("{}.{}.{}", top.0, top.1, top.2 + 1),
        _ => format!("{}.{}.{}", m.0, m.1, m.2),
    })
}

/// REF-WR-2: the app-request inbox under the OS root (shared with `bos-app`, which writes into it).
pub fn inbox_dir(paths: &Paths) -> PathBuf {
    paths.inbox_dir()
}

/// REF-WR-2: where the answer to request `rid` is written.
pub fn result_path(paths: &Paths, rid: &str) -> PathBuf {
    inbox_dir(paths).join(format!("{rid}.result.json"))
}

impl Armory {
    pub fn inbox_dir(&self) -> PathBuf {
        inbox_dir(&self.paths)
    }
    pub(super) fn staged_dir(&self, rid: &str) -> PathBuf {
        self.inbox_dir().join("staged").join(rid)
    }
    fn result_path(&self, rid: &str) -> PathBuf {
        result_path(&self.paths, rid)
    }

    /// The answer to request `rid`, when there is one.
    pub fn inbox_result(&self, rid: &str) -> Option<InboxResult> {
        if !valid_rid(rid) {
            return None;
        }
        store::read_json(&self.result_path(rid)).ok().flatten()
    }

    /// Write the answer to `rid`; a final answer also removes the request and its snapshot.
    pub fn inbox_finish(&self, r: &InboxResult) -> Result<()> {
        std::fs::create_dir_all(self.inbox_dir())?;
        store::write_json(&self.result_path(&r.rid), r)?;
        if r.state != "waiting" {
            let _ = std::fs::remove_file(self.inbox_dir().join(format!("{}.json", r.rid)));
            let _ = remove_tree(&self.staged_dir(&r.rid));
        }
        Ok(())
    }

    fn answer(&self, rid: &str, state: &str, id: Option<&str>, version: Option<&str>, from: Option<String>, message: String) -> InboxResult {
        let r = InboxResult { schema: 1, rid: rid.into(), state: state.into(), id: id.map(str::to_string), version: version.map(str::to_string), from, message, result: None };
        let _ = self.inbox_finish(&r);
        r
    }

    /// OS-INBOX-1: once the home is per-person (`users/<uid>/`), the OS reads `users/<uid>/inbox/`, but an agent's tool (and any
    /// older writer) still writes `<home>/inbox/<rid>.json` and waits for `<home>/inbox/<rid>.result.json`: nobody read those
    /// requests. Each read hands a fresh request over to the person's inbox (once) and copies the answer back beside it.
    fn bridge_legacy_inbox(&self) {
        let (legacy, user) = (self.paths.root().join("inbox"), self.inbox_dir());
        if legacy == user || self.settings.legacy_inbox_max_age_ms == 0 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(&legacy) else { return };
        let max_age = std::time::Duration::from_millis(self.settings.legacy_inbox_max_age_ms);
        for e in rd.flatten() {
            let p = e.path();
            let Some(name) = p.file_name().and_then(|n| n.to_str()).map(str::to_string) else { continue };
            let Some(rid) = name.strip_suffix(".json").filter(|r| !r.ends_with(".result") && valid_rid(r)).map(str::to_string) else { continue };
            if !p.is_file() {
                continue;
            }
            let (mine, answer) = (user.join(&name), user.join(format!("{rid}.result.json")));
            if !mine.exists() && !answer.exists() {
                let fresh = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|a| a <= max_age);
                if fresh && std::fs::create_dir_all(&user).is_ok() {
                    let _ = std::fs::copy(&p, &mine);
                }
            }
            if let Ok(res) = std::fs::read(&answer) {
                let back = legacy.join(format!("{rid}.result.json"));
                if std::fs::read(&back).ok().as_deref() != Some(res.as_slice()) {
                    let _ = store::write_atomic(&back, &res);
                }
            }
        }
    }

    /// The requests with no answer yet (oldest first). A file that is not a request is answered `refused`.
    fn unanswered(&self) -> Vec<std::result::Result<InboxRequest, (String, String)>> {
        let mut files: Vec<(std::time::SystemTime, String, PathBuf)> = std::fs::read_dir(self.inbox_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                let name = p.file_name()?.to_str()?.to_string();
                let rid = name.strip_suffix(".json").filter(|r| !r.ends_with(".result"))?.to_string();
                let t = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
                p.is_file().then_some((t, rid, p))
            })
            .collect();
        files.sort();
        let mut out = Vec::new();
        for (_, rid, p) in files {
            if !valid_rid(&rid) {
                let _ = std::fs::remove_file(&p);
                continue;
            }
            if self.result_path(&rid).is_file() {
                continue;
            }
            let read = std::fs::read(&p).map_err(|e| e.to_string()).and_then(|b| {
                if b.len() as u64 > self.settings.max_request_bytes {
                    return Err(format!("the request is larger than {} bytes", self.settings.max_request_bytes));
                }
                serde_json::from_slice::<InboxRequest>(&b).map_err(|e| format!("the request is not valid: {e}"))
            });
            out.push(read.map(|r| InboxRequest { rid: rid.clone(), ..r }).map_err(|e| (rid, e)));
        }
        out
    }

    /// ENGINE-ACTIONS-1: the app action requests only (what a host with no window answers by itself): each is handed back as
    /// [`InboxEvent::ActionAsked`]; every other request stays unanswered for a host that shows the person its prompt.
    pub fn process_action_inbox(&self) -> Vec<InboxEvent> {
        let mut out = Vec::new();
        for req in self.unanswered() {
            if let Ok(r) = req {
                if r.op == super::actions::ACTION_OP {
                    out.push(InboxEvent::ActionAsked(r));
                }
            }
        }
        out
    }

    /// Read every unanswered request once: stage personal apps for the prompt, run dev ops (developer builds only),
    /// refuse the rest. The OS calls this on a timer (`armory.inboxPollMs`).
    pub fn process_inbox(&self) -> Vec<InboxEvent> {
        self.bridge_legacy_inbox();
        let mut out = Vec::new();
        for req in self.unanswered() {
            let req = match req {
                Ok(r) => r,
                Err((rid, why)) => {
                    out.push(InboxEvent::Answered(self.answer(&rid, "refused", None, None, None, why)));
                    continue;
                }
            };
            let rid = req.rid.clone();
            if req.op == PERSONAL_OP {
                match self.personal_offer(&req) {
                    Ok(o) => out.push(InboxEvent::Offer(o)),
                    Err(e) => {
                        let state = if matches!(e, ArmoryError::WrongState(_) | ArmoryError::AlreadyInstalled(_)) { "refused" } else { "failed" };
                        out.push(InboxEvent::Answered(self.answer(&rid, state, req.id.as_deref(), None, None, e.to_string())));
                    }
                }
                continue;
            }
            if req.op == super::signreq::SIGN_OP {
                out.push(match self.sign_offer(&req) {
                    Ok(o) => InboxEvent::SignOffer(o),
                    Err(e) => InboxEvent::Answered(self.answer(&rid, "refused", None, None, None, e.to_string())),
                });
                continue;
            }
            if req.op == super::actions::ACTION_OP {
                out.push(InboxEvent::ActionAsked(req));
                continue;
            }
            if !DEV_OPS.contains(&req.op.as_str()) {
                out.push(InboxEvent::Answered(self.answer(&rid, "refused", None, None, None, format!("unknown op '{}'", req.op))));
                continue;
            }
            if !crate::dev::ENABLED {
                out.push(InboxEvent::Answered(self.answer(&rid, "refused", None, None, None, format!("'{}' runs only in a developer build of BattalionOS (scripts/bos-dev.ps1); this OS installs an agent's app only as a personal app, after the person approves", req.op))));
                continue;
            }
            match self.dev_op(&req) {
                Ok(Some(ev)) => out.push(ev),
                Ok(None) => {}
                Err(e) => out.push(InboxEvent::Answered(self.answer(&rid, "failed", req.id.as_deref(), None, None, e.to_string()))),
            }
        }
        out
    }

    /// A developer op on this dev copy. The caller checked the build.
    fn dev_op(&self, req: &InboxRequest) -> Result<Option<InboxEvent>> {
        let rid = req.rid.as_str();
        let need_id = || req.id.clone().filter(|i| !i.trim().is_empty()).ok_or_else(|| ArmoryError::Io(format!("'{}' needs an app id", req.op)));
        let done = |id: &str, version: Option<&str>, from: Option<String>, msg: String| Some(InboxEvent::Answered(self.answer(rid, "done", Some(id), version, from, msg)));
        match req.op.as_str() {
            "install" | "update" => {
                let folder = req.folder.clone().ok_or_else(|| ArmoryError::Io(format!("'{}' needs a folder", req.op)))?;
                let opts = FolderOptions { allow_unsigned: true, replace_catalog: false };
                let r = self.install_from_path(Path::new(&folder), &opts)?;
                let msg = match &r.from {
                    Some(f) if *f != r.version => format!("updated {} {f} -> {}", r.id, r.version),
                    Some(_) => format!("reinstalled {} {}", r.id, r.version),
                    None => format!("installed {} {}", r.id, r.version),
                };
                Ok(done(&r.id, Some(&r.version), r.from.clone(), msg))
            }
            "rollback" => {
                let id = need_id()?;
                let u = self.rollback(&id)?;
                Ok(done(&id, Some(&u.to), Some(u.from.clone()), format!("rolled {id} back {} -> {}", u.from, u.to)))
            }
            "uninstall" => {
                let id = need_id()?;
                self.remove(&id, &RemoveOptions { purge_state: req.purge_state })?;
                Ok(done(&id, None, None, format!("removed {id}")))
            }
            "open" => {
                let id = need_id()?;
                if self.load_current(&id)?.is_none() && crate::dev::load(&self.paths, &id).is_none() {
                    return Err(ArmoryError::NotInstalled(id));
                }
                Ok(Some(InboxEvent::Open { rid: rid.into(), id }))
            }
            _ => unreachable!(),
        }
    }

    /// The personal app marker of an installed app.
    pub fn personal_app(&self, id: &str) -> Option<PersonalApp> {
        store::read_json(&self.paths.app_dir(id).ok()?.join(super::remove::PERSONAL_MARKER)).ok().flatten()
    }

    /// The prompts waiting for the person (the snapshots staged and not answered).
    pub fn personal_pending(&self) -> Vec<PersonalOffer> {
        let mut v: Vec<PersonalOffer> = std::fs::read_dir(self.inbox_dir().join("staged"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| store::read_json::<PersonalOffer>(&e.path().join("offer.json")).ok().flatten())
            .filter(|o| self.inbox_result(&o.rid).is_some_and(|r| r.state == "waiting"))
            .collect();
        v.sort_by(|a, b| a.rid.cmp(&b.rid));
        v
    }

    /// The local repo personal apps are published into (made when missing).
    fn personal_repo(&self) -> Result<LocalRepo> {
        match self.local_repos().into_iter().find(|r| r.name.eq_ignore_ascii_case(localrepo::DEFAULT_REPO)) {
            Some(r) => Ok(r),
            None => self.add_local_repo(localrepo::DEFAULT_REPO),
        }
    }

    /// Versions of `id` the personal repo already holds (any channel).
    fn repo_versions(&self, repo: &Path, id: &str) -> Vec<String> {
        std::fs::read_dir(repo.join("apps").join(id))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(e.path()).ok()?).ok()?.get("version")?.as_str().map(str::to_string))
            .collect()
    }

    /// Why a personal app with this id may not go in, if it may not.
    fn personal_blocked(&self, id: &str) -> Result<Option<String>> {
        if self.load_current(id)?.is_some() && self.personal_app(id).is_none() {
            return Ok(Some(format!("an app with the id '{id}' is already installed and is not a personal app; a personal app never replaces it. Give the app another id")));
        }
        if let Ok(l) = self.catalog() {
            if l.apps.iter().any(|e| e.app.id == id && !e.from_local_repo) {
                return Ok(Some(format!("the Armory catalog ({}) already has an app with the id '{id}'; a personal app never replaces a catalog app. Give the app another id", l.apps.iter().find(|e| e.app.id == id).map(|e| e.source.clone()).unwrap_or_default())));
            }
        }
        Ok(None)
    }

    /// Stage the snapshot of a personal app and say what the prompt shows. Writes the `waiting` answer.
    pub fn personal_offer(&self, req: &InboxRequest) -> Result<PersonalOffer> {
        let agent = req.agent.as_deref().map(str::trim).filter(|a| !a.is_empty() && a.len() <= 80 && !a.chars().any(char::is_control)).ok_or_else(|| ArmoryError::WrongState("a personal app request names the agent that made it (\"agent\", 1 to 80 characters)".into()))?;
        let folder = req.folder.as_deref().filter(|f| !f.trim().is_empty()).ok_or_else(|| ArmoryError::WrongState("a personal app request names the folder of the built app (\"folder\")".into()))?;
        let staged = self.staged_dir(&req.rid);
        let _ = remove_tree(&staged);
        std::fs::create_dir_all(&staged)?;
        let r = self.stage_personal(req, agent, Path::new(folder), &staged);
        if r.is_err() {
            let _ = remove_tree(&staged);
        }
        r
    }

    fn stage_personal(&self, req: &InboxRequest, agent: &str, folder: &Path, staged: &Path) -> Result<PersonalOffer> {
        let picked = self.pick_to(folder, &staged.join("source.zip"))?;
        let app = staged.join("app");
        // A signature that is there must hold; with no key beside it, it is skipped: the OS signs again with its own key.
        // Checked as built (contract, process library, minOs), so a bad manifest is named as the agent wrote it.
        let checked = self.check_picked(&picked, KeyRule::Optional, &app);
        if picked.zipped {
            let _ = std::fs::remove_file(&picked.package);
        }
        checked?;
        let text = std::fs::read_to_string(app.join("app.json")).map_err(|e| ArmoryError::Manifest(format!("app.json: {e}")))?;
        let mut raw: serde_json::Value = serde_json::from_str(&text).map_err(|e| ArmoryError::Manifest(e.to_string()))?;
        let id = raw.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let built = raw.get("version").and_then(|x| x.as_str()).unwrap_or("").to_string();
        if let Some(why) = self.personal_blocked(&id)? {
            return Err(ArmoryError::WrongState(why));
        }
        let repo = self.personal_repo()?;
        let mut taken = self.repo_versions(&repo.dir, &id);
        let cur = self.load_current(&id)?;
        if let Some(c) = &cur {
            taken.push(c.version.clone());
            taken.extend(c.previous.clone());
        }
        let version = next_version(&built, &taken).ok_or_else(|| ArmoryError::Manifest(format!("version '{built}' is not x.y.z")))?;
        raw["version"] = version.clone().into();
        store::write_atomic(&app.join("app.json"), (serde_json::to_string_pretty(&raw).unwrap() + "\n").as_bytes())?;
        let m: Manifest = self.check_manifest(&app, &id, &version)?;
        if self.settings.pages_only {
            package::pages_only_check(&app, &m)?;
        }
        let pkg = staged.join("package.bosapp");
        self.zip_folder(&app, &pkg)?;
        let sha = sha256_hex(&std::fs::read(&pkg)?);
        let previous_agent = self.personal_app(&id).map(|p| p.agent).filter(|a| a != agent);
        let icon = m.icon.as_deref().and_then(|i| info::icon_data_url(&app, i));
        let previous_permissions = match &cur {
            Some(c) => self.paths.content_dir(&id, &c.version).ok().and_then(|d| std::fs::read_to_string(d.join("app.json")).ok()).and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).map(|v| v.get("permissions").and_then(|p| serde_json::from_value::<Vec<String>>(p.clone()).ok()).unwrap_or_default()),
            None => None,
        };
        let offer = PersonalOffer {
            rid: req.rid.clone(),
            id: id.clone(),
            name: m.name.clone(),
            version: version.clone(),
            built_version: built,
            agent: agent.to_string(),
            permissions: m.permissions.clone(),
            kind: if cur.is_some() { "update" } else { "new" }.into(),
            from: cur.map(|c| c.version),
            previous_agent,
            summary: raw.get("summary").and_then(|s| s.as_str()).map(str::to_string),
            icon,
            sha256: sha,
            previous_permissions,
            env_exports: m.exports.env.clone(),
            uses: m.collections.values().map(|c| c.title.clone()).collect(),
        };
        store::write_json(&staged.join("offer.json"), &offer)?;
        let what = if offer.kind == "update" { "update" } else { "install" };
        self.inbox_finish(&InboxResult { schema: 1, rid: req.rid.clone(), state: "waiting".into(), id: Some(id), version: Some(version), from: offer.from.clone(), message: format!("waiting for the user's approval to {what} '{}'", offer.name), result: None })?;
        Ok(offer)
    }

    /// The person's answer to the prompt of request `rid`. Only `approve` installs. The shell's own window is the only
    /// caller (its Install / Decline buttons).
    pub fn personal_answer(&self, rid: &str, approve: bool) -> Result<InboxResult> {
        if !valid_rid(rid) {
            return Err(ArmoryError::WrongState(format!("no personal app request '{rid}'")));
        }
        let staged = self.staged_dir(rid);
        let offer: PersonalOffer = store::read_json(&staged.join("offer.json"))?.ok_or_else(|| ArmoryError::WrongState(format!("no personal app request '{rid}' is waiting")))?;
        if self.inbox_result(rid).is_some_and(|r| r.state != "waiting") {
            return Err(ArmoryError::WrongState(format!("request '{rid}' was answered already")));
        }
        let id = offer.id.clone();
        if !approve {
            return Ok(self.answer(rid, "declined", Some(&id), None, None, format!("the user declined '{}'; nothing was installed", offer.name)));
        }
        match self.personal_install(&offer, &staged) {
            Ok((version, from)) => {
                let msg = match &from {
                    Some(f) => format!("the user approved; '{}' updated {f} -> {version}", offer.name),
                    None => format!("the user approved; '{}' {version} is installed", offer.name),
                };
                Ok(self.answer(rid, "approved", Some(&id), Some(&version), from, msg))
            }
            Err(e) => {
                let r = self.answer(rid, "failed", Some(&id), None, None, format!("approved, but the install failed: {e}"));
                let _ = r;
                Err(e)
            }
        }
    }

    fn personal_install(&self, offer: &PersonalOffer, staged: &Path) -> Result<(String, Option<String>)> {
        let id = offer.id.as_str();
        let pkg = staged.join("package.bosapp");
        let data = std::fs::read(&pkg)?;
        if sha256_hex(&data) != offer.sha256 {
            return Err(ArmoryError::ShaMismatch);
        }
        if let Some(why) = self.personal_blocked(id)? {
            return Err(ArmoryError::WrongState(why));
        }
        let key = devicekey::DeviceKey::load_or_create(&self.paths)?;
        let repo = self.personal_repo()?;
        let plat = crate::supervisor::platform_key();
        let app_dir = repo.dir.join("apps").join(id);
        std::fs::create_dir_all(&app_dir)?;
        let name = format!("{id}-{}-{plat}.bosapp", offer.version);
        let dest = app_dir.join(&name);
        store::write_atomic(&dest, &data)?;
        let sig = key.sign(&data, &format!("file:{name}"));
        store::write_atomic(&app_dir.join(format!("{name}.minisig")), sig.as_bytes())?;
        let manifest: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(staged.join("app").join("app.json"))?).map_err(|e| ArmoryError::Manifest(e.to_string()))?;
        let schema = manifest.pointer("/state/schema").and_then(|v| v.as_u64()).unwrap_or(1);
        let contract = manifest.get("contract").cloned().unwrap_or(serde_json::json!({"min": 1, "max": 1}));
        let cmax = contract.get("max").and_then(|v| v.as_u64()).unwrap_or(1);
        let feed_path = app_dir.join("stable.json");
        // PCREPO-7: a pages-only app (no `process` part) is the same package on every platform, so it is listed for the
        // default platforms too (what bos-pack packs), not only this PC's: a phone paired to this PC's "My apps" takes
        // `android-aarch64`. An app with a native part stays on this PC's platform alone.
        let pages_only = manifest.get("process").and_then(|p| p.as_object()).is_none_or(|p| p.is_empty());
        let mut plats = vec![plat.clone()];
        if pages_only {
            plats.extend(super::pack::DEFAULT_PLATFORMS.iter().map(|p| p.to_string()).filter(|p| *p != plat));
        }
        let entry_of_plat = serde_json::json!({"url": file_url(&dest), "signature": sig, "sha256": offer.sha256, "size": data.len() as u64});
        // BOS-CATALOG-TOOLS-1: what each platform's entry says before an install (a manifest this OS cannot read says nothing).
        let manifest_text = manifest.to_string();
        let platforms: serde_json::Map<String, serde_json::Value> = plats
            .iter()
            .map(|p| {
                let mut e = entry_of_plat.clone();
                if let Ok(m) = battalion_app_api::Manifest::parse(&manifest_text, p, battalion_app_api::CONTRACT) {
                    e["toolOnly"] = m.tool_only(p).into();
                    e["cli"] = serde_json::json!(m.feed_tools(p));
                }
                (p.clone(), e)
            })
            .collect();
        let feed = serde_json::json!({"version": offer.version, "contract": cmax, "stateSchema": schema, "notes": format!("made by {}", offer.agent),
            "platforms": platforms});
        store::write_atomic(&feed_path, (serde_json::to_string_pretty(&feed).unwrap() + "\n").as_bytes())?;
        let cat_path = repo.dir.join("catalog.json");
        let mut catalog: serde_json::Value = std::fs::read_to_string(&cat_path).ok().and_then(|t| serde_json::from_str(&t).ok()).filter(|c: &serde_json::Value| c.get("schema").and_then(|s| s.as_u64()) == Some(2)).unwrap_or(serde_json::json!({"schema": 2, "apps": []}));
        let mut apps: Vec<serde_json::Value> = catalog["apps"].as_array().cloned().unwrap_or_default().into_iter().filter(|e| e.get("id").and_then(|i| i.as_str()) != Some(id)).collect();
        let mut entry = serde_json::json!({"id": id, "name": offer.name, "publisher": manifest.get("publisher").and_then(|p| p.as_str()).map(str::to_string).unwrap_or_else(|| format!("made by {}", offer.agent)),
            "publicKey": key.public_line(), "contract": contract, "permissions": offer.permissions, "channels": {"stable": file_url(&feed_path)}, "platforms": plats});
        if let Some(s) = &offer.summary {
            entry["summary"] = s.clone().into();
        }
        apps.push(entry);
        catalog["apps"] = serde_json::Value::Array(apps);
        store::write_atomic(&cat_path, (serde_json::to_string_pretty(&catalog).unwrap() + "\n").as_bytes())?;

        let marker = PersonalApp { agent: offer.agent.clone(), repo: repo.name.clone(), request_id: offer.rid.clone() };
        let r = match self.load_current(id)? {
            None => self.install(id, "stable").map(|i| (i.version, None)),
            Some(_) => self.update(id, &UpdateOptions { channel: Some("stable".into()), now: true, ..UpdateOptions::default() }).map(|u| (u.to, Some(u.from))),
        };
        if r.is_ok() || self.load_current(id).ok().flatten().is_some() {
            store::write_json(&self.paths.app_dir(id)?.join(super::remove::PERSONAL_MARKER), &marker)?;
        }
        r
    }
}
