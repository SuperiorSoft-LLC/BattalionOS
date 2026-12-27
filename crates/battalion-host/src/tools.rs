// SPDX-License-Identifier: MPL-2.0
//! OS-BIN-1: the BattalionOS Path, the OS's own search path for command-line tools. Knows no app and no tool by name.
//!
//! Linux first: the layout is an FHS-style tree under the OS home; Windows and macOS map onto it.
//!
//! ```text
//! BattalionOS Path = [<home>/bin (the OS tools folder, always first, cannot be removed), os.json path.folders...]
//! <home>/bin/<name>            -> ../lib/<app>/<file>    a symbolic link (Windows: <name>.cmd, a shim running it)
//! <home>/lib/<app>/<file>      the real file, copied from the package, executable (ELF or shebang script)
//! <home>/etc/tools.json        who placed each tool ({name: {app, version, file, target}})
//!
//! app.json cli: [{name, exec (the Linux file, primary), files.<platform | os>? (overrides)}]
//!   install / update / rollback  ── sync(app) ──>  lib/<app>/ + bin/ follow the current version
//!   remove                       ── sync(app) ──>  its tools and lib/<app> taken out
//!   a name another app owns      ── refused before anything is placed (ToolError::Clash)
//!
//! every process the OS starts (process::spawn: app workers, an install's init, and what they start)
//!   BOS_PATH = the BattalionOS Path (PATH syntax: ':' on Unix, ';' on Windows)
//!   PATH     = BOS_PATH + the PATH it would have had
//! app.json cli kind: cli (default) | mcp {transport: stdio, args}: an MCP server a host starts
//! apps: tools.find {name} -> {name, path, dir, app, target, kind, ...} | not_found;  tools.list -> {path, tools}   (bos.tools 1.0.0)
//! ```
//!
//! The Path is read from os.json at each start, so a change in Settings applies to the next process the OS starts, with no
//! restart. The person's own user PATH is never changed unless they turn on `path.outsideTerminals` ([`crate::userpath`]).

use crate::caps::{Caller, CapError, Capability};
use crate::state::{AppState, Current};
use crate::{store, Paths};
use battalion_app_api::manifest::{valid_id, CliKind, CliSpec, Manifest};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The os.json section of the BattalionOS Path.
pub const SECTION: &str = "path";

/// os.json `path`: the person's own folders (after the OS tools folder, in this order) and whether the OS tools folder is also
/// on the user PATH, for terminals the OS did not open.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PathSettings {
    pub folders: Vec<String>,
    pub outside_terminals: bool,
}

impl PathSettings {
    pub fn load(paths: &Paths) -> PathSettings {
        battalion_app_api::settings::section(&paths.os_json(), SECTION)
    }

    /// Write this as os.json `path`, every other section kept. A corrupt os.json is the person's file: refused, never overwritten.
    pub fn save(&self, paths: &Paths) -> Result<(), ToolError> {
        let mut os: Value = match store::read_json(&paths.os_json()) {
            Ok(v) => v.unwrap_or_else(|| json!({})),
            Err(e) => return Err(ToolError::Settings(format!("os.json is unreadable, left as it was: {e}"))),
        };
        let obj = os.as_object_mut().ok_or_else(|| ToolError::Settings("os.json is not an object".into()))?;
        obj.insert(SECTION.into(), serde_json::to_value(self).map_err(|e| ToolError::Settings(e.to_string()))?);
        paths.ensure().map_err(io)?;
        store::write_json(&paths.os_json(), &os).map_err(io)
    }

    /// The folders kept: absolute, not the OS tools folder, each once (in their first place).
    pub fn cleaned(&self, paths: &Paths) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for f in &self.folders {
            let f = f.trim();
            if f.is_empty() || !Path::new(f).is_absolute() || same_dir(Path::new(f), &paths.bin()) || out.iter().any(|o| same_dir(Path::new(o), Path::new(f))) {
                continue;
            }
            out.push(f.to_string());
        }
        out
    }
}

/// Why a Path or tool operation was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolError {
    /// Another app already ships a tool of this name.
    Clash { name: String, owner: String },
    /// OS-ENV-1: another installed app already exports a variable of this name (`exports.env`).
    ExportClash { name: String, owner: String },
    /// A folder the person gave is not usable (the text says why).
    BadFolder(String),
    /// The OS tools folder is not the person's to remove or move.
    OsFolder,
    Settings(String),
    Io(String),
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ToolError::Clash { name, owner } => write!(f, "the command '{name}' is already provided by app '{owner}'; remove that app first, or ask the app's maker to rename its command"),
            ToolError::ExportClash { name, owner } => write!(f, "the variable '{name}' is already exported by app '{owner}'; remove that app first, or ask the app's maker to rename its variable"),
            ToolError::BadFolder(m) => write!(f, "{m}"),
            ToolError::OsFolder => write!(f, "the OS tools folder is always on the BattalionOS Path; it cannot be removed or moved"),
            ToolError::Settings(m) => write!(f, "{m}"),
            ToolError::Io(m) => write!(f, "{m}"),
        }
    }
}
impl std::error::Error for ToolError {}

