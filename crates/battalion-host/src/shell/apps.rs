// SPDX-License-Identifier: MPL-2.0
//! WEB-1B: the shared bodies behind the app commands (install, update, remove, start, stop, rollback, channel, repair), the
//! keystore, the approval service, the origin prompt and the first run, moved from `battalion-desktop/src/commands.rs` and
//! `host.rs` with no change of behaviour. What they told the webviews with a Tauri `emit` is a shell event ([`ShellApi::emit`],
//! same name, same payload); what they did to the desktop's own windows, tray and Start menu is a [`super::ShellHooks`] call, at
//! the same point of the sequence. Blocking: a caller runs them off its UI thread.

use super::{events, ShellApi};
use crate::armory::{ArmoryError, RemoveOptions, UpdateOptions};
use crate::supervisor::AppStatus;
use crate::Principal;
use serde_json::{json, Value};

type R<T> = Result<T, String>;

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// REF-AFTER-1: what an install, update or failed try changed, for [`ShellApi::after_change`].
pub enum Change {
    /// A new app, or its files changed with no version to reopen on.
    Installed { id: String },
    /// A different version (or a reinstall) is live: its open window reopens on it.
    Updated(crate::armory::Updated),
    /// The try failed: the lists still hear it, so a half state shows.
    Failed { id: String },
}

/// The [`Change`] an answer names: `from` and `version` set = an update (or a reinstall), else an install.
pub fn change_of(id: &str, from: Option<&str>, version: Option<&str>) -> Change {
    match (from, version) {
        (Some(from), Some(to)) => Change::Updated(crate::armory::Updated { id: id.into(), from: from.into(), to: to.into() }),
        _ => Change::Installed { id: id.into() },
    }
}

/// `os_list_apps` `local`: where an app installed from a folder came from, and how it was signed.
fn folder_of(app: &crate::armory::InstalledApp) -> Value {
    let crate::armory::InstalledApp { local: from_folder, .. } = app;
    from_folder.as_ref().map_or(Value::Null, |f| json!({"path": f.path, "signing": f.signing}))
}

/// TRUST-1: the person's "Accept" of an app from another source, sent back with the call it answers (`accept`: `{source,
/// fingerprint}`, and `id` for an install from a folder, whose app is known only from the package).
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct Accept {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub source: String,
    pub fingerprint: String,
    /// The privileged permissions the prompt named (the answer's `powers`).
    #[serde(default)]
    pub powers: Vec<String>,
}

/// TRUST-1: the answer for a [`Confirm::DifferentSource`]: `{confirm: "differentSource", id, source, fingerprint, powers, message}`.
/// Called again with `accept: {source, fingerprint}` once the person accepted; nothing changed meanwhile.
fn source_confirm(c: &crate::armory::Confirm) -> Option<Value> {
    match c {
        crate::armory::Confirm::DifferentSource { id, source, fingerprint, powers } => Some(json!({"id": id, "confirm": "differentSource", "source": source, "fingerprint": fingerprint, "powers": powers, "message": c.to_string()})),
        _ => None,
    }
}

fn update_err(id2: String, e: ArmoryError) -> R<Value> {
    match e {
        ArmoryError::NotReady { version, reason, eta_ms } => Ok(json!({"id": id2, "notReady": true, "version": version, "reason": reason, "etaMs": eta_ms})),
        ArmoryError::NeedsConfirm(c) if source_confirm(&c).is_some() => Ok(source_confirm(&c).unwrap_or_default()),
        e => Err(e.to_string()),
    }
}

/// OS-NOTIFY-1: the payload of `os://os-notice`, the in-OS notice the shell draws (`app` is the app's name, its id when unnamed).
pub fn os_notice(id: &str, name: &str, n: &super::frame_calls::Notice) -> Value {
    let app = if name.trim().is_empty() { id } else { name };
    json!({"id": id, "app": app, "title": n.title, "text": n.text, "tag": n.tag, "route": n.route})
}

/// PUSH-1: an app's desktop notice as the phone gets it: the app's name before the title, a tap opens the app (`app:<id>`,
/// with the app's own tag and route after it), and a repeat with the app's tag replaces the pending one.
pub fn phone_notice(id: &str, name: &str, n: &super::frame_calls::Notice) -> crate::armory::pcrepo::notices::NewNotice {
    crate::armory::pcrepo::notices::NewNotice {
        kind: crate::armory::pcrepo::notices::KIND_APP.into(),
        title: if name.trim().is_empty() { n.title.clone() } else { format!("{name}: {}", n.title) },
        text: n.text.clone(),
        tag: n.tag.as_ref().map(|t| format!("app-{id}-{t}")),
        route: Some(match &n.route {
            Some(r) => format!("app:{id}#{r}"),
            None => format!("app:{id}"),
        }),
    }
}

