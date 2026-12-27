// SPDX-License-Identifier: MPL-2.0
//! The on-disk layout, per user, no admin. `BATTALION_HOME` overrides the root (every test uses it).
//!
//! ```text
//! <home>/os.json  installed.json  journal.jsonl  os.lock  logs/  catalog/  staging/
//! <home>/bin/                        OS-BIN-1: the OS tools folder (first on the BattalionOS Path): links into lib/
//! <home>/lib/<id>/                   OS-BIN-1: a package's tool files (the real files bin/ links to)
//! <home>/etc/  share/                OS-BIN-1: the OS's own config (etc/tools.json) and shared data
//! <home>/apps/<id>/<version>/        immutable package contents
//! <home>/apps/<id>/current.json      {version, previous, state, publicKey}
//! <home>/apps/<id>/app.lock          one writer per app
//! <home>/data/<id>/                  default state dir
//! <home>/webview/<id>/               per-app web view data
//! ```

use battalion_app_api::manifest::valid_id;
use std::path::{Path, PathBuf};

/// UR-1: the machine-scoped half of the layout (`docs/user-roles.md` 2.2). `Paths` is the name every caller still uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemPaths {
    root: PathBuf,
    /// UR-4: the person the user rows resolve for. `None` = the signed-in default (the owner): exactly the pre-UR-4 paths.
    /// Set only through [`SystemPaths::as_user`]; the system rows ignore it.
    user: Option<UserId>,
}
/// The name call sites use today; the same type as [`SystemPaths`].
pub type Paths = SystemPaths;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadAppId(pub String);
impl std::fmt::Display for BadAppId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "app id '{}' is not allowed", self.0)
    }
}
impl std::error::Error for BadAppId {}

/// UNIFY-6: which convention [`default_home_for`] follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeOs {
    /// `base` = `%LOCALAPPDATA%`.
    Windows,
    /// `base` = `$HOME`.
    MacOs,
    /// Linux and every other unix; `base` = `$HOME`.
    OtherUnix,
}

/// UNIFY-6 (owner Q3, `docs/unify.md` 8.1): the default home per OS. Windows `%LOCALAPPDATA%\SuperiorSoft\BattalionOS` (unchanged:
/// the owner's real home), macOS `~/Library/Application Support/BattalionOS` (the macOS convention; decided before the first mac
/// build, when no mac home existed, so nothing migrates), Linux `~/.local/share/BattalionOS`. Pure, so every OS's answer is
/// tested on any machine.
pub fn default_home_for(os: HomeOs, base: &Path) -> PathBuf {
    match os {
        HomeOs::Windows => base.join("SuperiorSoft").join("BattalionOS"),
        HomeOs::MacOs => base.join("Library").join("Application Support").join("BattalionOS"),
        HomeOs::OtherUnix => base.join(".local").join("share").join("BattalionOS"),
    }
}

impl SystemPaths {
    pub fn new(root: impl Into<PathBuf>) -> SystemPaths {
        SystemPaths { root: root.into(), user: None }
    }

    /// UR-4: the same home with the user rows ([`USER_ROWS`]: data, webview, run, ui-ports, windows, vault, sync, ssh, inbox)
    /// resolved for `uid`. The owner resolves exactly as an unscoped `Paths` (legacy or `users/owner`); any other user gets
    /// `users/<uid>/<row>`. The system rows (apps, os.json, keys, pc-repo, local-repos, ...) stay machine-wide.
    pub fn as_user(&self, uid: &UserId) -> SystemPaths {
        SystemPaths { root: self.root.clone(), user: if uid.is_owner() { None } else { Some(uid.clone()) } }
    }
    /// UR-4: the person the user rows resolve for (`owner` when unscoped).
    pub fn user(&self) -> UserId {
        self.user.clone().unwrap_or_else(UserId::owner)
    }
    /// UR-4: the machine-wide view (the user scope dropped).
    pub fn system(&self) -> SystemPaths {
        SystemPaths { root: self.root.clone(), user: None }
    }
    /// UR-4: where the supervisor keeps the run state (`current.json` state field) of app `id` for this scope. The owner keeps
    /// it in `apps/<id>/current.json` (unchanged); another user in `users/<uid>/run/<id>/state.json`, so two people running the
    /// same app never overwrite each other's state.
    pub fn run_state_json(&self, id: &str) -> Result<PathBuf, BadAppId> {
        match &self.user {
            None => self.current_json(id),
            Some(_) => {
                self.app(id)?;
                Ok(self.run_dir(id).join("state.json"))
            }
        }
    }