fn io(e: std::io::Error) -> ToolError {
    ToolError::Io(e.to_string())
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let s = p.to_string_lossy().replace('\\', "/");
        let s = s.trim_end_matches('/').to_string();
        if cfg!(windows) { s.to_ascii_lowercase() } else { s }
    };
    norm(a) == norm(b)
}

// ---- the Path ----------------------------------------------------------------------------------------------------------------

/// The BattalionOS Path in order: the OS tools folder, then the person's folders.
pub fn os_path(paths: &Paths) -> Vec<PathBuf> {
    let mut out = vec![paths.bin()];
    out.extend(PathSettings::load(paths).cleaned(paths).into_iter().map(PathBuf::from));
    out
}

/// `front` then every entry of `base` not already in it, as one PATH value.
pub fn join_path(front: &[PathBuf], base: Option<&std::ffi::OsStr>) -> OsString {
    let mut all: Vec<PathBuf> = front.to_vec();
    if let Some(b) = base {
        for p in std::env::split_paths(b) {
            if !p.as_os_str().is_empty() && !all.iter().any(|a| same_dir(a, &p)) {
                all.push(p);
            }
        }
    }
    std::env::join_paths(&all).unwrap_or_else(|_| {
        // A folder holding the separator cannot be on a PATH; leave the person's folders out rather than break every start.
        std::env::join_paths(front.iter().take(1).chain(base.map(|b| std::env::split_paths(b).collect::<Vec<_>>()).unwrap_or_default().iter())).unwrap_or_default()
    })
}

/// The PATH every process the OS starts gets: the BattalionOS Path in front of `base` (the PATH it would have had: the app's own
/// `PATH` when its manifest sets one, else the OS's).
pub fn path_value(paths: &Paths, base: Option<&std::ffi::OsStr>) -> String {
    join_path(&os_path(paths), base).to_string_lossy().into_owned()
}

/// The BattalionOS Path as one value in PATH syntax (`:` on Unix, `;` on Windows): what `BOS_PATH` holds.
pub fn bos_path(paths: &Paths) -> String {
    join_path(&os_path(paths), None).to_string_lossy().into_owned()
}

/// Give `env` (the variables a process is started with on top of the inherited ones) `BOS_PATH`, and put the BattalionOS Path in
/// front of its `PATH`: an existing `PATH` entry there is the base, else the OS's own PATH. The name keeps the case Windows uses
/// (`Path`).
pub fn apply_to_env(paths: &Paths, env: &mut Vec<(String, String)>) {
    env.retain(|(k, _)| k != battalion_app_api::env::BOS_PATH);
    env.push((battalion_app_api::env::BOS_PATH.into(), bos_path(paths)));
    let at = env.iter().position(|(k, _)| k.eq_ignore_ascii_case("PATH"));
    let inherited = std::env::var_os("PATH");
    let base: Option<OsString> = at.map(|i| OsString::from(env[i].1.clone())).or(inherited);
    let value = path_value(paths, base.as_deref());
    match at {
        Some(i) => env[i].1 = value,
        None => env.push((path_var_name(), value)),
    }
}

/// The name the OS's own PATH variable has here (`Path` on most Windows machines).
fn path_var_name() -> String {
    std::env::vars_os().filter_map(|(k, _)| k.into_string().ok()).find(|k| k.eq_ignore_ascii_case("PATH")).unwrap_or_else(|| "PATH".into())
}

// ---- tools of apps -----------------------------------------------------------------------------------------------------------

/// One tool the OS placed: which app (and version) it came from, its entry in the OS tools folder (`file`: `<name>`, a link, on
/// Unix; `<name>.cmd`, a shim, on Windows) and its real file under `lib/<app>/` (`target`, `/`-separated, as in the package).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolRecord {
    pub app: String,
    pub version: String,
    pub file: String,
    pub target: String,
    /// `cli` or `mcp` (the manifest entry's `kind`).
    #[serde(default, skip_serializing_if = "CliKind::is_cli")]
    pub kind: CliKind,
    /// `mcp` only: the transport (`stdio`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// `mcp` only: the arguments the server is started with.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
}

/// `<home>/etc/tools.json`: tool name -> who placed it.
pub fn records(paths: &Paths) -> BTreeMap<String, ToolRecord> {
    store::read_json(&tools_json(paths)).ok().flatten().unwrap_or_default()
}

fn tools_json(paths: &Paths) -> PathBuf {
    paths.etc().join("tools.json")
}

/// The tools `manifest` ships on `platform`: (name, file in the package).
/// On Windows only a file Windows can start is a tool (`.exe`, `.com`, `.cmd`, `.bat`, `.ps1`): a Linux-first package whose primary
/// file is an ELF binary or a shebang script, with no Windows override, has no such tool on Windows (the app still installs).
pub fn planned(manifest: &Manifest, platform: &str) -> Vec<(String, String)> {
    let windows = platform.starts_with("windows");
    manifest
        .cli
        .iter()
        .filter_map(|c| c.file_for(platform).map(|f| (c.name.clone(), f.replace('\\', "/"))))
        .filter(|(_, f)| !windows || launcher(f).is_some())
        .collect()
}