/// What the shell's origin sheet shows (`os://net-origin-request`); `localNet`: a local network address.
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetOriginRequest {
    pub rid: String,
    pub id: String,
    pub name: String,
    pub origin: String,
    pub local_net: bool,
    pub insecure: bool,
    pub reason: Option<String>,
}

/// BOS-ARMORY-APP-1: the folder beside the OS executable that holds the apps the OS carries (`bundled/`, laid down by the MSI).
/// PHONE-ARMORY-1: a device with no install folder (Android) names its own with [`set_bundled_dir`] once, at start.
pub fn bundled_dir() -> Option<std::path::PathBuf> {
    if let Some(d) = BUNDLED_DIR_SET.get() {
        return Some(d.clone());
    }
    Some(std::env::current_exe().ok()?.parent()?.join(crate::armory::BUNDLED_DIR))
}

static BUNDLED_DIR_SET: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// PHONE-ARMORY-1: where this OS keeps the apps it carries, when that is not beside the executable (Android stages them from
/// its build into its home, `crate::armory::stage_carried`). The first call wins.
pub fn set_bundled_dir(dir: std::path::PathBuf) {
    let _ = BUNDLED_DIR_SET.set(dir);
}

impl ShellApi {
    // ---- badges -----------------------------------------------------------------------------------------------------------

    /// Show app `id`'s badge: every shell window hears `os://badge` `{id, badge}`, then the host's own surfaces of the app
    /// (its native window's title and taskbar button). `None` removes it.
    pub(crate) fn paint_badge(&self, uid: &str, id: &str, badge: Option<&str>) {
        self.emit_user(uid, events::BADGE, json!({"id": id, "badge": badge}));
        self.hooks().paint_badge(uid, id, badge);
    }

    /// Set (or clear) app `id`'s badge; painted when it changed.
    pub(crate) fn set_badge(&self, uid: &str, id: &str, badge: Option<String>) {
        if self.core.badges.set(uid, id, badge.clone()) {
            self.paint_badge(uid, id, badge.as_deref());
        }
    }

    // ---- the installed apps -----------------------------------------------------------------------------------------------

    /// BOS-ARMORY-APP-1: the body of `os_list_apps`, shared with the Armory app's `os_armory_list`, for person `who`. `manager`: the
    /// app holds `armory.manage` (signed by the OS key): the shell's "Open Armory" opens it and its icon carries the update mark.
    pub fn list_apps(&self, who: &Principal) -> R<Value> {
        let a = &self.core.armory;
        let list = a
            .installed_for(who)
            .map(|l| {
                // The Armory's list says what the OWNER runs; another person's apps are their own processes (UR-4).
                let mine = (!who.uid.is_owner()).then(|| self.core.sups.for_user(&who.uid));
                l.into_iter()
                    .map(|mut x| {
                        if let Some(s) = mine.as_ref().and_then(|s| s.status(&x.id).ok()) {
                            x.state = s.state;
                        }
                        let p = a.personal_app(&x.id);
                        let m = a.holds_privileged(&x.id, battalion_app_api::manifest::PERM_ARMORY_MANAGE);
                        let pc = m && a.holds_privileged(&x.id, battalion_app_api::manifest::PERM_ARMORY_PC);
                        (x, p, m, pc)
                    })
                    .collect::<Vec<_>>()
            })
            .map_err(|e| e.to_string())?;
        // A badge belongs to a running app: one whose app is no longer running is dropped here.
        let badge_of = |a: &crate::armory::InstalledApp| {
            if a.state == "running" {
                self.core.badges.get(who.uid.as_str(), &a.id)
            } else {
                if self.core.badges.set(who.uid.as_str(), &a.id, None) {
                    self.paint_badge(who.uid.as_str(), &a.id, None);
                }
                None
            }
        };
        Ok(json!(list
            .iter()
            .map(|(a, p, m, pc)| json!({"manager": m, "armoryPc": pc, "id": a.id, "version": a.version, "state": a.state, "channel": a.channel, "name": a.name, "icon": a.icon, "available": a.available, "previous": a.previous, "pendingUpdate": a.pending_update, "channels": a.channels, "channelVersion": a.channel_version, "local": folder_of(a), "personal": p.as_ref().map(|p| json!({"agent": p.agent, "repo": p.repo})), "badge": badge_of(a),
                // APP-COMPAT-1: the installed version's compatibility, what a newer version needs, and where it came from.
                "compat": a.compat, "needs": a.needs, "origin": a.origin, "toolOnly": a.tool_only}))
            .collect::<Vec<_>>()))
    }