    /// `BATTALION_HOME` if set and non-empty, else [`Paths::default_home`].
    pub fn from_env() -> Option<Paths> {
        if let Some(h) = std::env::var_os(battalion_app_api::env::HOME).filter(|v| !v.is_empty()) {
            return Some(Paths::new(h));
        }
        Self::default_home()
    }

    /// SVC-APP-2: the home a start without `BATTALION_HOME` uses ([`default_home_for`] on this OS). The single-instance guard
    /// keys any other home by its folder too.
    pub fn default_home() -> Option<Paths> {
        #[cfg(windows)]
        let (os, base) = (HomeOs::Windows, std::env::var_os("LOCALAPPDATA"));
        #[cfg(target_os = "macos")]
        let (os, base) = (HomeOs::MacOs, std::env::var_os("HOME"));
        #[cfg(not(any(windows, target_os = "macos")))]
        let (os, base) = (HomeOs::OtherUnix, std::env::var_os("HOME"));
        let base = base.filter(|v| !v.is_empty())?;
        Some(Paths::new(default_home_for(os, Path::new(&base))))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn os_json(&self) -> PathBuf {
        self.root.join("os.json")
    }
    /// SERVER-SETUP-2: what `install.sh --domain` put in front of the OS's own https address (the domain it holds 80/443 for).
    pub fn front_json(&self) -> PathBuf {
        self.root.join("front.json")
    }
    /// UR-4B: the `user.json` of the person this scope resolves for (the owner when unscoped): the file the user sections
    /// ([`battalion_app_api::settings::USER_SECTIONS`]) are read from, over `os.json`, by `settings::section_for`.
    pub fn user_json(&self) -> PathBuf {
        UserPaths::new(self.system(), self.user()).user_json()
    }
    pub fn installed_json(&self) -> PathBuf {
        self.root.join("installed.json")
    }
    pub fn journal(&self) -> PathBuf {
        self.root.join("journal.jsonl")
    }
    /// Single-instance lock of the whole OS.
    pub fn os_lock(&self) -> PathBuf {
        self.root.join("os.lock")
    }
    /// UNIFY-6: the desktop's single-instance lock on macOS and Linux (held for the life of the running desktop; a second start
    /// that finds it held hands over through the local socket). Not `os.lock`: the user migration takes that one in the same
    /// process, and a file lock does not nest.
    pub fn instance_lock(&self) -> PathBuf {
        self.root.join("instance.lock")
    }
    /// The server's single-instance lock (`bos-server.lock` at the home root, beside `os.lock`: not in a user row, so a migration never touches or moves it).
    pub fn server_lock(&self) -> PathBuf {
        self.root.join("bos-server.lock")
    }
    /// The first-run setup token file (`run/setup-token`).
    pub fn setup_token(&self) -> PathBuf {
        self.root.join("run").join("setup-token")
    }
    /// A path given in settings: absolute stays as is, relative resolves under the home.
    pub fn resolve(&self, p: impl AsRef<Path>) -> PathBuf {
        self.root.join(p)
    }
    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }
    pub fn catalog_dir(&self) -> PathBuf {
        self.root.join("catalog")
    }
    pub fn staging(&self) -> PathBuf {
        self.root.join("staging")
    }
    pub fn bin(&self) -> PathBuf {
        self.root.join("bin")
    }
    /// OS-MODULES-3: where a module keeps its state across a restart, per module id and never per version.
    pub fn module_state(&self, id: &str) -> PathBuf {
        self.root.join("module-state").join(id).join("state.bin")
    }
    /// UR-6: where `uid`'s instance of a user-scoped module keeps its state. The owner keeps the place it always had
    /// (`module-state/<id>/state.bin`, so nothing moves and nothing is lost); another person gets `users/<uid>/module-state/<id>/state.bin`.
    pub fn module_state_for(&self, uid: &UserId, id: &str) -> PathBuf {
        if uid.is_owner() {
            self.module_state(id)
        } else {
            self.users_dir().join(uid.as_str()).join("module-state").join(id).join("state.bin")
        }
    }
    pub fn apps(&self) -> PathBuf {
        self.root.join("apps")
    }
    /// OS-BIN-1: the packages' tool files, one folder per app (`lib/<id>`).
    pub fn lib(&self) -> PathBuf {
        self.root.join("lib")
    }
    pub fn lib_dir(&self, id: &str) -> Result<PathBuf, BadAppId> {
        if valid_id(id) {
            Ok(self.lib().join(id))
        } else {
            Err(BadAppId(id.to_string()))
        }
    }
    /// OS-BIN-1: the OS's own configuration files.
    pub fn etc(&self) -> PathBuf {
        self.root.join("etc")
    }
    /// OS-BIN-1: data the OS shares between apps.
    pub fn share(&self) -> PathBuf {
        self.root.join("share")
    }