/// How Windows starts a tool file, by its extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Launcher {
    /// `.exe`, `.com`: a hard link `bin/<name>.exe` to the real file, so `CreateProcess` (and every program that starts a bare name
    /// through it: Rust's `Command`, .NET, Node) finds it, as do cmd and PowerShell.
    Exe,
    /// `.cmd`, `.bat`: a `bin/<name>.cmd` shim that `call`s it.
    Batch,
    /// `.ps1`: a `bin/<name>.cmd` shim that runs it with Windows PowerShell (no profile, the script's own execution policy bypassed).
    PowerShell,
}

/// The launcher of package file `file` on Windows; `None` when Windows cannot start it.
pub fn launcher(file: &str) -> Option<Launcher> {
    let ext = Path::new(file).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase)?;
    match ext.as_str() {
        "exe" | "com" => Some(Launcher::Exe),
        "cmd" | "bat" => Some(Launcher::Batch),
        "ps1" => Some(Launcher::PowerShell),
        _ => None,
    }
}

/// Refuse `manifest` when one of its tools has a name another installed app already ships, or (OS-ENV-1) it exports a variable
/// another installed app already exports. Asked before anything is placed.
pub fn check_clash(paths: &Paths, manifest: &Manifest, platform: &str) -> Result<(), ToolError> {
    if let Some((name, owner)) = crate::appenv::export_clash(paths, manifest) {
        return Err(ToolError::ExportClash { name, owner });
    }
    let recs = records(paths);
    for (name, _) in planned(manifest, platform) {
        if let Some(r) = recs.get(&name).filter(|r| r.app != manifest.id) {
            return Err(ToolError::Clash { name, owner: r.app.clone() });
        }
    }
    Ok(())
}

/// Before a package is placed: its tools clash with no other app's ([`check_clash`]) and each file it names for `platform` is in
/// the package folder `dir`.
pub fn check_package(paths: &Paths, manifest: &Manifest, platform: &str, dir: &Path) -> Result<(), ToolError> {
    check_clash(paths, manifest, platform)?;
    for (name, f) in planned(manifest, platform) {
        if !dir.join(&f).is_file() {
            return Err(ToolError::Io(format!("the command '{name}' names {f}, which is not in the package")));
        }
    }
    Ok(())
}

/// What [`sync`] did for one app.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SyncReport {
    pub placed: Vec<String>,
    pub removed: Vec<String>,
    /// Names another app owns: left as they are.
    pub clashes: Vec<String>,
}

/// Make `lib/<id>/` and the OS tools folder hold exactly the tools of app `id`'s current version (none when it is not installed):
/// its old tools out, its current ones in. Install, update, rollback and remove each end with this, so both follow `current.json`.
pub fn sync(paths: &Paths, id: &str, platform: &str) -> Result<SyncReport, ToolError> {
    let lib = paths.lib_dir(id).map_err(|e| ToolError::Io(e.to_string()))?;
    let mut recs = records(paths);
    let current = Current::load(&paths.current_json(id).map_err(|e| ToolError::Io(e.to_string()))?).map_err(io)?.filter(|c| !matches!(c.state, AppState::Absent | AppState::Removing));
    let (version, dir, wanted, specs) = match &current {
        Some(c) => {
            let dir = paths.content_dir(id, &c.version).map_err(|e| ToolError::Io(e.to_string()))?;
            let m = std::fs::read_to_string(dir.join("app.json")).ok().and_then(|t| serde_json::from_str::<Manifest>(&t).ok());
            let specs: BTreeMap<String, CliSpec> = m.as_ref().map(|m| m.cli.iter().map(|c| (c.name.clone(), c.clone())).collect()).unwrap_or_default();
            (c.version.clone(), dir, m.map(|m| planned(&m, platform)).unwrap_or_default(), specs)
        }
        None => (String::new(), PathBuf::new(), Vec::new(), BTreeMap::new()),
    };
    // A dev app's files are rebuilt under the same version: its tools are always placed again.
    let dev = crate::dev::load(paths, id).is_some();
    let bin = paths.bin();
    std::fs::create_dir_all(&bin).map_err(io)?;
    let mut report = SyncReport::default();
    // Out: every tool of this app that is not wanted any more, or comes from another version.
    let mine: Vec<(String, ToolRecord)> = recs.iter().filter(|(_, r)| r.app == id).map(|(n, r)| (n.clone(), r.clone())).collect();
    for (name, r) in mine {
        let keep = !dev && r.version == version && wanted.iter().any(|(n, f)| *n == name && *f == r.target) && entry_present(&bin.join(&r.file));
        if !keep {
            remove_tool(&bin.join(&r.file)).map_err(io)?;
            remove_tool(&lib.join(&r.target)).map_err(io)?;
            recs.remove(&name);
            if !wanted.iter().any(|(n, _)| *n == name) {
                report.removed.push(name);
            }
        }
    }
    // In: each wanted tool not owned by another app: the real file under lib/<id>/, then its entry in bin/.
    for (name, f) in &wanted {
        if let Some(r) = recs.get(name) {
            if r.app != id {
                report.clashes.push(name.clone());
            }
            continue; // another app's, or already placed from this version
        }
        let src = dir.join(f);
        // A dev folder's command may not be built yet (install refuses such a package up front): left out, the others are placed.
        if dev && !src.is_file() {
            crate::oslog::line(format!("tools: {id}: the command '{name}' is not built yet ({})", src.display()));
            continue;
        }
        let real = lib.join(f);
        let fail = |e: std::io::Error| ToolError::Io(format!("could not place the command '{name}' from {}: {e}", src.display()));
        if let Some(parent) = real.parent() {
            std::fs::create_dir_all(parent).map_err(fail)?;
        }
        place_tool(&src, &real).map_err(fail)?;
        let file = entry_name(name, f);
        link_tool(&bin.join(&file), id, f).map_err(fail)?;
        let spec = specs.get(name);
        let kind = spec.map(|c| c.kind).unwrap_or_default();
        recs.insert(name.clone(), ToolRecord { app: id.into(), version: version.clone(), file, target: f.clone(), kind, transport: spec.and_then(|c| c.mcp_transport()).map(str::to_string), args: spec.filter(|_| kind == CliKind::Mcp).map(|c| c.args.clone()).unwrap_or_default() });
        report.placed.push(name.clone());
    }
    prune_empty(&lib);
    std::fs::create_dir_all(paths.etc()).map_err(io)?;
    store::write_json(&tools_json(paths), &recs).map_err(io)?;
    Ok(report)
}