    /// SUP-PER-USER: the ONE rule for where a person's app worker lives: the owner's is `core.sup`, another user's is
    /// `Supervisors::for_user` (the run folder `users/<uid>/run/<id>`). start, stop, status and health all ask this, on the
    /// desktop and on bos-server alike. A user whose supervisor is not loaded yet gets a fresh one (their apps read `stopped`).
    pub(crate) fn sup_of(&self, uid: &str) -> R<crate::supervisor::Supervisor> {
        let uid = crate::UserId::new(uid).map_err(|e| e.to_string())?;
        Ok(self.core.sups.for_user(&uid))
    }

    /// The body of `os_start_app` for person `who`: another user's private app is refused (UR-5B); an update "Later" was chosen
    /// for is applied first (UPDATE-LIVE-1: the app is not running, nothing waits); the windows of its own come back.
    pub(crate) fn start_app(&self, who: &Principal, id: &str) -> R<AppStatus> {
        self.core.armory.ensure_visible(id, who).map_err(|e| e.to_string())?;
        if let Ok(Some(u)) = self.core.armory.apply_pending(id) {
            self.updated(who.uid.as_str(), &u);
        }
        let s = self.sup_of(who.uid.as_str())?.start(id).map_err(|e| e.to_string())?;
        self.hooks().app_started(who.uid.as_str(), id);
        Ok(s)
    }

    /// Stop app `id` the normal way (its `stop`, the timeout, then its job), clear its badge, close its windows and drop its file
    /// watches. BOS-EXIT-TASKBAR-2: also the desktop's exit of an app whose main window was closed.
    pub fn stop_app(&self, uid: &str, id: &str) -> R<AppStatus> {
        let s = self.sup_of(uid)?.stop(id).map_err(|e| e.to_string())?;
        if self.core.badges.set(uid, id, None) {
            self.paint_badge(uid, id, None);
        }
        // UNIFY-1: its windows close (the table is the shell's; the host closes its own OS windows, `win_closed`).
        self.windows_app_stopped(uid, id);
        self.hooks().app_stopped(id);
        // FS-API-2: a stopped app keeps no file watches.
        self.drop_fs_watches(uid, id);
        Ok(s)
    }

    /// The body of `os_install_app` (and `os_armory_install`). UR-5: system-wide for a user holding `os.apps.install`; private
    /// (trusted sources only) for `os.apps.install.self`.
    pub(crate) fn install_app(&self, who: &Principal, id: String, channel: Option<String>) -> R<Value> {
        let a = &self.core.armory;
        // LOCAL-REPO-1: no channel given and the app has no stable one (a local prerelease-only app): its first channel.
        let ch = match channel {
            Some(c) => c,
            None => a.find(&id).map(|e| crate::armory::default_channel(&e.app).to_string()).unwrap_or_else(|_| "stable".into()),
        };
        let r = a.install_scoped(&id, &ch, who);
        // TRUST-1: another source asks; nothing was installed, so nothing is announced.
        if let Err(ArmoryError::NeedsConfirm(c)) = &r {
            if let Some(v) = source_confirm(c) {
                return Ok(v);
            }
        }
        let r = r.map_err(|e| e.to_string());
        // REF-AFTER-3: announced on failure too, so a half state shows in the lists.
        self.after_change(who.uid.as_str(), if r.is_ok() { Change::Installed { id } } else { Change::Failed { id } });
        r?;
        Ok(json!({"ok": true}))
    }

    /// TRUST-1: record the person's "Accept" of app `id` (an install or update target; a folder install names its app in
    /// `accept.id`) from another source, before the call it answers runs again. The gates then let that app under that key in.
    pub fn accept_source(&self, id: Option<&str>, accept: Option<&Accept>) -> R<()> {
        let Some(acc) = accept else { return Ok(()) };
        let Some(id) = id.or(acc.id.as_deref()) else { return Err("accept names no app".into()) };
        self.core.armory.accept_source(id, &acc.source, &acc.fingerprint, &acc.powers).map_err(|e| e.to_string())
    }

