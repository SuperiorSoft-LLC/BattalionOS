// SPDX-License-Identifier: MPL-2.0
//! Install: journaled, and undone completely when any step fails.
//!
//! ```text
//! state:  absent -> downloading -> verifying -> installed -> (initialising ->) stopped
//! steps:  download, verify, unpack, place, (init)          then commit
//! ```
//! An app that fails to install is removed again (absent), never left half there. A crash is
//! undone by [`Armory::recover`](super::recover). The state folder is not touched by a failed
//! install: the OS never deletes a folder it is not sure it created.

use super::*;
use crate::journal::Journal;
use crate::state::{AppState, Current};
use crate::supervisor::{platform_key, state_dir_of};
use battalion_app_api::{env, Manifest, CONTRACT};
use std::sync::Mutex;

/// How `place_new` puts a checked package folder in place (REF-NEW-1).
pub(crate) enum Place {
    /// A staging folder of ours: renamed.
    Move,
    /// A person's folder: copied, the source left as it was.
    Copy,
}

/// UR-5: where an install lands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallScope {
    /// Every user sees it (`os.apps.install`).
    System,
    /// Only this user (`os.apps.install.self`); recorded as `owner` in `current.json`.
    Private(String),
}

static JOURNAL_GATE: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub id: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledApp {
    pub id: String,
    pub version: String,
    pub state: String,
    pub channel: Option<String>,
    /// From the installed version's manifest.
    pub name: Option<String>,
    /// The manifest's icon file as a `data:` url; `None` when there is none or it cannot be read.
    pub icon: Option<String>,
    /// The version the last feed read (cached, no network) offers, when it is newer.
    pub available: Option<String>,
    /// The version a rollback would go back to, when one is kept.
    pub previous: Option<String>,
    /// UPDATE-LIVE-1: the version "Later" was chosen for (applied at the next start or idle moment).
    pub pending_update: Option<String>,
    /// ARMORY-CHANNEL-SWITCH: the version the cached feed of the app's channel names (any order against the installed
    /// one); `None` when that channel has no readable feed yet.
    pub channel_version: Option<String>,
    /// ARMORY-CHANNEL-SWITCH: the channel names the app's catalog entry lists (cached catalog; empty when unknown).
    pub channels: Vec<String>,
    /// ARMORY-LOCAL-2: installed from a folder on this machine (marked "Local"; "Reinstall from folder" picks it again).
    pub local: Option<super::LocalInstall>,
    /// APP-COMPAT-1: the installed version judged against this OS (legacy = it declares nothing); `None` when its manifest
    /// does not read.
    pub compat: Option<battalion_app_api::Compat>,
    /// APP-COMPAT-1: a newer version is offered that this OS cannot run: "Needs ..." in place of an Update.
    pub needs: Option<String>,
    /// APP-COMPAT-1: where the installed version came from (`None` for an install from before it, until its next update).
    pub origin: Option<super::Origin>,
    /// OS-CLI-ONLY-1: the installed version ships tools only: no window and no process ([`Manifest::tool_only`]).
    pub tool_only: bool,
}

impl Armory {
    /// Open the journal and begin one action. The gate keeps two actions from taking one number.
    pub(crate) fn begin_tx(&self, app: &str, op: &str, detail: &str) -> Result<(Journal, u64)> {
        let _g = JOURNAL_GATE.lock().unwrap_or_else(|p| p.into_inner());
        let mut j = Journal::open(self.paths.journal())?;
        let tx = j.begin(app, op, detail)?;
        Ok((j, tx))
    }

    pub(crate) fn load_current(&self, id: &str) -> Result<Option<Current>> {
        Ok(Current::load(&self.paths.current_json(id)?)?)
    }

    pub(crate) fn load_meta(&self, id: &str) -> Option<Meta> {
        store::read_json(&meta_path(&self.paths, id).ok()?).ok().flatten()
    }