/// At OS start: [`sync`] every app that has a folder, and every app a record names (a crash between an app change and its sync,
/// an app removed by hand). Answers the apps that failed, with why.
pub fn sync_all(paths: &Paths, platform: &str) -> Vec<(String, String)> {
    let mut ids: Vec<String> = std::fs::read_dir(paths.apps()).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok()).filter(|n| valid_id(n)).collect();
    ids.extend(records(paths).into_values().map(|r| r.app));
    ids.sort();
    ids.dedup();
    ids.into_iter().filter_map(|id| sync(paths, &id, platform).err().map(|e| (id, e.to_string()))).collect()
}

/// The entry of tool `name` (package file `target`) in the OS tools folder: `<name>` (a symbolic link) on Unix; on Windows
/// `<name>.exe` (a hard link) for a program, else `<name>.cmd` (a shim).
fn entry_name(name: &str, target: &str) -> String {
    if !cfg!(windows) {
        return name.to_string();
    }
    match launcher(target) {
        Some(Launcher::Exe) => format!("{name}.exe"),
        _ => format!("{name}.cmd"),
    }
}

/// The entry exists (a link counts even when its target is gone: it is replaced the same way).
fn entry_present(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

/// Make `entry` run `lib/<id>/<target>`. Unix: a relative symbolic link `../lib/<id>/<target>` (a copy where the file system has
/// no links). Windows: a program gets a hard link (both live under the OS home, so on one volume; a copy otherwise); a script a
/// `.cmd` shim that runs it with every argument and hands back its exit code.
fn link_tool(entry: &Path, id: &str, target: &str) -> std::io::Result<()> {
    if entry_present(entry) {
        remove_tool(entry)?;
    }
    #[cfg(unix)]
    {
        let rel = PathBuf::from("..").join("lib").join(id).join(target);
        match std::os::unix::fs::symlink(&rel, entry) {
            Ok(()) => Ok(()),
            Err(_) => std::fs::copy(entry.parent().unwrap_or(Path::new(".")).join(&rel), entry).map(|_| ()),
        }
    }
    #[cfg(windows)]
    {
        if launcher(target) == Some(Launcher::Exe) {
            let real = entry.parent().unwrap_or(Path::new(".")).join("..").join("lib").join(id).join(target);
            return match std::fs::hard_link(&real, entry) {
                Ok(()) => Ok(()),
                Err(_) => std::fs::copy(&real, entry).map(|_| ()),
            };
        }
        crate::store::write_atomic(entry, shim(id, target).as_bytes())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (entry, id, target);
        Err(std::io::Error::other("no tool links on this platform"))
    }
}

/// The Windows `.cmd` shim of `lib/<id>/<target>`, quoted so a home with spaces (`BattalionOS Files`) works: a batch target is
/// `call`ed (so the shim's caller gets control back), a `.ps1` runs in Windows PowerShell, anything else directly. `%~dp0` is the
/// OS tools folder, so the shim keeps working when the OS home moves. `%*` passes every argument as typed; the exit code is the
/// tool's.
pub fn shim(id: &str, target: &str) -> String {
    let t = target.replace('/', "\\");
    let real = format!("\"%~dp0..\\lib\\{id}\\{t}\"");
    match launcher(target) {
        Some(Launcher::Batch) => format!("@call {real} %*\r\n"),
        Some(Launcher::PowerShell) => format!("@powershell.exe -NoLogo -NoProfile -ExecutionPolicy Bypass -File {real} %*\r\n"),
        _ => format!("@{real} %*\r\n"),
    }
}

/// Copy `src` to `dst` through a temporary file, executable on Unix. A tool that is running cannot be replaced on Windows, but it can
/// be renamed: the old file is moved aside first (and deleted when it can be).
fn place_tool(src: &Path, dst: &Path) -> std::io::Result<()> {
    if !src.is_file() {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "the package has no such file"));
    }
    let tmp = dst.with_file_name(format!(".{}.new", dst.file_name().and_then(|n| n.to_str()).unwrap_or("tool")));
    let _ = std::fs::remove_file(&tmp);
    std::fs::copy(src, &tmp)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
    }
    if entry_present(dst) {
        remove_tool(dst)?;
    }
    std::fs::rename(&tmp, dst)
}