    /// REF-AFTER-1: the one sequence after an app's files change, used by every install and update path: [`ShellApi::announce`]
    /// (every window, the Start menu, the badge), then for an update [`ShellApi::updated`] (the app's open window reopens on the
    /// new version).
    pub fn after_change(&self, uid: &str, change: Change) {
        match change {
            Change::Installed { id } | Change::Failed { id } => self.announce(uid, &id),
            Change::Updated(u) => {
                self.announce(uid, &u.id);
                self.updated(uid, &u);
            }
        }
    }

    /// Tell every window that app `id` changed: the host's lists follow, the shell reloads its list (`os://app-state`).
    pub fn announce(&self, uid: &str, id: &str) {
        self.hooks().apps_changed();
        // The app was stopped or replaced by this action: its badge goes; a running app sets it again.
        for whose in self.core.badges.clear_app(id) {
            self.paint_badge(&whose, id, None);
        }
        let state = self.core.armory.installed().ok().and_then(|l| l.into_iter().find(|x| x.id == id)).map(|x| x.state);
        self.emit_user(uid, events::APP_STATE, json!({"id": id, "state": state}));
    }

    /// After an update of app `u.id`: every window hears `os://app-updated` (the shell closes the app's view and opens it again on
    /// the new version), and a window of its own is closed and opened again by the host.
    pub fn updated(&self, uid: &str, u: &crate::armory::Updated) {
        self.emit_user(uid, events::APP_UPDATED, json!({"id": u.id, "from": u.from, "to": u.to}));
        self.hooks().app_updated(u);
    }

    /// The end of an update-like call: the answer, every window hears it (a failure too).
    fn updated_or_failed(&self, uid: &str, id2: String, r: crate::armory::Result<crate::armory::Updated>) -> R<Value> {
        match r {
            Ok(u) => {
                let out = json!({"id": u.id, "from": u.from, "to": u.to});
                self.after_change(uid, Change::Updated(u));
                Ok(out)
            }
            Err(e) => {
                self.after_change(uid, Change::Failed { id: id2.clone() });
                update_err(id2, e)
            }
        }
    }

    /// The body of `os_update_app` (and `os_armory_update`). UPDATE-LIVE-1: an app that does not get ready in time answers
    /// `{notReady: true, version, reason, etaMs}`.
    pub fn update_app(&self, uid: &str, id: String, now: Option<bool>) -> R<Value> {
        let opts = UpdateOptions { now: now.unwrap_or(false), ..Default::default() };
        let r = self.core.armory.update(&id, &opts);
        self.updated_or_failed(uid, id, r)
    }

    /// The body of `os_switch_app_source` (and `os_armory_switch_source`).
    pub(crate) fn switch_app_source(&self, uid: &str, id: String, source: String, fingerprint: String) -> R<Value> {
        let r = self.core.armory.switch_source(&id, &source, &fingerprint, &UpdateOptions::default());
        self.updated_or_failed(uid, id, r)
    }

    /// The body of `os_update_app_local` (and `os_armory_update_local`).
    pub(crate) fn update_app_local(&self, uid: &str, id: String, source: String, fingerprint: Option<String>) -> R<Value> {
        use crate::armory::Confirm;
        let r = self.core.armory.update_from(&id, &source, fingerprint.as_deref(), &UpdateOptions::default());
        match r {
            Err(ArmoryError::NeedsConfirm(c @ Confirm::TrustsSource { .. })) => {
                let Confirm::TrustsSource { source, fingerprint, keeps, .. } = &c else { unreachable!() };
                Ok(json!({"id": id, "confirm": "trustsSource", "source": source, "fingerprint": fingerprint, "keeps": keeps, "message": c.to_string()}))
            }
            r => self.updated_or_failed(uid, id, r),
        }
    }

    /// The body of `os_app_back_to_release` (and `os_armory_back_to_release`).
    pub(crate) fn app_back_to_release(&self, uid: &str, id: String) -> R<Value> {
        let r = self.core.armory.back_to_release(&id, &UpdateOptions::default());
        self.updated_or_failed(uid, id, r)
    }