    // UR-1: every former `root().join(..)` site of the other crates lives here, named. No path changed.
    /// A file directly under the home, by name (the OS's own state files whose name is a constant of the module that owns it).
    pub fn system_file(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
    pub fn boot_json(&self) -> PathBuf {
        self.root.join("boot.json")
    }
    pub fn armory_trust_file(&self) -> PathBuf {
        self.root.join("armory-trust.json")
    }
    pub fn os_channel_file(&self) -> PathBuf {
        self.root.join("os-channel.json")
    }
    pub fn os_update_resume_file(&self) -> PathBuf {
        self.root.join("os-update-resume.json")
    }
    pub fn test_home_file(&self) -> PathBuf {
        self.root.join("test-home")
    }
    pub fn keys_dir(&self) -> PathBuf {
        self.root.join("keys")
    }
    /// UR-7: the sign-in secrets of each person, `keys/auth/<uid>/` (system: the machine's key area, never `users.json`).
    pub fn auth_dir(&self, uid: &UserId) -> PathBuf {
        self.keys_dir().join("auth").join(uid.as_str())
    }
    /// UR-7: the `password` provider's argon2id hash (a PHC string) of `uid`.
    pub fn auth_password_file(&self, uid: &UserId) -> PathBuf {
        self.auth_dir(uid).join("password")
    }
    pub fn local_repo_key_file(&self) -> PathBuf {
        self.keys_dir().join("local-repo.key")
    }
    pub fn local_repo_pub_file(&self) -> PathBuf {
        self.keys_dir().join("local-repo.pub")
    }
    pub fn pc_source_secret_file(&self, id: &str) -> PathBuf {
        self.keys_dir().join("pc-sources").join(format!("{id}.secret"))
    }
    pub fn local_repos_dir(&self) -> PathBuf {
        self.root.join("local-repos")
    }
    pub fn pc_repo_dir(&self) -> PathBuf {
        self.root.join("pc-repo")
    }
    /// PAIR-1: the paired computers (`peers.json`).
    pub fn peers_dir(&self) -> PathBuf {
        self.root.join("peers")
    }
    pub fn modules_dir(&self) -> PathBuf {
        self.root.join("modules")
    }
    pub fn modules_staging_dir(&self) -> PathBuf {
        self.root.join("modules-staging")
    }
    pub fn test_probe_dir(&self) -> PathBuf {
        self.root.join("test-probe")
    }
    pub fn tray_test_dir(&self) -> PathBuf {
        self.root.join("tray-test")
    }
    /// WEB-7: the telemetry folder (`<yyyy-mm-dd>.jsonl` minute rollups, `telemetry/mod.rs`).
    pub fn telemetry_dir(&self) -> PathBuf {
        self.root.join("telemetry")
    }
    pub fn state_dir(&self) -> PathBuf {
        self.root.join("state")
    }
    pub fn module_grants_file(&self) -> PathBuf {
        self.state_dir().join("module-grants.json")
    }
    pub fn open_with_file(&self) -> PathBuf {
        self.state_dir().join("open-with.json")
    }
    pub fn net_grants_file(&self) -> PathBuf {
        self.root.join("net").join("grants.json")
    }
    /// Shared tool data (`data/_tools/<name>`); the caller cleans `name`.
    pub fn tool_data_dir(&self, clean: &str) -> PathBuf {
        self.user_root().join("data").join("_tools").join(clean)
    }
    pub fn sync_dir(&self) -> PathBuf {
        self.user_root().join("sync")
    }
    /// Per-app run folder (token, dev copy). The id is not checked here: callers hand it over as they always did.
    pub fn run_dir(&self, id: &str) -> PathBuf {
        self.user_root().join("run").join(id)
    }
    pub fn windows_file(&self, app: &str) -> PathBuf {
        self.user_root().join("state").join("windows").join(format!("{app}.json"))
    }
    pub fn webview_os_dir(&self) -> PathBuf {
        self.user_root().join("webview-os")
    }
    pub fn ssh_dir(&self, app: &str) -> PathBuf {
        self.user_root().join("ssh").join(app)
    }
    pub fn vault_dir(&self) -> PathBuf {
        self.user_root().join("vault")
    }
    pub fn inbox_dir(&self) -> PathBuf {
        self.user_root().join("inbox")
    }
    /// UR-1: `users/` (the per-user trees, from UR-2 on), and the two registry files of `docs/user-roles.md` 2.3, 3.1.
    pub fn users_dir(&self) -> PathBuf {
        self.root.join("users")
    }
    pub fn users_json(&self) -> PathBuf {
        self.etc().join("users.json")
    }
    pub fn roles_json(&self) -> PathBuf {
        self.etc().join("roles.json")
    }
    /// UR-2: the migration's backups (`backup/user-migration-<ts>/`); the OS never deletes one by itself.
    pub fn backup_dir(&self) -> PathBuf {
        self.root.join("backup")
    }
    /// UR-2: true once the owner's data lives under `users/owner/` (the migration's commit point, `etc/users.json`, exists).
    pub fn users_migrated(&self) -> bool {
        self.users_json().is_file()
    }
    /// UR-2: the folder the user rows ([`USER_ROWS`]) of this home live in: `users/owner` once migrated, else the home itself
    /// (legacy mode: never migrated, or the migration was refused). Read from disk at each call, so every process on this home
    /// (the OS, `bos-app`) agrees, and a revert takes effect at once.
    pub fn user_root(&self) -> PathBuf {
        if let Some(uid) = &self.user {
            return self.users_dir().join(uid.as_str());
        }
        if self.users_migrated() { self.users_dir().join(OWNER_ID) } else { self.root.clone() }
    }
    /// UR-2: one user row at its legacy place (`<home>/<rel>`) and under the owner's folder (`users/owner/<rel>`).
    pub fn legacy_row(&self, rel: &str) -> PathBuf {
        rel.split('/').fold(self.root.clone(), |p, s| p.join(s))
    }
    pub fn owner_row(&self, rel: &str) -> PathBuf {
        rel.split('/').fold(self.users_dir().join(OWNER_ID), |p, s| p.join(s))
    }

    // Per app. The id is checked first: it becomes a folder name, so `..` never gets in.
    fn app(&self, id: &str) -> Result<PathBuf, BadAppId> {
        if valid_id(id) {
            Ok(self.apps().join(id))
        } else {
            Err(BadAppId(id.to_string()))
        }
    }
    pub fn app_dir(&self, id: &str) -> Result<PathBuf, BadAppId> {
        self.app(id)
    }
    pub fn version_dir(&self, id: &str, version: &str) -> Result<PathBuf, BadAppId> {
        if !battalion_app_api::Version::parse(version).is_some() {
            return Err(BadAppId(version.to_string()));
        }
        Ok(self.app(id)?.join(version))
    }
    pub fn current_json(&self, id: &str) -> Result<PathBuf, BadAppId> {
        Ok(self.app(id)?.join("current.json"))
    }
    pub fn app_lock(&self, id: &str) -> Result<PathBuf, BadAppId> {
        Ok(self.app(id)?.join("app.lock"))
    }
    /// Default state dir. A manifest that names its own `state.dir` overrides this; the OS never
    /// deletes a folder it did not create.
    pub fn data_dir(&self, id: &str) -> Result<PathBuf, BadAppId> {
        if valid_id(id) {
            Ok(self.user_root().join("data").join(id))
        } else {
            Err(BadAppId(id.to_string()))
        }
    }
    pub fn webview_dir(&self, id: &str) -> Result<PathBuf, BadAppId> {
        if valid_id(id) {
            Ok(self.user_root().join("webview").join(id))
        } else {
            Err(BadAppId(id.to_string()))
        }
    }

    /// The one page port of app `id`, kept between runs (`uiport::port_for`).
    pub fn ui_port_file(&self, id: &str) -> Result<PathBuf, BadAppId> {
        if valid_id(id) {
            Ok(self.user_root().join("ui-ports").join(id))
        } else {
            Err(BadAppId(id.to_string()))
        }
    }

    /// Create the fixed folders.
    pub fn ensure(&self) -> std::io::Result<()> {
        for d in [self.root.clone(), self.logs(), self.catalog_dir(), self.staging(), self.bin(), self.apps(), self.lib(), self.etc(), self.share()] {
            std::fs::create_dir_all(d)?;
        }
        Ok(())
    }
}

/// UR-2: the rows of `docs/user-roles.md` table 1 with scope "user", relative to the home (`/`-separated). The migration
/// moves each one to `users/owner/<row>`; the methods of these rows resolve through [`SystemPaths::user_root`]. Module state
/// stays where it is until UR-6 (scope per module); machine keys stay system.
pub const USER_ROWS: &[&str] = &["data", "webview", "webview-os", "ui-ports", "run", "state/windows", "vault", "sync", "ssh", "inbox"];

/// UR-1: a stable user slug (`valid_id` rules, never the display name, never reused). The first user is `owner`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct UserId(String);
pub const OWNER_ID: &str = "owner";
impl UserId {
    pub fn new(id: &str) -> Result<UserId, BadAppId> {
        if valid_id(id) { Ok(UserId(id.to_string())) } else { Err(BadAppId(id.to_string())) }
    }
    pub fn owner() -> UserId {
        UserId(OWNER_ID.to_string())
    }
    pub fn is_owner(&self) -> bool {
        self.0 == OWNER_ID
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl std::fmt::Display for UserId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// UR-1: one person's scope. UR-2: the rows resolve through [`SystemPaths::user_root`]: the legacy (machine-wide) path of
/// each row until the owner's data is migrated, `users/owner/<row>` after. Other users get their own folders in UR-4.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserPaths {
    pub system: SystemPaths,
    pub uid: UserId,
}
impl UserPaths {
    pub fn new(system: SystemPaths, uid: UserId) -> UserPaths {
        UserPaths { system, uid }
    }
    pub fn owner(system: SystemPaths) -> UserPaths {
        UserPaths { system, uid: UserId::owner() }
    }
    /// The folder of this person's own files from UR-2 on (`<home>/users/<uid>`).
    pub fn home(&self) -> PathBuf {
        self.system.users_dir().join(self.uid.as_str())
    }
    pub fn user_json(&self) -> PathBuf {
        self.home().join("user.json")
    }
    pub fn apps_json(&self) -> PathBuf {
        self.home().join("apps.json")
    }
    /// UR-4: the home scoped to this person; every user row below resolves through it.
    pub fn scoped(&self) -> SystemPaths {
        self.system.as_user(&self.uid)
    }
    pub fn data_dir(&self, id: &str) -> Result<PathBuf, BadAppId> {
        self.scoped().data_dir(id)
    }
    pub fn webview_dir(&self, id: &str) -> Result<PathBuf, BadAppId> {
        self.scoped().webview_dir(id)
    }
    pub fn run_dir(&self, id: &str) -> PathBuf {
        self.scoped().run_dir(id)
    }
    pub fn ui_port_file(&self, id: &str) -> Result<PathBuf, BadAppId> {
        self.scoped().ui_port_file(id)
    }
    pub fn windows_file(&self, app: &str) -> PathBuf {
        self.scoped().windows_file(app)
    }
    /// Where a SYSTEM-scoped module keeps its state (machine-wide).
    pub fn module_state(&self, id: &str) -> PathBuf {
        self.system.module_state(id)
    }
    /// UR-6: where this person's instance of a USER-scoped module keeps its state.
    pub fn user_module_state(&self, id: &str) -> PathBuf {
        self.system.module_state_for(&self.uid, id)
    }
    pub fn vault(&self) -> PathBuf {
        self.scoped().vault_dir()
    }
    pub fn sync(&self) -> PathBuf {
        self.scoped().sync_dir()
    }
    pub fn ssh(&self, app: &str) -> PathBuf {
        self.scoped().ssh_dir(app)
    }
    pub fn inbox(&self) -> PathBuf {
        self.scoped().inbox_dir()
    }
    pub fn webview_os(&self) -> PathBuf {
        self.scoped().webview_os_dir()
    }
    pub fn tool_data_dir(&self, clean: &str) -> PathBuf {
        self.scoped().tool_data_dir(clean)
    }
    /// UR-4 (owner question 3): the default Files root of a user other than the owner, inside the home. The owner keeps
    /// `fs.root` (or `~/BattalionOS Files`), which is never moved.
    pub fn files_dir(&self) -> PathBuf {
        self.home().join("Files")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ids_cannot_escape() {
        let p = Paths::new("/h");
        assert!(p.app_dir("..").is_err());
        assert!(p.app_dir("a/b").is_err());
        assert!(p.data_dir("A").is_err());
        assert!(p.version_dir("ok-app", "../x").is_err());
        assert!(p.version_dir("ok-app", "1.0.0").unwrap().ends_with("1.0.0"));
    }

    #[test]
    fn the_default_home_follows_each_os_convention() {
        // UNIFY-6 / Q3. Windows must never change (the owner's real home).
        let w = default_home_for(HomeOs::Windows, Path::new("C:\\Users\\u\\AppData\\Local"));
        assert_eq!(w, Path::new("C:\\Users\\u\\AppData\\Local").join("SuperiorSoft").join("BattalionOS"));
        let m = default_home_for(HomeOs::MacOs, Path::new("/Users/u"));
        assert_eq!(m, Path::new("/Users/u").join("Library").join("Application Support").join("BattalionOS"));
        let l = default_home_for(HomeOs::OtherUnix, Path::new("/home/u"));
        assert_eq!(l, Path::new("/home/u").join(".local").join("share").join("BattalionOS"));
    }

    #[cfg(windows)]
    #[test]
    fn the_windows_default_home_is_unchanged() {
        if let Some(base) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            assert_eq!(Paths::default_home().unwrap().root(), PathBuf::from(base).join("SuperiorSoft").join("BattalionOS"));
        }
    }
}

#[cfg(test)]
mod ur1_tests {
    use super::*;
    /// UR-1: every moved site resolves to the exact path the raw join gave, and the owner's `UserPaths` are the legacy paths.
    #[test]
    fn named_methods_equal_the_old_raw_joins() {
        let p = Paths::new("/h");
        let r = p.root().to_path_buf();
        assert_eq!(p.boot_json(), r.join("boot.json"));
        assert_eq!(p.armory_trust_file(), r.join("armory-trust.json"));
        assert_eq!(p.os_channel_file(), r.join("os-channel.json"));
        assert_eq!(p.os_update_resume_file(), r.join("os-update-resume.json"));
        assert_eq!(p.test_home_file(), r.join("test-home"));
        assert_eq!(p.local_repo_key_file(), r.join("keys").join("local-repo.key"));
        assert_eq!(p.local_repo_pub_file(), r.join("keys").join("local-repo.pub"));
        assert_eq!(p.pc_source_secret_file("x"), r.join("keys").join("pc-sources").join("x.secret"));
        assert_eq!(p.local_repos_dir(), r.join("local-repos"));
        assert_eq!(p.pc_repo_dir(), r.join("pc-repo"));
        assert_eq!(p.modules_dir(), r.join("modules"));
        assert_eq!(p.modules_staging_dir(), r.join("modules-staging"));
        assert_eq!(p.test_probe_dir(), r.join("test-probe"));
        assert_eq!(p.tray_test_dir(), r.join("tray-test"));
        assert_eq!(p.module_grants_file(), r.join("state").join("module-grants.json"));
        assert_eq!(p.open_with_file(), r.join("state").join("open-with.json"));
        assert_eq!(p.net_grants_file(), r.join("net").join("grants.json"));
        assert_eq!(p.tool_data_dir("t"), r.join("data").join("_tools").join("t"));
        assert_eq!(p.sync_dir(), r.join("sync"));
        assert_eq!(p.run_dir("a"), r.join("run").join("a"));
        assert_eq!(p.windows_file("a"), r.join("state").join("windows").join("a.json"));
        assert_eq!(p.webview_os_dir(), r.join("webview-os"));
        assert_eq!(p.ssh_dir("a"), r.join("ssh").join("a"));
        assert_eq!(p.vault_dir(), r.join("vault"));
        assert_eq!(p.inbox_dir(), r.join("inbox"));
        assert_eq!(p.system_file("os-key.json"), r.join("os-key.json"));
    }
    /// UR-4B: the owner with login off reads every user section as `os.json` alone gives it; a second user's override is
    /// applied, and an `os.json` lock wins over it.
    #[test]
    fn user_sections_read_through_the_principal_user_json() {
        use battalion_app_api::settings::{section, section_for, USER_SECTIONS};
        #[derive(serde::Deserialize, Default, Debug, PartialEq)]
        #[serde(default)]
        struct S {
            a: u32,
            b: u32,
        }
        let dir = tempfile::Builder::new().prefix("bos-ur4b-").tempdir().unwrap();
        let s = Paths::new(dir.path());
        let mut os = serde_json::Map::new();
        for k in USER_SECTIONS {
            os.insert(k.to_string(), serde_json::json!({"a": 1, "b": 2}));
        }
        os.insert("locks".into(), serde_json::json!(["fs.b"]));
        std::fs::write(s.os_json(), serde_json::to_vec(&os).unwrap()).unwrap();
        // owner, login off: a user.json with no overlay (as UR-2 writes it) changes nothing.
        let owner = s.as_user(&UserId::owner());
        std::fs::create_dir_all(owner.user_json().parent().unwrap()).unwrap();
        std::fs::write(owner.user_json(), br#"{"sections":{}}"#).unwrap();
        for k in USER_SECTIONS {
            assert_eq!(section_for::<S>(&owner.os_json(), Some(&owner.user_json()), k), section::<S>(&s.os_json(), k), "{k}");
        }
        // a second user: override applied; the locked fs.b keeps the system value.
        let bob = s.as_user(&UserId::new("bob").unwrap());
        assert_ne!(bob.user_json(), owner.user_json());
        std::fs::create_dir_all(bob.user_json().parent().unwrap()).unwrap();
        std::fs::write(bob.user_json(), br#"{"sections":{"windows":{"a":9},"fs":{"a":9,"b":9}}}"#).unwrap();
        assert_eq!(section_for::<S>(&bob.os_json(), Some(&bob.user_json()), "windows"), S { a: 9, b: 2 });
        assert_eq!(section_for::<S>(&bob.os_json(), Some(&bob.user_json()), "fs"), S { a: 9, b: 2 });
        assert_eq!(section_for::<S>(&bob.os_json(), Some(&bob.user_json()), "sync"), S { a: 1, b: 2 });
    }
    #[test]
    fn owner_user_paths_are_the_legacy_paths() {
        let s = Paths::new("/h");
        let u = UserPaths::owner(s.clone());
        assert_eq!(u.data_dir("my-app").unwrap(), s.data_dir("my-app").unwrap());
        assert_eq!(u.webview_dir("my-app").unwrap(), s.webview_dir("my-app").unwrap());
        assert_eq!(u.ui_port_file("my-app").unwrap(), s.ui_port_file("my-app").unwrap());
        assert_eq!(u.run_dir("my-app"), s.run_dir("my-app"));
        assert_eq!(u.module_state("m"), s.module_state("m"));
        assert_eq!(u.vault(), s.vault_dir());
        assert_eq!(u.sync(), s.sync_dir());
        assert_eq!(u.inbox(), s.inbox_dir());
        assert_eq!(u.user_json(), s.root().join("users").join("owner").join("user.json"));
        assert_eq!(s.users_json(), s.root().join("etc").join("users.json"));
    }
    #[test]
    fn user_id_is_a_valid_slug() {
        assert!(UserId::new("owner").unwrap().is_owner());
        assert!(UserId::new("..").is_err());
        assert!(UserId::new("A b").is_err());
        assert_eq!(UserId::new("sam-2").unwrap().to_string(), "sam-2");
    }
}