/// Take a file or link out. A running tool (Windows keeps its file) is renamed aside and deleted on a later sync.
fn remove_tool(p: &Path) -> std::io::Result<()> {
    sweep_aside(p.parent().unwrap_or(Path::new(".")));
    match std::fs::remove_file(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => {
            let aside = p.with_file_name(format!(".{}.old-{}", p.file_name().and_then(|n| n.to_str()).unwrap_or("tool"), std::process::id()));
            std::fs::rename(p, &aside)
        }
    }
}

fn sweep_aside(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if n.starts_with('.') && n.contains(".old-") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Remove the empty folders under `dir`, and `dir` itself when it ends up empty (a removed app leaves no `lib/<id>`).
fn prune_empty(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            prune_empty(&e.path());
        }
    }
    let _ = std::fs::remove_dir(dir); // only succeeds when empty
}

// ---- finding tools -----------------------------------------------------------------------------------------------------------

/// One tool on the BattalionOS Path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tool {
    pub name: String,
    pub path: String,
    pub dir: String,
    /// The app that placed it (tools of the OS tools folder only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// The real file a tool of the OS tools folder runs (`<home>/lib/<app>/...`): the entry is a link or a shim to it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// An earlier folder has a tool of the same name: this one is never found by its bare name.
    pub shadowed: bool,
    /// `cli` (a command; every tool of the person's own folders) or `mcp` (an MCP server an app ships).
    pub kind: CliKind,
    /// `mcp` only: the transport (`stdio`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// `mcp` only: how a host starts the server: `command` (the resolved program), `args` (with the manifest's own) and `env` (to
    /// set on top of the host's: `BOS_PATH`, and the BattalionOS Path in front of `PATH`). See [`launch`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<BTreeMap<String, String>>,
}

impl Tool {
    /// A tool at `path` in folder `dir`; `rec`: what the OS recorded when it placed it (tools of the OS tools folder only).
    fn new(paths: &Paths, name: String, path: &Path, dir: &Path, rec: Option<&ToolRecord>, shadowed: bool) -> Tool {
        let (app, target) = owner(paths, rec);
        let mut t = Tool { name, path: path.display().to_string(), dir: dir.display().to_string(), app, target, shadowed, kind: CliKind::Cli, transport: None, command: None, args: Vec::new(), env: None };
        if let (Some(r), Some(real)) = (rec.filter(|r| r.kind == CliKind::Mcp), t.target.clone()) {
            let (command, args) = launch(&real, &r.args);
            t.kind = CliKind::Mcp;
            t.transport = Some(r.transport.clone().unwrap_or_else(|| "stdio".into()));
            t.command = Some(command);
            t.args = args;
            t.env = Some(launch_env(paths));
        }
        t
    }
}

/// How a host starts the MCP server whose real file is `real` with the manifest's `args`: `(command, args)`. Unix: the file itself
/// (executable; ELF or shebang). Windows, by its extension: an `.exe`/`.com` or a `.cmd`/`.bat` itself (hosts that start batch files
/// directly do: Rust's `Command`, cross-spawn), a `.ps1` through Windows PowerShell (`-File`, so its arguments arrive as given).
pub fn launch(real: &str, args: &[String]) -> (String, Vec<String>) {
    if cfg!(windows) && launcher(real) == Some(Launcher::PowerShell) {
        let ps = std::env::var("SystemRoot").map(|r| format!(r"{r}\System32\WindowsPowerShell\v1.0\powershell.exe")).unwrap_or_else(|_| "powershell.exe".into());
        let mut a: Vec<String> = ["-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", real].iter().map(|s| s.to_string()).collect();
        a.extend(args.iter().cloned());
        return (ps, a);
    }
    (real.to_string(), args.to_vec())
}

/// The variables a host sets for a server it starts: `BOS_PATH`, and the BattalionOS Path in front of the host's `PATH` (under the
/// name this OS uses for it: `Path` on Windows).
pub fn launch_env(paths: &Paths) -> BTreeMap<String, String> {
    let mut env = Vec::new();
    apply_to_env(paths, &mut env);
    env.into_iter().collect()
}

/// The extensions Windows runs by bare name (`PATHEXT`, lower case); one empty entry elsewhere.
fn run_exts() -> Vec<String> {
    if cfg!(windows) {
        let v = std::env::var("PATHEXT").unwrap_or_default();
        let mut l: Vec<String> = v.split(';').map(|e| e.trim().to_ascii_lowercase()).filter(|e| e.starts_with('.') && e.len() > 1).collect();
        if l.is_empty() {
            l = [".com", ".exe", ".bat", ".cmd"].iter().map(|s| s.to_string()).collect();
        }
        l
    } else {
        vec![String::new()]
    }
}