    /// The body of `os_set_app_channel` (and `os_armory_set_channel`). A channel with no feed yet (404, offline, nothing cached)
    /// is no offer, not an error.
    pub(crate) fn set_app_channel(&self, uid: &str, id: String, channel: String) -> R<()> {
        let a = &self.core.armory;
        (|| -> crate::armory::Result<()> {
            a.set_channel(&id, &channel)?;
            let entry = a.update_entry(&id)?;
            let _ = a.feed(&entry.app, &channel);
            Ok(())
        })()
        .map_err(|e| e.to_string())?;
        self.announce(uid, &id);
        Ok(())
    }

    /// The body of `os_update_later` (and `os_armory_update_later`).
    pub fn update_later(&self, uid: &str, id: String) -> R<Value> {
        let v = self.core.armory.defer_update(&id).map_err(|e| e.to_string())?;
        self.announce(uid, &id);
        Ok(json!({"id": id, "pending": v}))
    }

    /// UPDATE-LIVE-1: every app with a pending update ("Later") that is idle now is updated (a busy one stays pending). Called on
    /// the desktop's timer.
    pub fn apply_pending_updates(&self, uid: &str) {
        let a = &self.core.armory;
        let ids: Vec<String> = a.installed().map(|l| l.into_iter().map(|x| x.id).filter(|id| a.pending_update(id).is_some()).collect()).unwrap_or_default();
        for id in ids {
            match a.apply_pending(&id) {
                Ok(Some(u)) => self.after_change(uid, Change::Updated(u)),
                Err(e) => eprintln!("pending update of {id}: {e}"),
                _ => {}
            }
        }
    }

    /// The body of `os_rollback_app` (and `os_armory_rollback`).
    pub(crate) fn rollback_app(&self, uid: &str, id: String) -> R<Value> {
        let r = self.core.armory.rollback(&id).map_err(|e| e.to_string());
        self.announce(uid, &id);
        let u = r?;
        Ok(json!({"id": u.id, "from": u.from, "to": u.to}))
    }

    /// The body of `os_remove_app` (and `os_armory_remove`) for person `who`.
    pub(crate) fn remove_app(&self, who: &Principal, id: String) -> R<Value> {
        super::access::app_label(&id).map_err(|e| e.to_string())?;
        self.core.armory.ensure_visible(&id, who).map_err(|e| e.to_string())?; // UR-5B
        self.hooks().close_app_surfaces(&id)?;
        // Every user's worker of the app ends (and is waited for) before the files go: a reinstall at once must not meet the old
        // worker still holding the app's port.
        if let Some((u, e)) = self.core.sups.stop_app_everywhere(&id).into_iter().next() {
            return Err(format!("could not stop '{id}' for {}: {e}", u.as_str()));
        }
        let r = self.core.armory.remove(&id, &RemoveOptions::default()).map_err(|e| e.to_string());
        if r.is_ok() {
            self.on_removed(who.uid.as_str(), &id);
        } else {
            self.announce(who.uid.as_str(), &id);
        }
        r?;
        Ok(json!({"ok": true}))
    }

    /// REF-RM-2: the one shell cleanup after app `id` was removed, for the Armory's Remove and a dev uninstall alike: its window,
    /// server and pages entries go, its window file is deleted (OS-WINDOW-1: an update keeps it), and every window hears it.
    pub fn on_removed(&self, uid: &str, id: &str) {
        if let Err(e) = self.hooks().close_app_surfaces(id) {
            eprintln!("close {id} after its removal: {e}");
        }
        self.windows_app_removed(uid, id);
        self.hooks().app_removed(id);
        self.announce(uid, id);
    }

    /// The body of `os_pc_auto_update` (and `os_armory_pc_auto_update`): `pcRepo.autoUpdate` on: update each app from a paired PC
    /// that has a newer version there. Off (the default): nothing.
    pub(crate) fn pc_auto_update(&self, uid: &str) -> R<Value> {
        let ids = self.core.armory.pc_auto_updates();
        let mut out = Vec::new();
        for id in ids {
            let r = self.update_app(uid, id.clone(), None);
            out.push(json!({"id": id, "ok": r.is_ok(), "error": r.err()}));
        }
        Ok(json!({"updated": out}))
    }