    /// Every app that has a `current.json`.
    pub fn installed(&self) -> Result<Vec<InstalledApp>> {
        let mut out = Vec::new();
        let mut channels_of = self.cached_channels();
        let rd = match std::fs::read_dir(self.paths.apps()) {
            Ok(r) => r,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(e.into()),
        };
        for e in rd.flatten() {
            let id = e.file_name().to_string_lossy().to_string();
            if let Ok(Some(cur)) = self.load_current(&id) {
                let meta = self.load_meta(&id);
                let cur = self.repaired_pin(&id, cur, meta.as_ref());
                let pending_update = meta.as_ref().and_then(|m| m.pending_update.clone());
                let origin = meta.as_ref().and_then(|m| m.origin.clone());
                let channel = meta.map(|m| m.channel);
                let (name, icon) = self.card_of(&id, &cur.version);
                let previous = cur.previous.clone().filter(|v| self.paths.version_dir(&id, v).is_ok_and(|d| d.join("app.json").is_file()));
                // SIG-ROT-OS-1: the pinned key's offer, or (after a recorded publisher rotation) the new key's.
                let offer_key = self.offer_key(&id, &cur.public_key);
                let available = self.cached_newer(&id, &cur.version, channel.as_deref(), &offer_key);
                let channel_version = self.cached_version(&id, channel.as_deref(), &offer_key);
                let channels = channels_of.remove(&id).unwrap_or_default();
                let local = self.local_install(&id);
                let manifest = self.installed_manifest(&id, &cur.version);
                let compat = manifest.as_ref().map(|m| m.compat(&self.os_version, battalion_app_api::OS_APIS));
                let tool_only = manifest.is_some_and(|m| m.tool_only(&crate::supervisor::platform_key()));
                let needs = self.cached_needs(&id, &cur.version, channel.as_deref(), &offer_key);
                // RUNNING-TRUTH-1: what runs is the supervisor's to say, not the file's (an OS that was killed leaves `running`).
                let state = self.sup.status(&id).map(|s| s.state).unwrap_or_else(|_| cur.state.name().into());
                out.push(InstalledApp { id, version: cur.version, state, channel, name, icon, available, previous, pending_update, channel_version, channels, local, compat, needs, origin, tool_only });
            }
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    /// ARMORY-CHANNEL-SWITCH: move an installed app to another channel its catalog entry lists. Only `Meta.channel`
    /// is rewritten (atomically); nothing is downloaded or installed and the installed files are not touched. The next
    /// update check reads the new channel's feed, and an update still refuses anything not newer than what is installed.
    pub fn set_channel(&self, id: &str, channel: &str) -> Result<()> {
        self.paths.app_dir(id)?;
        let _lock = self.lock_app(id)?;
        let Some(cur) = self.load_current(id)? else {
            return Err(ArmoryError::NotInstalled(id.into()));
        };
        let entry = self.find_pinned(id, &cur.public_key)?;
        if !entry.app.channels.contains_key(channel) {
            return Err(ArmoryError::NoChannel { id: id.into(), channel: channel.into() });
        }
        let path = meta_path(&self.paths, id)?;
        let mut meta = self.load_meta(id).unwrap_or(Meta::default_for("stable"));
        meta.channel = channel.into();
        store::write_json(&path, &meta)?;
        Ok(())
    }

    /// Install `id` from the catalog, on `channel` (`stable` when you have no other).
    pub fn install(&self, id: &str, channel: &str) -> Result<Installed> {
        self.paths.app_dir(id)?;
        let lock = self.lock_app(id)?;
        let r = self.install_locked(id, channel);
        drop(lock);
        if r.is_err() {
            self.tidy_empty_app_dir(id);
        }
        r
    }

    /// UR-5: install `id` for `who`. A system-wide install (`os.apps.install`) leaves `current.json` without an owner. A plain
    /// user holding only `os.apps.install.self` installs privately; a source not signed with the OS key ([`Armory::is_os_key`])
    /// asks first (TRUST-1, [`Confirm::DifferentSource`]); `current.json` then records the user as `owner`. No right: refused
    /// before anything is downloaded.
    pub fn install_scoped(&self, id: &str, channel: &str, who: &crate::Principal) -> Result<Installed> {
        let scope = self.install_scope(id, who)?;
        let done = self.install(id, channel)?;
        if let InstallScope::Private(uid) = scope {
            let path = self.paths.current_json(id)?;
            if let Some(mut cur) = Current::load(&path)? {
                cur.owner = Some(uid);
                crate::store::write_json(&path, &cur)?;
            }
        }
        Ok(done)
    }

    /// UR-5B: may `who` see (list, launch, remove) installed app `id`? A system-wide install (no `owner`) is everyone's; a private
    /// one is its owner's, and managed by whoever holds `os.apps.install` (owner, admin). An app that is not installed: `false`.
    pub fn visible_to(&self, id: &str, who: &crate::Principal) -> bool {
        match self.load_current(id) {
            Ok(Some(cur)) => cur.owner.as_deref().is_none_or(|o| o == who.uid.as_str()) || who.holds("os.apps.install"),
            _ => false,
        }
    }

    /// BUG-HUNT-2: did `who` install `id` for themselves alone (a private install's `owner`)?
    pub fn installed_by(&self, id: &str, who: &crate::Principal) -> bool {
        matches!(self.load_current(id), Ok(Some(cur)) if cur.owner.as_deref() == Some(who.uid.as_str()))
    }

    /// UR-5B: [`Self::installed`] without the private installs of other users. The owner with login off sees what it saw before.
    pub fn installed_for(&self, who: &crate::Principal) -> Result<Vec<InstalledApp>> {
        Ok(self.installed()?.into_iter().filter(|a| self.visible_to(&a.id, who)).collect())
    }

    /// UR-5B: refuse (as "not installed", so a private app's existence does not leak) when `who` may not see `id`.
    pub fn ensure_visible(&self, id: &str, who: &crate::Principal) -> Result<()> {
        if self.visible_to(id, who) { Ok(()) } else { Err(ArmoryError::NotInstalled(id.into())) }
    }

    /// The scope `who` may install `id` in (see [`Self::install_scoped`]); an error when none.
    pub fn install_scope(&self, id: &str, who: &crate::Principal) -> Result<InstallScope> {
        if who.holds("os.apps.install") {
            return Ok(InstallScope::System);
        }
        if !who.holds("os.apps.install.self") {
            return Err(ArmoryError::Denied(format!("user '{}' may not install apps (needs os.apps.install or os.apps.install.self)", who.uid)));
        }
        let entry = self.find(id)?;
        // TRUST-1: another source is not refused: the person accepts it (once per app and key).
        let fingerprint = trust::source_fingerprint(Some(&entry.app.public_key));
        if !self.is_os_key(&entry.app.public_key) && !self.accepted_source(id, &fingerprint) {
            return Err(ArmoryError::NeedsConfirm(Confirm::DifferentSource { id: id.into(), source: entry.source.clone(), fingerprint, powers: Vec::new() }));
        }
        Ok(InstallScope::Private(who.uid.to_string()))
    }

    /// REF-NEW-1: after a failed new install with nothing of the app left (no `current.json`), remove the folder
    /// the lock created. Call it with the app lock dropped.
    pub(crate) fn tidy_empty_app_dir(&self, id: &str) {
        if matches!(self.load_current(id), Ok(None)) {
            if let Ok(d) = self.paths.app_dir(id) {
                let _ = std::fs::remove_file(d.join("armory.lock"));
                let _ = std::fs::remove_dir(d);
            }
        }
    }

    /// REF-NEW-1: end a new install's transaction: commit (after the `commit` crash point) on success; on failure
    /// put the app back to absent and abort the journal entry.
    pub(crate) fn end_new<T>(&self, j: &Journal, tx: u64, id: &str, version: &str, r: Result<T>) -> Result<T> {
        match r {
            Ok(v) => {
                self.point("commit");
                j.commit(tx)?;
                self.sync_tools(id);
                Ok(v)
            }
            Err(e) => {
                self.undo_install(id, version);
                let _ = j.abort(tx, &e.to_string());
                Err(e)
            }
        }
    }

    /// REF-NEW-1: the steps of a new install after its package is downloaded and checked: place the files
    /// (`src` moved or copied into the version folder), write `Meta`, `Installed`, run the init, `Stopped`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn place_new(&self, j: &Journal, tx: u64, cur: &mut Current, src: &Path, manifest: &Manifest, channel: &str, place: Place) -> Result<()> {
        let id = manifest.id.as_str();
        let cur_path = self.paths.current_json(id)?;
        // OS-BIN-1: a tool name another app ships, or a tool file missing, refuses the install before anything is placed.
        crate::tools::check_package(&self.paths, manifest, &platform_key(), src)?;
        self.step(j, tx, "place")?;
        let vdir = self.paths.version_dir(id, &cur.version)?;
        remove_tree(&vdir)?;
        match place {
            Place::Move => std::fs::rename(src, &vdir)?,
            Place::Copy => super::folder::copy_tree(src, &vdir)?,
        }
        let custom = manifest.state.as_ref().and_then(|s| s.dir.get(std::env::consts::OS)).is_some_and(|d| !d.is_empty());
        let meta = Meta { state_schema: schema_of(manifest), custom_state_dir: custom, ..Meta::default_for(channel) };
        store::write_json(&meta_path(&self.paths, id)?, &meta)?;
        cur.transition(&cur_path, AppState::Installed)?;

        if let Some(init) = &manifest.init {
            self.step(j, tx, "init")?;
            cur.transition(&cur_path, AppState::Initialising)?;
            self.run_init(id, manifest, &vdir, &init.exec, &init.args)?;
        }
        cur.transition(&cur_path, AppState::Stopped)?;
        Ok(())
    }

    fn install_locked(&self, id: &str, channel: &str) -> Result<Installed> {
        if self.load_current(id)?.is_some() {
            return Err(ArmoryError::AlreadyInstalled(id.into()));
        }
        let entry = self.find(id)?;
        let (feed, _stale) = self.feed(&entry.app, channel)?;
        // APP-COMPAT-1: never a download this OS would refuse.
        self.check_feed_compat(id, &feed)?;
        let plat = self.plan(&entry.app, &feed)?;
        let (j, tx) = self.begin_tx(id, "install", &feed.version)?;
        let r = self.install_steps(&j, tx, &entry.app, &feed, &plat, channel).and_then(|done| {
            // APP-COMPAT-1: where it came from, and whether it is an OS-owned app.
            let path = meta_path(&self.paths, id)?;
            let mut meta = self.load_meta(id).unwrap_or(Meta::default_for(channel));
            meta.origin = Some(self.origin_of(&entry, &feed, &plat));
            meta.os_owned = self.is_os_key(&entry.app.public_key);
            store::write_json(&path, &meta)?;
            Ok(done)
        });
        self.end_new(&j, tx, id, &feed.version, r).map_err(|e| e.from_source(&entry.source))
    }

    fn install_steps(&self, j: &Journal, tx: u64, app: &battalion_app_api::CatalogApp, feed: &battalion_app_api::Feed, plat: &battalion_app_api::FeedPlatform, channel: &str) -> Result<Installed> {
        let id = app.id.as_str();
        let cur_path = self.paths.current_json(id)?;
        let key = app.public_key.trim().to_string();
        let mut cur = Current { version: feed.version.clone(), previous: None, state: AppState::Absent, public_key: key.clone(), owner: None };
        let (dir, manifest) = self.fetch_and_check(app, feed, plat, &key, None, "install", &[], &mut |step| {
            self.step(j, tx, step)?;
            match step {
                "download" => cur.transition(&cur_path, AppState::Downloading)?,
                "verify" => cur.transition(&cur_path, AppState::Verifying)?,
                _ => {}
            }
            Ok(())
        })?;
        self.place_new(j, tx, &mut cur, &dir, &manifest, channel, Place::Move)?;
        Ok(Installed { id: id.into(), version: feed.version.clone() })
    }

    /// COLL-SYNC-2: write the collection definitions of app `id`'s current version that are not kept yet. Nothing once removed.
    fn seed_collections(&self, id: &str) {
        let Ok(Some(cur)) = self.load_current(id) else { return };
        let Some(m) = self.installed_manifest(id, &cur.version) else { return };
        if let Ok(content) = self.paths.content_dir(id, &cur.version) {
            crate::collections::seed_definitions(&self.paths, &m, &content);
        }
    }

    /// COLL-SYNC-2: the collections the installed apps declare, as installed now.
    pub fn collections(&self) -> Result<std::collections::BTreeMap<String, crate::collections::Collection>> {
        let manifests: Vec<Manifest> = self.installed()?.iter().filter_map(|a| self.installed_manifest(&a.id, &a.version)).collect();
        Ok(crate::collections::registry(&manifests))
    }

    /// OS-BIN-1: the OS tools folder follows app `id`'s current version (its tools in, old ones out; none once removed). Called
    /// after install, update, rollback and remove. A failure here never undoes the app change: it is logged, and the next sync
    /// (the next change of that app) tries again.
    pub(crate) fn sync_tools(&self, id: &str) {
        self.seed_collections(id); // COLL-SYNC-2: this is the one step every change of an app's current version passes
        match crate::tools::sync(&self.paths, id, &platform_key()) {
            Ok(r) if !r.clashes.is_empty() => crate::oslog::line(format!("tools: {id}: left out (another app ships them): {:?}", r.clashes)),
            Ok(_) => {}
            Err(e) => crate::oslog::line(format!("tools: {id}: {e}")),
        }
    }

    /// Put an install back to "absent": the version folder, the sidecar, `current.json`.
    pub(crate) fn undo_install(&self, id: &str, version: &str) {
        if let Ok(v) = self.paths.version_dir(id, version) {
            let _ = remove_tree(&v);
        }
        if let Ok(p) = meta_path(&self.paths, id) {
            let _ = std::fs::remove_file(p);
        }
        if let Ok(p) = self.paths.current_json(id) {
            let _ = std::fs::remove_file(p);
        }
        let _ = remove_tree(&self.paths.staging().join(format!("{id}-{version}.dir")));
        let _ = std::fs::remove_file(self.paths.staging().join(format!("{id}-{version}.zip.part")));
    }

    /// Run the manifest's init part to its end, in the app's state folder. A failing or hanging
    /// init fails the install. REF-PROC-2: spawned like the worker (`process::spawn`): its own job, so a
    /// timeout ends everything it started; the OS's own `BATTALION_*` (and the manifest's `envScrub`)
    /// removed; its log rotated first.
    pub(crate) fn run_init(&self, id: &str, m: &Manifest, vdir: &Path, exec: &str, args: &[String]) -> Result<()> {
        let state_dir = state_dir_of(m, &self.paths, id).map_err(|e| ArmoryError::Init(e.to_string()))?;
        std::fs::create_dir_all(&state_dir)?;
        let log_path = self.paths.logs().join(format!("{id}-init.log"));
        let scrub = m.process_for(&platform_key()).map(|p| p.env_scrub.clone()).unwrap_or_default();
        let env_remove = crate::process::os_env_remove(&scrub);
        let mut env: Vec<(String, String)> = vec![
            (env::CONTRACT.into(), CONTRACT.to_string()),
            (env::APP_ID.into(), id.into()),
            (env::APP_VERSION.into(), m.version.clone()),
            (env::APP_DIR.into(), vdir.display().to_string()),
            (env::STATE_DIR.into(), state_dir.display().to_string()),
        ];
        crate::tools::apply_to_env(&self.paths, &mut env); // OS-BIN-1
        crate::appenv::apply(&self.paths, &state_dir, &mut env); // OS-ENV-1
        let rotate = crate::applog::Settings::load(&self.paths);
        // BOS-LINUX-EXEC-1: a package zipped on Windows records no execute bit; the manifest says this file is a program.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(meta) = std::fs::metadata(vdir.join(exec)) {
                let mode = meta.permissions().mode();
                std::fs::set_permissions(vdir.join(exec), std::fs::Permissions::from_mode(mode | 0o100 | ((mode & 0o444) >> 2)))?;
            }
        }
        let crate::process::Spawned { mut child, job } = crate::process::spawn(&crate::process::Spec {
            exe: &vdir.join(exec),
            args: args.iter().map(Into::into).collect(),
            cwd: vdir,
            env: &env,
            env_remove: &env_remove,
            log: &log_path,
            rotate: Some(&rotate),
            stdin_piped: false,
        })
        .map_err(|e| ArmoryError::Init(format!("could not run {exec}: {e}")))?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(self.settings.init_timeout_ms);
        loop {
            match child.try_wait()? {
                Some(s) if s.success() => return Ok(()),
                Some(s) => return Err(ArmoryError::Init(format!("{exec} exited with {s}; see {}", log_path.display()))),
                None if std::time::Instant::now() >= deadline => {
                    job.kill(); // the whole group, not only the direct child
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(ArmoryError::Init(format!("{exec} did not end within {} ms", self.settings.init_timeout_ms)));
                }
                None => std::thread::sleep(std::time::Duration::from_millis(20)),
            }
        }
    }
}

pub(crate) fn schema_of(m: &Manifest) -> u32 {
    m.state.as_ref().map_or(1, |s| s.schema)
}