/// The bare name of `file` when it is a runnable tool here.
fn tool_name(file: &Path, exts: &[String]) -> Option<String> {
    let name = file.file_name()?.to_str()?;
    if name.starts_with('.') || !file.is_file() {
        return None;
    }
    if cfg!(windows) {
        let lower = name.to_ascii_lowercase();
        let ext = exts.iter().find(|e| lower.ends_with(e.as_str()))?;
        Some(name[..name.len() - ext.len()].to_string())
    } else {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if std::fs::metadata(file).ok()?.permissions().mode() & 0o111 == 0 {
                return None;
            }
        }
        Some(name.to_string())
    }
}

/// The app and the real file of a tool of the OS tools folder.
fn owner(paths: &Paths, rec: Option<&ToolRecord>) -> (Option<String>, Option<String>) {
    match rec {
        Some(r) => (Some(r.app.clone()), paths.lib_dir(&r.app).ok().map(|l| l.join(native(&r.target)).display().to_string())),
        None => (None, None),
    }
}

/// A `/`-separated package path with this platform's separators (`tools\x.exe` on Windows).
fn native(rel: &str) -> PathBuf {
    rel.split('/').filter(|s| !s.is_empty()).collect()
}

/// Every tool on the BattalionOS Path, folder by folder in Path order.
pub fn list(paths: &Paths) -> Vec<Tool> {
    let recs = records(paths);
    let exts = run_exts();
    let bin = paths.bin();
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for dir in os_path(paths) {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut here: Vec<(String, PathBuf)> = rd.flatten().filter_map(|e| tool_name(&e.path(), &exts).map(|n| (n, e.path()))).collect();
        here.sort();
        for (name, p) in here {
            let key = if cfg!(windows) { name.to_ascii_lowercase() } else { name.clone() };
            let shadowed = seen.contains(&key);
            if !shadowed {
                seen.push(key);
            }
            let rec = if same_dir(&dir, &bin) { recs.get(&name).filter(|r| p.file_name().is_some_and(|f| f.to_string_lossy() == r.file)) } else { None };
            out.push(Tool::new(paths, name, &p, &dir, rec, shadowed));
        }
    }
    out
}

/// The tools of one kind ([`list`] filtered): `Some(CliKind::Mcp)` answers every MCP server with what starts it.
pub fn list_kind(paths: &Paths, kind: Option<CliKind>) -> Vec<Tool> {
    list(paths).into_iter().filter(|t| kind.is_none_or(|k| t.kind == k)).collect()
}

/// The tool a process the OS starts runs when it types `name`: the first match on the BattalionOS Path.
pub fn find(paths: &Paths, name: &str) -> Option<Tool> {
    if name.is_empty() || name.contains(['/', '\\', ':', '\0']) || name.starts_with('.') {
        return None;
    }
    let recs = records(paths);
    let exts = run_exts();
    let bin = paths.bin();
    for dir in os_path(paths) {
        let mut cands: Vec<PathBuf> = Vec::new();
        if cfg!(windows) {
            let lower = name.to_ascii_lowercase();
            if exts.iter().any(|e| lower.ends_with(e.as_str())) {
                cands.push(dir.join(name));
            }
            cands.extend(exts.iter().map(|e| dir.join(format!("{name}{e}"))));
        } else {
            cands.push(dir.join(name));
        }
        for p in cands {
            if let Some(n) = tool_name(&p, &exts) {
                let rec = if same_dir(&dir, &bin) { recs.get(&n) } else { None };
                return Some(Tool::new(paths, n, &p, &dir, rec, false));
            }
        }
    }
    None
}

// ---- the Settings page -------------------------------------------------------------------------------------------------------

/// One folder of the BattalionOS Path as Settings shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Folder {
    pub path: String,
    /// The OS tools folder: always first, never removed.
    pub os: bool,
    pub exists: bool,
    pub tools: Vec<Tool>,
}

/// The Path page: every folder with its tools, and the outside-terminals switch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PathView {
    pub folders: Vec<Folder>,
    pub outside_terminals: bool,
}

pub fn view(paths: &Paths) -> PathView {
    let all = list(paths);
    let bin = paths.bin();
    let folders = os_path(paths)
        .into_iter()
        .map(|d| {
            let ds = d.display().to_string();
            Folder { os: same_dir(&d, &bin), exists: d.is_dir(), tools: all.iter().filter(|t| t.dir == ds).cloned().collect(), path: ds }
        })
        .collect();
    PathView { folders, outside_terminals: PathSettings::load(paths).outside_terminals }
}

/// Settings: the person's folders, in this order (the OS tools folder is not among them: it is always first). Each must be an
/// absolute folder that exists.
pub fn set_folders(paths: &Paths, folders: &[String]) -> Result<PathView, ToolError> {
    let mut st = PathSettings::load(paths);
    let mut clean: Vec<String> = Vec::new();
    for f in folders {
        let f = f.trim();
        if f.is_empty() {
            continue;
        }
        let p = Path::new(f);
        if same_dir(p, &paths.bin()) {
            return Err(ToolError::OsFolder);
        }
        if !p.is_absolute() {
            return Err(ToolError::BadFolder(format!("'{f}' is not a full folder path")));
        }
        if std::env::join_paths([p]).is_err() {
            return Err(ToolError::BadFolder(format!("'{f}' holds a character a PATH cannot carry")));
        }
        if !p.is_dir() {
            return Err(ToolError::BadFolder(format!("'{f}' is not a folder on this device")));
        }
        if !clean.iter().any(|c| same_dir(Path::new(c), p)) {
            clean.push(f.to_string());
        }
    }
    st.folders = clean;
    st.save(paths)?;
    Ok(view(paths))
}