    /// The body of `os_armory_repair`: every app BattalionOS carries in its install folder (`bundled/`) is put back from that copy,
    /// whole or not; its data stays.
    pub(crate) fn armory_repair(&self, uid: &str) -> R<Value> {
        let dir = bundled_dir().ok_or("BattalionOS cannot find its install folder")?;
        let ids: Vec<String> = self.core.armory.bundled_in(&dir).into_iter().map(|b| b.id).collect();
        if ids.is_empty() {
            return Err(format!("BattalionOS carries no app to repair from ({} is empty or missing); install BattalionOS again", dir.display()));
        }
        let mut out = Vec::new();
        for id in ids {
            self.hooks().close_app_surfaces(&id)?;
            let r = self.core.armory.repair_bundled(&dir, &id);
            self.after_change(uid, if r.is_ok() { Change::Installed { id: id.clone() } } else { Change::Failed { id: id.clone() } });
            out.push(r.map_err(|e| format!("{id}: {e}"))?);
        }
        Ok(json!(out))
    }

    /// At start (first instance): each bundled app that is missing, broken or older than its bundled copy is installed from it, so
    /// the Armory is on the desktop from the first moment. A failure is logged and shown by the shell's "Repair Armory".
    pub fn ensure_bundled(&self, uid: &str) {
        let Some(dir) = bundled_dir() else { return };
        for (id, r) in self.core.armory.ensure_bundled(&dir) {
            match r {
                Ok(o) if o.action == "kept" => {}
                Ok(o) => {
                    eprintln!("bundled {id}: {} {}", o.action, o.version);
                    self.after_change(uid, Change::Installed { id });
                }
                Err(e) => eprintln!("bundled {id}: {e}"),
            }
        }
    }

    /// The body of `os_install_from_folder` once the path is known (and `os_armory_install_from_folder`): `{ok, id, version, from,
    /// signing}` or `{confirm: "unsigned"|"replacesCatalog"|.., message, path}`.
    pub fn install_from_folder(&self, uid: &str, path: String, allow_unsigned: Option<bool>, replace_catalog: Option<bool>) -> R<Value> {
        use crate::armory::Confirm;
        let opts = crate::armory::FolderOptions { allow_unsigned: allow_unsigned.unwrap_or(false), replace_catalog: replace_catalog.unwrap_or(false) };
        match self.core.armory.install_from_path(std::path::Path::new(&path), &opts) {
            Ok(done) => {
                // REF-AFTER-2: picked again over an installed app (`from` set), its open window reopens on the new files.
                self.after_change(uid, change_of(&done.id, done.from.as_deref(), Some(&done.version)));
                Ok(json!({"ok": true, "id": done.id, "version": done.version, "from": done.from, "signing": done.signing}))
            }
            Err(ArmoryError::NeedsConfirm(c)) => {
                let kind = match &c {
                    Confirm::Unsigned { .. } => "unsigned",
                    Confirm::ReplacesCatalog { .. } => "replacesCatalog",
                    Confirm::ReplacesPublisher { .. } => "replacesPublisher",
                    Confirm::TrustsSource { .. } => "trustsSource",
                    Confirm::DifferentSource { .. } => "differentSource",
                };
                let mut out = json!({"confirm": kind, "message": c.to_string(), "path": path});
                if let Some(Value::Object(more)) = source_confirm(&c) {
                    for k in ["id", "source", "fingerprint", "powers"] {
                        if let Some(v) = more.get(k) {
                            out[k] = v.clone();
                        }
                    }
                }
                Ok(out)
            }
            Err(e) => Err(e.to_string()),
        }
    }

    /// The body of `os_local_repo_link` once the path is known (and `os_armory_local_repo_link`).
    pub fn local_repo_link(&self, name: String, path: String) -> R<Value> {
        let r = self.core.armory.link_local_repo(&name, std::path::Path::new(&path)).map_err(|e| e.to_string())?;
        self.hooks().sources_changed(super::SourcesChanged::Local);
        Ok(super::repo_json(&r))
    }

    // ---- first run --------------------------------------------------------------------------------------------------------

    /// First run: install the apps the installer chose (`first-run.json` beside the executable, or the plan carried in the build),
    /// once. Blocking. Emits `os://first-run` and, per app, `os://app-state`.
    pub fn run_first_run(&self, uid: &str) -> crate::firstrun::Outcome {
        use crate::firstrun::{self as fr, Event, Outcome};
        let emit = |p: Value| self.emit_user(uid, events::FIRST_RUN, p);
        let mut on_event = |ev| match ev {
            Event::Start(ids) => emit(json!({"status": "start", "ids": ids})),
            Event::AppInstalled(id) => {
                emit(json!({"status": "installed", "id": id}));
                self.emit_user(uid, events::APP_STATE, json!({"id": id, "state": "stopped"}));
            }
            Event::Finished(o) => emit(match o {
                Outcome::NothingToDo => json!({"status": "nothing"}),
                Outcome::AlreadyDone => json!({"status": "already-done"}),
                Outcome::Done(ids) => {
                    *self.core.first_run_notice.lock().unwrap_or_else(|p| p.into_inner()) = ids.clone();
                    json!({"status": "done", "ids": ids})
                }
                Outcome::Offline { id, reason } => json!({"status": "offline", "id": id, "error": reason}),
                Outcome::Failed { id, reason } => json!({"status": "failed", "id": id, "error": reason}),
            }),
        };
        match self.core.first_run_plan.get() {
            Some(text) => fr::run_text(&self.core.armory, text, &mut on_event),
            None => match fr::plan_path_beside_exe() {
                Some(plan) => fr::run(&self.core.armory, &plan, &mut on_event),
                None => Outcome::NothingToDo,
            },
        }
    }

    // ---- SVC-APP-2: the OS keystore ---------------------------------------------------------------------------------------

    /// Tell every window the vault's state changed (`os://keystore`, the status), and every app's process part (the `keystore`
    /// event). The shell's lock indicator and unlock sheet follow it; the host's own indicators too (the tray's Lock item).
    pub fn keystore_changed(&self, user: &crate::UserId) {
        // WEB-FIX-2: the state of `user`'s vault (the caller's; the desktop passes its signed-in person).
        let s = self.core.vault.for_user(user).status();
        if let Some(d) = self.core.cap_dispatch() {
            d.events().publish("keystore", json!({ "exists": s.exists, "unlocked": s.unlocked }));
        }
        self.emit_user(user.as_str(), events::KEYSTORE, s);
        self.hooks().keystore_changed();
    }

    /// Lock the vault now (the tray's "Lock now", the OS session locking, `os_keystore_lock`) and say so.
    pub fn lock_keystore(&self, user: &crate::UserId) {
        self.core.vault.lock_all(); // UR-4: every user's vault opened in this run
        self.keystore_changed(user);
    }

    // ---- OS-APPROVE-REMOTE-1: the one approval service ---------------------------------------------------------------------

    /// A prompt is shown on the PC: the same request goes to every paired phone whose switch for its kind is on (none when
    /// `pcRepo.remoteApprovals` is off or sharing is off). `None` = the event asks nothing.
    pub fn approval_offered(&self, req: Option<crate::armory::pcrepo::approvals::ApprovalRequest>) {
        let Some(req) = req else { return };
        let _ = self.core.pc_repo.offer_approval(req);
    }

    /// The PC's own button answered request `rid`: audited (by the PC), and every phone's request closes live (first come).
    pub fn approval_answered_here(&self, rid: String, app_id: String, approve: bool, outcome: String) {
        let _ = self.core.pc_repo.answered_on_pc(&rid, &app_id, approve, &outcome);
    }

    /// An action call waits for app `id`. An app with an engine that answers actions (`actionCall`) is called directly by the
    /// OS, no page needed (ENGINE-ACTIONS-1). Any other app: run its page in the background (it starts when stopped; its window
    /// is not opened and no focus is taken) and tell its frame. The call itself stays in the inbox record until it is answered,
    /// so nothing is lost while the page loads.
    pub fn deliver_action(&self, uid: &str, id: &str) {
        if let Some(path) = self.action_engine_path(id) {
            return self.run_actions_on_engine(uid, id, path);
        }
        self.emit_user(uid, events::APP_ENSURE, id);
        self.emit_user(uid, events::APP_ACTION, json!({"id": id}));
    }

    /// COLL-SYNC-4: a paired phone asked to sync a collection (the window comes forward with the prompt), or a request was
    /// answered (on a phone with a signed decision, or here): the shell reads the list again.
    pub fn collection_events(&self, uid: &str) {
        for e in self.core.pc_repo.take_collection_events() {
            if e.kind == "requested" {
                self.hooks().bring_to_front();
                self.emit_user(uid, events::COLLECTION_REQUEST, json!({"deviceId": e.device_id, "slug": e.slug}));
            } else {
                self.emit_user(uid, events::COLLECTION_ANSWERED, json!({"deviceId": e.device_id, "slug": e.slug, "state": e.state, "by": e.by}));
            }
        }
    }