// ---- the capability ----------------------------------------------------------------------------------------------------------

/// `tools.*` (bos.tools 1.0.0), for every app, from its process part and its page: `tools.find {name}` answers the tool a process
/// the OS starts would run for that bare name (`not_found` otherwise); `tools.list {kind?}` answers the Path and every tool on it
/// (`kind`: `cli` or `mcp`; each MCP server with `command`, `args` and `env` to start it).
pub struct ToolsCap {
    paths: Paths,
}

impl ToolsCap {
    pub fn new(paths: Paths) -> ToolsCap {
        ToolsCap { paths }
    }
}

impl Capability for ToolsCap {
    fn prefix(&self) -> &'static str {
        "tools."
    }
    fn permission(&self) -> Option<&'static str> {
        None
    }
    fn call(&self, _caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        match cmd {
            "tools.find" => {
                let name = args.get("name").and_then(Value::as_str).ok_or_else(|| CapError::bad_args("'name' (the command's bare name) is needed"))?;
                match find(&self.paths, name) {
                    Some(t) => Ok(serde_json::to_value(t).unwrap_or(Value::Null)),
                    None => Err(CapError::new("not_found", format!("no command '{name}' on the BattalionOS Path"))),
                }
            }
            "tools.list" => {
                let kind = match args.get("kind").and_then(Value::as_str) {
                    None => None,
                    Some("cli") => Some(CliKind::Cli),
                    Some("mcp") => Some(CliKind::Mcp),
                    Some(k) => return Err(CapError::bad_args(format!("kind '{k}' is not cli or mcp"))),
                };
                Ok(json!({"path": os_path(&self.paths).iter().map(|p| p.display().to_string()).collect::<Vec<_>>(), "tools": list_kind(&self.paths, kind)}))
            }
            _ => Err(CapError::new("unknown", format!("'{cmd}' is not a tools call"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> (tempfile::TempDir, Paths) {
        let d = tempfile::tempdir().unwrap();
        let p = Paths::new(d.path());
        p.ensure().unwrap();
        (d, p)
    }

    #[test]
    fn the_os_tools_folder_is_first_and_the_persons_folders_follow_once() {
        let (d, p) = home();
        let a = d.path().join("a");
        std::fs::create_dir_all(&a).unwrap();
        let a_s = a.display().to_string();
        let st = PathSettings { folders: vec![a_s.clone(), a_s.clone(), "relative".into(), p.bin().display().to_string()], outside_terminals: false };
        st.save(&p).unwrap();
        assert_eq!(os_path(&p), vec![p.bin(), a.clone()]);
        // other os.json sections are kept
        let os: Value = serde_json::from_str(&std::fs::read_to_string(p.os_json()).unwrap()).unwrap();
        assert!(os["path"]["folders"].is_array());
    }

    #[test]
    fn join_puts_the_front_first_and_drops_repeats() {
        let front = vec![PathBuf::from(if cfg!(windows) { r"C:\bos\bin" } else { "/bos/bin" })];
        let base = std::env::join_paths([PathBuf::from(if cfg!(windows) { r"C:\BOS\BIN\" } else { "/bos/bin/" }), PathBuf::from(if cfg!(windows) { r"C:\x" } else { "/x" })]).unwrap();
        let got: Vec<PathBuf> = std::env::split_paths(&join_path(&front, Some(&base))).collect();
        if cfg!(windows) {
            assert_eq!(got, vec![PathBuf::from(r"C:\bos\bin"), PathBuf::from(r"C:\x")]);
        } else {
            assert_eq!(got, vec![PathBuf::from("/bos/bin"), PathBuf::from("/x")]);
        }
    }

    #[test]
    fn apply_to_env_uses_the_apps_own_path_as_the_base() {
        let (_d, p) = home();
        let mut env = vec![("PATH".to_string(), if cfg!(windows) { r"C:\own".to_string() } else { "/own".to_string() })];
        apply_to_env(&p, &mut env);
        let got: Vec<PathBuf> = std::env::split_paths(&env[0].1).collect();
        assert_eq!(got[0], p.bin());
        assert_eq!(got.len(), 2);
    }

    #[test]
    fn every_start_gets_bos_path_in_path_syntax() {
        let (d, p) = home();
        let mine = d.path().join("mine");
        std::fs::create_dir_all(&mine).unwrap();
        set_folders(&p, &[mine.display().to_string()]).unwrap();
        let mut env = vec![("BOS_PATH".to_string(), "stale".to_string())];
        apply_to_env(&p, &mut env);
        let bos: Vec<&(String, String)> = env.iter().filter(|(k, _)| k == "BOS_PATH").collect();
        assert_eq!(bos.len(), 1);
        assert_eq!(std::env::split_paths(&bos[0].1).collect::<Vec<_>>(), vec![p.bin(), mine]);
        let sep = if cfg!(windows) { ';' } else { ':' };
        assert!(bos[0].1.contains(sep));
    }

    #[test]
    fn the_windows_shim_runs_the_real_file_with_every_argument() {
        assert_eq!(shim("maker", "bin/tool.exe"), "@\"%~dp0..\\lib\\maker\\bin\\tool.exe\" %*\r\n");
        assert!(shim("maker", "tools/run.CMD").starts_with("@call "));
        assert_eq!(shim("maker", "x.ps1"), "@powershell.exe -NoLogo -NoProfile -ExecutionPolicy Bypass -File \"%~dp0..\\lib\\maker\\x.ps1\" %*\r\n");
        assert_eq!((launcher("a/b.EXE"), launcher("b.bat"), launcher("b"), launcher("b.sh")), (Some(Launcher::Exe), Some(Launcher::Batch), None, None));
    }

    #[test]
    fn launch_starts_the_file_itself_and_a_powershell_server_through_powershell() {
        let args = vec!["--x".to_string(), "a b".to_string()];
        assert_eq!(launch("/h/lib/app/srv", &args), ("/h/lib/app/srv".to_string(), args.clone()));
        let (cmd, a) = launch("C:/h/lib/app/srv.ps1", &args);
        if cfg!(windows) {
            assert!(cmd.to_ascii_lowercase().ends_with("powershell.exe"));
            assert_eq!(&a[a.len() - 3..], &["C:/h/lib/app/srv.ps1".to_string(), "--x".to_string(), "a b".to_string()]);
        } else {
            assert_eq!(cmd, "C:/h/lib/app/srv.ps1");
        }
        let (_d, p) = home();
        let env = launch_env(&p);
        assert!(env.contains_key("BOS_PATH") && env.keys().any(|k| k.eq_ignore_ascii_case("PATH")));
    }

    #[test]
    fn a_linux_only_tool_is_left_out_on_windows_and_kept_everywhere_else() {
        let m: Manifest = serde_json::from_value(json!({"manifest":1,"id":"a","name":"A","version":"1.0.0","contract":{"min":1,"max":1},
            "cli":[{"name":"elf","exec":"bin/elf"},{"name":"sh","exec":"bin/run.sh"},{"name":"both","exec":"bin/both","files":{"windows":"bin/both.exe"}}]})).unwrap();
        let names = |p: &str| planned(&m, p).into_iter().map(|(n, _)| n).collect::<Vec<_>>();
        assert_eq!(names("linux-x86_64"), vec!["elf", "sh", "both"]);
        assert_eq!(names("windows-x86_64"), vec!["both"]);
    }

    #[test]
    fn linux_first_the_primary_file_is_used_unless_an_override_names_the_platform_or_os() {
        let m: Manifest = serde_json::from_value(json!({"manifest":1,"id":"a","name":"A","version":"1.0.0","contract":{"min":1,"max":1},
            "cli":[{"name":"t","exec":"bin/t","files":{"windows":"bin/t.exe","macos-aarch64":"bin/t-mac"}}]})).unwrap();
        assert_eq!(planned(&m, "linux-x86_64"), vec![("t".to_string(), "bin/t".to_string())]);
        assert_eq!(planned(&m, "windows-x86_64")[0].1, "bin/t.exe");
        assert_eq!(planned(&m, "macos-aarch64")[0].1, "bin/t-mac");
        assert_eq!(planned(&m, "macos-x86_64")[0].1, "bin/t");
    }

    #[test]
    fn set_folders_refuses_the_os_folder_and_missing_ones() {
        let (d, p) = home();
        assert_eq!(set_folders(&p, &[p.bin().display().to_string()]), Err(ToolError::OsFolder));
        assert!(matches!(set_folders(&p, &["rel".into()]), Err(ToolError::BadFolder(_))));
        assert!(matches!(set_folders(&p, &[d.path().join("nope").display().to_string()]), Err(ToolError::BadFolder(_))));
        let v = set_folders(&p, &[d.path().display().to_string()]).unwrap();
        assert_eq!(v.folders.len(), 2);
        assert!(v.folders[0].os && !v.folders[1].os);
    }

    #[test]
    fn find_looks_folder_by_folder_and_refuses_paths() {
        let (d, p) = home();
        let user = d.path().join("user");
        std::fs::create_dir_all(&user).unwrap();
        let file = if cfg!(windows) { "hello.cmd" } else { "hello" };
        for dir in [&p.bin(), &user] {
            std::fs::write(dir.join(file), "x").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(dir.join(file), std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        set_folders(&p, &[user.display().to_string()]).unwrap();
        let t = find(&p, "hello").unwrap();
        assert_eq!(PathBuf::from(&t.dir), p.bin());
        assert!(find(&p, "../hello").is_none() && find(&p, "nope").is_none());
        let l = list(&p);
        assert_eq!(l.len(), 2);
        assert!(!l[0].shadowed && l[1].shadowed);
    }
}