    // ---- OS-GAP-NET-1: the origin prompt ----------------------------------------------------------------------------------

    /// OS-GAP-NET-1 `net.request_origin`: the OS's own prompt ("<app> wants to connect to <origin>"). The shell comes to the front
    /// and shows the sheet; this waits (on the calling thread, never the UI's) for the person's answer, up to `wait`. No answer or
    /// a closed sheet is a refusal.
    pub fn net_origin_prompt(&self, ask: &crate::net::OriginAsk, wait: std::time::Duration) -> bool {
        let name = super::manifest::permissions_and_name(&self.core.paths, &ask.app).map(|(_, n)| n).unwrap_or_else(|_| ask.app.clone());
        let rid = format!("net-{}", self.core.net_prompt_seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1);
        let (tx, rx) = std::sync::mpsc::channel();
        self.core.net_prompts.lock().unwrap_or_else(|p| p.into_inner()).push((rid.clone(), ask.user.clone(), tx));
        self.bring_to_front_for(&ask.user);
        // OS-APPROVE-REMOTE-1: the same prompt goes to the paired phones as a grant. Offered to a phone, it waits at least the
        // approval window (`pcRepo.approvalWindowMs`), so it does not time out before the phone can see it (PM decision 12-08); it
        // expires when this prompt stops waiting.
        let now = now_ms();
        let window = std::time::Duration::from_millis(self.core.pc_repo.approval_window_ms());
        let phone_wait = wait.max(window);
        let args = json!({"origin": ask.origin, "localNet": ask.local_net, "insecure": ask.insecure, "reason": ask.reason});
        let grant = crate::armory::pcrepo::approvals::ApprovalRequest::request(crate::armory::pcrepo::approvals::KIND_GRANT, &rid, &ask.app, &name, &name, "net.request_origin", "Connect to a server", Some(args), None, None, false, now, now + phone_wait.as_millis() as u64);
        let wait = if self.core.pc_repo.offer_approval(grant).unwrap_or(0) > 0 { phone_wait } else { wait };
        let req = NetOriginRequest { rid: rid.clone(), id: ask.app.clone(), name, origin: ask.origin.clone(), local_net: ask.local_net, insecure: ask.insecure, reason: ask.reason.clone() };
        self.emit_user(&ask.user, events::NET_ORIGIN_REQUEST, req);
        let answer = rx.recv_timeout(wait);
        self.core.net_prompts.lock().unwrap_or_else(|p| p.into_inner()).retain(|(r, _, _)| r != &rid);
        if answer.is_err() {
            // A prompt that timed out is closed in the shell and on the phones too.
            let _ = self.core.pc_repo.close_approval(&rid, "The request timed out on your PC");
            self.emit_user(&ask.user, events::NET_ORIGIN_ANSWERED, json!({ "rid": rid }));
        }
        answer.unwrap_or(false)
    }

    /// KEYS-UI-1: a job asks for a signature (`rid`): told to `who`, the person at the screen, when they may answer it (REVIEW-NEXT-2 D4). Who may
    /// not hears nothing; the request waits, and the page of who may asks for it when they are back.
    pub fn sign_offered(&self, who: &Principal, rid: &str) {
        if who.holds("os.keys.manage") {
            self.bring_to_front_for(who.uid.as_str());
            self.emit_user(who.uid.as_str(), events::SIGNING_REQUEST, json!({ "rid": rid }));
        }
    }

    /// The answer to origin prompt `rid` (the sheet, or a paired phone's grant): true when the waiting call got it.
    /// `by`: the person who answered (LOCK-PERSON-1: only a prompt of their own); `None`: a paired phone's verified answer, which
    /// closes the sheet of the person whose app asked, at the screen or not.
    pub fn net_prompt_answer(&self, by: Option<&str>, rid: &str, allow: bool) -> bool {
        let found = self.core.net_prompts.lock().unwrap_or_else(|p| p.into_inner()).iter().find(|(r, u, _)| r == rid && by.is_none_or(|b| b == u)).map(|(_, u, t)| (u.clone(), t.clone()));
        let Some((uid, tx)) = found else { return false };
        let sent = tx.send(allow).is_ok();
        if sent && by.is_none() {
            self.emit_user(&uid, events::NET_ORIGIN_ANSWERED, json!({ "rid": rid }));
        }
        sent
    }
}
