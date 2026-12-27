// SPDX-License-Identifier: MPL-2.0
//! FS-API-1: the OS file API, read side. BattalionOS has ONE root folder (the `fs.root` setting; by default the OS's own
//! `BattalionOS Files` folder in the user's home folder, BOS-FSROOT-1, see [`choose_default_root`]); an app with `files.read` may list, stat, read and watch anything under it, nothing else.
//!
//! Every path an app passes is relative to the root, `/`-separated, and resolved here, the one place. The lexical rules
//! refuse absolute paths, drives, `\`, `.`/`..` segments, empty segments, control characters, device names (`CON`,
//! `NUL`, `COM1`...), trailing dots or spaces and over-long paths. Then the file is OPENED and the opened handle's final
//! path (links and junctions followed, `GetFinalPathNameByHandleW` on Windows) must still be under the root, so a link
//! swapped in between a check and the use cannot win (TOCTOU). The OS's own home is refused even when it lies under the
//! root, and so are the private folders (`fs.private`, FS-PRIVATE-1, [`private`]). Every limit is an `os.json` setting (`fs.*`) with a default. Knows no app by name.

pub mod private;

use private::{on_disk, Hidden};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs::{File, Metadata};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Where the OS keeps its settings and its own home: what [`Settings::load`] and [`Fs::open`] need from the host
/// (battalion-host implements it for its `Paths`).
pub trait OsPaths {
    /// The `os.json` file (the `fs` settings are read from it).
    fn os_json(&self) -> PathBuf;
    /// The OS's own home folder, kept out of reach when it lies under the root.
    fn os_home(&self) -> &Path;
    /// UR-4B: the signed-in person's `user.json` (their overlay of the user sections); none means system values only.
    fn user_json(&self) -> Option<PathBuf> {
        None
    }
}

/// The page-facing command names (docs/commands.md, "Added by FS-API-1").
pub const LIST: &str = "os_fs_list";
pub const STAT: &str = "os_fs_stat";
pub const READ: &str = "os_fs_read";
pub const WATCH: &str = "os_fs_watch";
pub const UNWATCH: &str = "os_fs_unwatch";
/// FS-REMOTE-2: the roots a page may name in the `root` argument of every other file call. Answered by the OS host (it
/// knows the configured roots), never by [`Fs::call`].
pub const ROOTS: &str = "os_fs_roots";
pub const COMMANDS: &[&str] = &[LIST, STAT, READ, WATCH, UNWATCH, ROOTS];
/// The manifest permission every read-side call needs.
pub const PERMISSION: &str = "files.read";

/// FS-API-2: the write side (docs/commands.md, "Added by FS-API-2").
pub const WRITE: &str = "os_fs_write";
pub const MKDIR: &str = "os_fs_mkdir";
pub const RENAME: &str = "os_fs_rename";
pub const COPY: &str = "os_fs_copy";
pub const TRASH: &str = "os_fs_trash";
pub const DELETE: &str = "os_fs_delete";
/// FS-REMOTE-3: stop a running cross-root copy or move (`{job}`). Answered by the host, never by a root.
pub const CANCEL: &str = "os_fs_cancel";
pub const WRITE_COMMANDS: &[&str] = &[WRITE, MKDIR, RENAME, COPY, TRASH, DELETE, CANCEL];
/// The manifest permission every write-side call needs (`files.read` does not grant it, nor it `files.read`).
pub const WRITE_PERMISSION: &str = "files.write";

/// The permission a file call needs, or `None` when `cmd` is not a file call.
pub fn permission_for(cmd: &str) -> Option<&'static str> {
    if COMMANDS.contains(&cmd) {
        Some(PERMISSION)
    } else if WRITE_COMMANDS.contains(&cmd) {
        Some(WRITE_PERMISSION)
    } else {
        None
    }
}

/// BOS-FSROOT-1: the folder name of the default root, under the user's home folder. A space, not a dash: git checkouts and
/// worktrees are named `BattalionOS`, `BattalionOS-<x>`, never with a space, and "Files" says what the folder is for.
pub const DEFAULT_ROOT_NAME: &str = "BattalionOS Files";
/// The default root before BOS-FSROOT-1 (`<home>/BattalionOS`). It collided with the BattalionOS source checkout, so it is
/// used now only when the OS made it ([`ROOT_MARKER`] present) and it is no repo (no `.git`).
pub const LEGACY_ROOT_NAME: &str = "BattalionOS";
/// BOS-FSROOT-1: the file the OS writes in a default root it made (`{"createdBy": "BattalionOS"}`). A default root without it
/// is someone else's folder and is not used. Pages never see it: it is left out of the root's listing and every call on it is
/// refused, so a person cannot delete it from an app by accident.
pub const ROOT_MARKER: &str = ".battalionos-root";
/// The PHONE's default root folder name (beside the OS home, FS-API-AND-1); unchanged by BOS-FSROOT-1.
pub const PHONE_ROOT_NAME: &str = "BattalionOS";

/// `os.json` `{"fs": {...}}`. Every field has a default; a missing or broken `os.json` gives the defaults.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// The OS root folder, used as is; empty = the OS's own default ([`choose_default_root`]).
    pub root: Option<String>,
    /// The most bytes one `os_fs_read` answers (a larger file is read in chunks with `offset`).
    pub read_max_bytes: u64,
    /// The most entries one `os_fs_list` answers (a larger folder is paged with `cursor`).
    pub list_max: usize,
    /// The most watches one app holds at once.
    pub watch_max: usize,
    /// How often the shell looks at the watched paths, in milliseconds.
    pub watch_poll_ms: u64,
    /// The longest relative path an app may pass, in characters.
    pub max_path_chars: usize,
    /// FS-API-2: the most bytes one `os_fs_write` takes.
    pub write_max_bytes: u64,
    /// FS-API-2: the most files and folders one `os_fs_copy` of a folder copies.
    pub copy_max_entries: usize,
    /// FS-REMOTE-3: the most bytes one copy or move between two roots carries (all its files together).
    pub cross_copy_max_bytes: u64,
    /// BOS-FSROOT-1: how many default folders (`BattalionOS Files`, `BattalionOS Files 2`, ...) are tried when the first ones
    /// are someone else's (a repo, or no OS marker and not empty).
    pub default_root_tries: usize,
    /// WEB-6: the most megabytes one upload through the web gateway (`POST /v1/upload`) takes.
    pub max_upload_mb: u64,
    /// FS-PRIVATE-1: the folders (relative to the root) no app, paired computer or browser reaches. The whole computer's: read
    /// from `os.json` only, never from a person's own settings.
    pub private: Vec<String>,
    /// FS-PRIVATE-1: why `private` could not be read. [`Fs::open`] then refuses: the folders to keep hidden are not known.
    #[serde(skip)]
    pub private_error: Option<String>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { root: None, read_max_bytes: 4 * 1024 * 1024, list_max: 1000, watch_max: 32, watch_poll_ms: 1000, max_path_chars: 1024, write_max_bytes: 16 * 1024 * 1024, copy_max_entries: 10_000, cross_copy_max_bytes: 8 * 1024 * 1024 * 1024, default_root_tries: 9, max_upload_mb: 512, private: private::default_list(), private_error: None }
    }
}

impl Settings {
    pub fn load<P: OsPaths + ?Sized>(paths: &P) -> Settings {
        let mut s: Settings = battalion_app_api::settings::section_for(&paths.os_json(), paths.user_json().as_deref(), "fs");
        (s.private, s.private_error) = match private::load(&paths.os_json(), s.max_path_chars) {
            Ok(list) => (list, None),
            Err(why) => (private::default_list(), Some(why)),
        };
        s
    }

    /// The root this setting names: `fs.root` when set, else the default ([`choose_default_root`]).
    pub fn root_path(&self) -> Option<PathBuf> {
        self.root_path_for(None)
    }

    /// FS-API-AND-1: as `root_path`, with the OS home known. On Android the default is `phone_root(os_home)` (the app's own
    /// files, beside the OS home); elsewhere it is [`choose_default_root`] in the user's home folder.
    pub fn root_path_for(&self, os_home: Option<&Path>) -> Option<PathBuf> {
        self.root_choice(os_home).map(|c| c.path)
    }

    /// The root and how it was chosen. An explicit `fs.root` wins and is used as is (never marked, never checked for a repo).
    pub fn root_choice(&self, os_home: Option<&Path>) -> Option<RootChoice> {
        match self.root.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
            Some(r) => Some(RootChoice { path: PathBuf::from(r), mark: false, skipped: vec![] }),
            None if cfg!(bos_mobile) => os_home.and_then(phone_root).map(|path| RootChoice { path, mark: false, skipped: vec![] }),
            None => {
                // SANDBOX-FILES-1: a home named by BATTALION_HOME keeps its own Files: BATTALION_FILES names the folder, else the
                // default folder is picked inside that home, never in the person's real user folder. No BATTALION_HOME = unchanged.
                if let Some(f) = env_nonempty("BATTALION_FILES") {
                    return Some(RootChoice { path: PathBuf::from(f), mark: false, skipped: vec![] });
                }
                let home = match (env_nonempty("BATTALION_HOME"), os_home) {
                    (Some(_), Some(h)) => Some(h.to_path_buf()),
                    _ => user_home(),
                };
                home.and_then(|h| choose_default_root(&h, self.default_root_tries))
            }
        }
    }
}

fn env_nonempty(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The user's home folder (`USERPROFILE` on Windows, `HOME` elsewhere).
pub fn user_home() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// `<user home>/BattalionOS Files`: the first default candidate (what [`choose_default_root`] picks on a new install).
pub fn default_root() -> Option<PathBuf> {
    user_home().map(|h| h.join(DEFAULT_ROOT_NAME))
}

/// The default root picked by [`choose_default_root`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootChoice {
    pub path: PathBuf,
    /// The OS makes this folder its own: [`Fs::open`] writes [`ROOT_MARKER`] in it (it is missing or empty).
    pub mark: bool,
    /// Each default folder passed over and why, for the log.
    pub skipped: Vec<String>,
}

/// How a default-root folder is judged: `Ok(true)` = the OS takes it and marks it (missing or empty), `Ok(false)` = already
/// the OS's own (marked, no repo), `Err(why)` = someone else's. A `.git` (a folder in a repo, a file in a worktree) makes it a
/// project, marker or not.
fn judge(p: &Path) -> Result<bool, String> {
    if !p.exists() {
        return Ok(true);
    }
    if !p.is_dir() {
        return Err("is not a folder".into());
    }
    if p.join(".git").exists() {
        return Err("is a git repo or worktree (.git)".into());
    }
    if p.join(ROOT_MARKER).is_file() {
        return Ok(false);
    }
    match std::fs::read_dir(p).map(|mut d| d.next().is_none()) {
        Ok(true) => Ok(true),
        Ok(false) => Err(format!("was not made by BattalionOS (no {ROOT_MARKER}) and is not empty")),
        Err(e) => Err(format!("cannot be read ({:?})", e.kind())),
    }
}

/// BOS-FSROOT-1: the default root in `home` when `fs.root` is unset. No file is ever moved or deleted here.
/// 1. `<home>/BattalionOS` (the old default) is kept when it holds [`ROOT_MARKER`] and no `.git`: an OS that made it keeps its
///    files. Otherwise (a repo, or no marker) it is passed over, untouched.
/// 2. Then `BattalionOS Files`, `BattalionOS Files 2`, ... (`tries` names in all): the first one that is missing or empty (the
///    OS creates and marks it) or already marked and no repo.
///
/// `None` when every candidate is someone else's (set `fs.root`).
pub fn choose_default_root(home: &Path, tries: usize) -> Option<RootChoice> {
    let mut skipped = Vec::new();
    let legacy = home.join(LEGACY_ROOT_NAME);
    if legacy.exists() {
        match judge(&legacy) {
            Ok(false) => return Some(RootChoice { path: legacy, mark: false, skipped }),
            Ok(true) => skipped.push(format!("{} (empty, not marked; the new default is used)", display(&legacy))),
            Err(why) => skipped.push(format!("{} ({why})", display(&legacy))),
        }
    }
    for n in 1..=tries.max(1) {
        let p = if n == 1 { home.join(DEFAULT_ROOT_NAME) } else { home.join(format!("{DEFAULT_ROOT_NAME} {n}")) };
        match judge(&p) {
            Ok(mark) => return Some(RootChoice { path: p, mark, skipped }),
            Err(why) => skipped.push(format!("{} ({why})", display(&p))),
        }
    }
    None
}

/// Log each passed-over default folder once per process (the root is chosen again on every file call).
fn log_skipped(skipped: &[String]) {
    use std::sync::{Mutex, OnceLock};
    static SEEN: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    let mut seen = SEEN.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    for s in skipped {
        if seen.insert(s.clone()) {
            eprintln!("battalion-fs: default root: not using {s}");
        }
    }
}

fn is_marker(seg: &str) -> bool {
    seg.eq_ignore_ascii_case(ROOT_MARKER)
}

/// FS-API-AND-1: the default root on a phone: `BattalionOS` beside the OS home (`<app data>/os` -> `<app data>/BattalionOS`),
/// so inside the app's own private storage, never under the OS home. A phone has no user home folder to put it in.
pub fn phone_root(os_home: &Path) -> Option<PathBuf> {
    os_home.parent().filter(|p| !p.as_os_str().is_empty()).map(|p| p.join(PHONE_ROOT_NAME))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FsError {
    /// No root could be found or created.
    NoRoot(String),
    /// The relative path breaks a rule; the reason says which.
    BadPath(String),
    /// The path (after links) is outside the OS root, or is the OS's own home.
    LeavesRoot,
    NotFound,
    NotAFolder,
    NotAFile,
    /// `as: "text"` on bytes that are not UTF-8.
    NotText,
    TooManyWatches(usize),
    NoSuchWatch,
    BadArgs(String),
    Io(String),
    /// FS-API-2: the OS root itself cannot be written over, renamed, copied away, trashed or deleted.
    IsRoot,
    /// FS-API-2: the target already exists.
    Exists,
    /// FS-API-2: more than `fs.writeMaxBytes` / `fs.copyMaxEntries`.
    TooLarge(String),
    /// FS-API-2: a folder that is not empty, deleted without `recursive`.
    NotEmpty,
    /// FS-PRIVATE-1: a private folder (`fs.private`) or something in one.
    Private,
    /// FS-PRIVATE-1: a private folder is inside, so this one is not moved, copied, put in the bin or deleted as a whole.
    HoldsPrivate,
}

/// FS-PRIVATE-1: where the person changes the list, as Settings calls it.
const WHERE_TO_CHANGE: &str = "An admin can change that in Settings, under \"Folders apps can't see\".";

impl FsError {
    /// A short stable code for a page (`{error, code}`).
    pub fn code(&self) -> &'static str {
        match self {
            FsError::NoRoot(_) => "no_root",
            FsError::BadPath(_) => "bad_path",
            FsError::LeavesRoot => "leaves_root",
            FsError::NotFound => "not_found",
            FsError::NotAFolder => "not_a_folder",
            FsError::NotAFile => "not_a_file",
            FsError::NotText => "not_text",
            FsError::TooManyWatches(_) => "too_many_watches",
            FsError::NoSuchWatch => "no_such_watch",
            FsError::BadArgs(_) => "bad_args",
            FsError::Io(_) => "io",
            FsError::IsRoot => "is_root",
            FsError::Exists => "exists",
            FsError::TooLarge(_) => "too_large",
            FsError::NotEmpty => "not_empty",
            FsError::Private | FsError::HoldsPrivate => "private",
        }
    }
}

impl std::fmt::Display for FsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FsError::NoRoot(r) => write!(f, "the OS root folder is not available: {r}"),
            FsError::BadPath(r) => write!(f, "path refused: {r}"),
            FsError::LeavesRoot => write!(f, "path leaves the OS root"),
            FsError::NotFound => write!(f, "no such file or folder"),
            FsError::NotAFolder => write!(f, "not a folder"),
            FsError::NotAFile => write!(f, "not a file"),
            FsError::NotText => write!(f, "the file is not UTF-8 text; read it with as: \"base64\""),
            FsError::TooManyWatches(n) => write!(f, "an app watches at most {n} folders"),
            FsError::NoSuchWatch => write!(f, "no such watch"),
            FsError::BadArgs(r) => write!(f, "{r}"),
            FsError::Io(r) => write!(f, "{r}"),
            FsError::IsRoot => write!(f, "the OS root folder itself cannot be changed"),
            FsError::Exists => write!(f, "something with that name already exists"),
            FsError::TooLarge(r) => write!(f, "too large: {r}"),
            FsError::NotEmpty => write!(f, "the folder is not empty; pass recursive: true"),
            FsError::Private => write!(f, "this folder is hidden from apps. {WHERE_TO_CHANGE}"),
            FsError::HoldsPrivate => write!(f, "a folder in here is hidden from apps, so an app cannot move, copy or delete this one. {WHERE_TO_CHANGE}"),
        }
    }
}
impl std::error::Error for FsError {}

fn io_err(e: io::Error) -> FsError {
    match e.kind() {
        io::ErrorKind::NotFound => FsError::NotFound,
        io::ErrorKind::AlreadyExists => FsError::Exists,
        io::ErrorKind::DirectoryNotEmpty => FsError::NotEmpty,
        // Never the OS path in the message: only the kind.
        k => FsError::Io(format!("file system error ({k:?})")),
    }
}

const RESERVED: &[&str] = &["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "CLOCK$"];

/// A Windows device name (`CON`, `nul.txt`, `COM1`, `lpt9.log`...), whatever the case, with or without an extension.
pub fn device_name(seg: &str) -> bool {
    let stem = seg.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        return true;
    }
    let digitish = |s: &str| matches!(s, "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³");
    (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.len() > 3 && digitish(&stem[3..])
}

/// The lexical rules for an app's relative path: the segments, or why it is refused. `""` is the root itself.
pub fn check_rel(path: &str, max_chars: usize) -> Result<Vec<&str>, FsError> {
    if path.chars().count() > max_chars {
        return Err(FsError::BadPath(format!("longer than {max_chars} characters")));
    }
    if path.is_empty() {
        return Ok(Vec::new());
    }
    if path.chars().any(|c| c.is_control()) {
        return Err(FsError::BadPath("control characters".into()));
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return Err(FsError::BadPath("absolute paths are not allowed; paths are relative to the OS root".into()));
    }
    if path.contains(':') {
        return Err(FsError::BadPath("':' (a drive or a stream) is not allowed".into()));
    }
    if path.contains('\\') {
        return Err(FsError::BadPath("use '/' between names, not '\\'".into()));
    }
    let mut segs = Vec::new();
    for seg in path.split('/') {
        if seg.is_empty() {
            return Err(FsError::BadPath("empty name (a doubled or trailing '/')".into()));
        }
        if seg == "." || seg == ".." {
            return Err(FsError::BadPath(format!("'{seg}' is not allowed")));
        }
        if seg.chars().any(|c| matches!(c, '<' | '>' | '"' | '|' | '?' | '*')) {
            return Err(FsError::BadPath(format!("'{seg}' holds a character Windows does not allow")));
        }
        if seg.ends_with('.') || seg.ends_with(' ') {
            return Err(FsError::BadPath(format!("'{seg}' ends with a dot or a space")));
        }
        if device_name(seg) {
            return Err(FsError::BadPath(format!("'{seg}' is a device name")));
        }
        segs.push(seg);
    }
    Ok(segs)
}

/// Open `p` for reading, a folder too (no share lock that would stop others).
fn open_any(p: &Path) -> io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
        std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).share_mode(7).open(p)
    }
    #[cfg(not(windows))]
    {
        File::open(p)
    }
}

/// The final path of an OPEN handle, links and junctions followed.
#[cfg(windows)]
fn final_path(f: &File, _p: &Path) -> io::Result<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
    let mut buf = vec![0u16; 512];
    loop {
        // SAFETY: the handle is open for the life of `f`; the buffer length is passed with it.
        let n = unsafe { GetFinalPathNameByHandleW(f.as_raw_handle() as _, buf.as_mut_ptr(), buf.len() as u32, 0) } as usize;
        if n == 0 {
            return Err(io::Error::last_os_error());
        }
        if n < buf.len() {
            buf.truncate(n);
            return Ok(PathBuf::from(OsString::from_wide(&buf)));
        }
        buf.resize(n + 1, 0);
    }
}

// UNIFY-6: Android (a phone that is not iOS) has the same `/proc/self/fd` as Linux (it used to fall back to `canonicalize`).
#[cfg(any(target_os = "linux", all(bos_mobile, not(target_os = "ios"))))]
fn final_path(f: &File, _p: &Path) -> io::Result<PathBuf> {
    use std::os::fd::AsRawFd;
    std::fs::read_link(format!("/proc/self/fd/{}", f.as_raw_fd()))
}

/// UNIFY-6: macOS and iOS ask the kernel for the path of the open descriptor (`fcntl(F_GETPATH)`), so the root check follows the
/// handle, not the path (`canonicalize(p)` would resolve the path again: a TOCTOU gap in the escape check).
#[cfg(any(target_os = "macos", target_os = "ios"))]
fn final_path(f: &File, _p: &Path) -> io::Result<PathBuf> {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    let mut buf = vec![0u8; libc::PATH_MAX as usize];
    // SAFETY: the descriptor is open for the life of `f`; F_GETPATH writes at most MAXPATHLEN (= PATH_MAX) bytes, NUL included.
    if unsafe { libc::fcntl(f.as_raw_fd(), libc::F_GETPATH, buf.as_mut_ptr()) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(&buf[..n])))
}

/// Anything else (no handle query known): the path, resolved again.
#[cfg(not(any(windows, target_os = "linux", bos_mobile, target_os = "macos")))]
fn final_path(_f: &File, p: &Path) -> io::Result<PathBuf> {
    std::fs::canonicalize(p)
}

fn norm(c: Component<'_>) -> String {
    let s = c.as_os_str().to_string_lossy().to_string();
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s
    }
}

/// Is `p` equal to or under `root` (component-wise; case-insensitive on Windows)?
fn under(p: &Path, root: &Path) -> bool {
    let (mut a, mut b) = (p.components(), root.components());
    loop {
        match (b.next(), a.next()) {
            (None, _) => return true,
            (Some(rc), Some(pc)) if norm(rc) == norm(pc) => continue,
            _ => return false,
        }
    }
}

/// A path for a person to read (`stat.display`): no `\\?\` prefix. Never to be fed back as an argument.
pub fn display(p: &Path) -> String {
    let s = p.to_string_lossy();
    s.strip_prefix(r"\\?\UNC\").map(|r| format!(r"\\{r}")).or_else(|| s.strip_prefix(r"\\?\").map(str::to_string)).unwrap_or_else(|| s.to_string())
}

fn millis(t: io::Result<std::time::SystemTime>) -> Option<u64> {
    t.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64)
}

fn kind_of(m: &Metadata) -> &'static str {
    if m.file_type().is_symlink() {
        "link"
    } else if m.is_dir() {
        "dir"
    } else {
        "file"
    }
}

/// The OS root and the rules. Built once per call from the settings (cheap); `open` creates the root when missing.
#[derive(Debug, Clone)]
pub struct Fs {
    root: PathBuf,
    os_home: Option<PathBuf>,
    /// FS-PRIVATE-1: where `fs.private` really is.
    hidden: Hidden,
    pub settings: Settings,
}

/// What `open_checked` hands back: the open handle, its final path, its metadata.
struct Opened {
    file: File,
    real: PathBuf,
    meta: Metadata,
}

impl Fs {
    /// The root from `os.json` (`fs.root`, else the default), created when missing; the OS home is kept out.
    pub fn open<P: OsPaths + ?Sized>(paths: &P) -> Result<Fs, FsError> {
        let settings = Settings::load(paths);
        if let Some(why) = &settings.private_error {
            return Err(FsError::NoRoot(format!("{why}, so BattalionOS cannot tell which folders to keep hidden from apps")));
        }
        let choice = settings.root_choice(Some(paths.os_home())).ok_or_else(|| FsError::NoRoot("no free default folder in the home folder; name one in this computer's settings file (os.json)".into()))?;
        log_skipped(&choice.skipped);
        let fs = Fs::with_root(&choice.path, Some(paths.os_home()), settings)?;
        if choice.mark {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(fs.root.join(ROOT_MARKER)) {
                Ok(mut f) => {
                    use std::io::Write;
                    let _ = f.write_all(br#"{"createdBy": "BattalionOS"}"#);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(FsError::NoRoot(format!("cannot mark it as the OS's own ({:?})", e.kind()))),
            }
        }
        Ok(fs)
    }

    /// The root `root` (created when missing). `os_home`, when it lies under the root, stays out of reach.
    pub fn with_root(root: &Path, os_home: Option<&Path>, settings: Settings) -> Result<Fs, FsError> {
        std::fs::create_dir_all(root).map_err(|e| FsError::NoRoot(format!("cannot create it ({:?})", e.kind())))?;
        let f = open_any(root).map_err(|e| FsError::NoRoot(format!("cannot open it ({:?})", e.kind())))?;
        let real = final_path(&f, root).map_err(|e| FsError::NoRoot(format!("cannot resolve it ({:?})", e.kind())))?;
        // WEB-FIX-10: only an OS home UNDER the root is kept out of reach. A root inside the OS home (a server: `HOME` and the OS
        // home are both `/data`, so the default root is `/data/BattalionOS Files`) is a folder of its own, as every other person's
        // `users/<uid>/Files` is; guarding the OS home there refused every path of the owner's Files with `leaves_root`.
        let os_home = os_home.and_then(|h| std::fs::canonicalize(h).ok()).filter(|h| under(h, &real));
        let hidden = Hidden::find(&real, &settings.private);
        Ok(Fs { root: real, os_home, hidden, settings })
    }

    /// The root's real path (shown in the OS settings).
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `root` joined with the checked segments (not yet opened, so not yet trusted).
    pub fn resolve(&self, rel: &str) -> Result<PathBuf, FsError> {
        let segs = check_rel(rel, self.settings.max_path_chars)?;
        if segs.len() == 1 && is_marker(segs[0]) {
            return Err(FsError::LeavesRoot); // BOS-FSROOT-1: the OS's marker is not a page's to read, change or delete
        }
        let p = segs.iter().fold(self.root.clone(), |p, s| p.join(s));
        if self.hidden.covers(&p) {
            return Err(FsError::Private); // FS-PRIVATE-1: by its plain name already, whether or not it is there
        }
        Ok(p)
    }

    /// May an app reach this real place? Under the root, not the OS's own home, not a private folder (FS-PRIVATE-1).
    fn allowed(&self, real: &Path) -> Result<(), FsError> {
        if !under(real, &self.root) || self.os_home.as_deref().is_some_and(|h| under(real, h)) {
            return Err(FsError::LeavesRoot);
        }
        if self.hidden.covers(real) {
            return Err(FsError::Private);
        }
        Ok(())
    }

    /// FS-PRIVATE-1: `p` could not be opened. When the closest folder above it that is there may not be reached, that is the answer:
    /// "not found" would tell what is inside a private folder named another way (a short name, a link).
    fn not_opened(&self, p: &Path, e: io::Error) -> FsError {
        for up in p.ancestors().skip(1).take_while(|up| under(up, &self.root)) {
            if let Ok(real) = open_any(up).and_then(|f| final_path(&f, up)) {
                return self.allowed(&real).err().unwrap_or_else(|| io_err(e));
            }
        }
        io_err(e)
    }

    /// Open the path, THEN check where the open handle really is (the TOCTOU-safe check).
    fn open_checked(&self, rel: &str) -> Result<Opened, FsError> {
        let p = self.resolve(rel)?;
        let file = open_any(&p).map_err(|e| self.not_opened(&p, e))?;
        let real = final_path(&file, &p).map_err(io_err)?;
        self.allowed(&real)?;
        let meta = file.metadata().map_err(io_err)?;
        Ok(Opened { file, real, meta })
    }

    /// FS-PRIVATE-1: the real place of `rel`, opened and checked like a read. For the OS's own code that goes on with a path.
    pub fn real_path(&self, rel: &str) -> Result<PathBuf, FsError> {
        Ok(self.open_checked(rel)?.real)
    }

    /// `os_fs_list`: a folder's entries, sorted by name, paged by `cursor` (an opaque string), at most `fs.listMax`.
    /// FS-PRIVATE-1: private folders are left out; `hidden` says how many (only when there are any).
    pub fn list(&self, rel: &str, cursor: Option<&str>, limit: Option<usize>) -> Result<Value, FsError> {
        let o = self.open_checked(rel)?;
        if !o.meta.is_dir() {
            return Err(FsError::NotAFolder);
        }
        let start: usize = match cursor.filter(|c| !c.is_empty()) {
            Some(c) => c.parse().map_err(|_| FsError::BadArgs("cursor is not one this call gave".into()))?,
            None => 0,
        };
        let limit = limit.unwrap_or(self.settings.list_max).clamp(1, self.settings.list_max.max(1));
        let mut names: Vec<(String, PathBuf)> = std::fs::read_dir(&o.real)
            .map_err(io_err)?
            .flatten()
            .map(|e| (e.file_name().to_string_lossy().to_string(), e.path()))
            .filter(|(_, p)| !self.os_home.as_deref().is_some_and(|h| under(p, h)))
            .filter(|(n, _)| !(rel.is_empty() && is_marker(n)))
            .collect();
        let all = names.len();
        names.retain(|(_, p)| !self.hidden.covers(p));
        let hidden = all - names.len();
        names.sort_by(|a, b| a.0.cmp(&b.0));
        let total = names.len();
        let entries: Vec<Value> = names
            .into_iter()
            .skip(start)
            .take(limit)
            .map(|(name, p)| match std::fs::symlink_metadata(&p) {
                Ok(m) => json!({"name": name, "kind": kind_of(&m), "size": if m.is_dir() { 0 } else { m.len() }, "modified": millis(m.modified())}),
                Err(_) => json!({"name": name, "kind": "file", "size": 0, "modified": null}),
            })
            .collect();
        let next = start + entries.len();
        let mut out = json!({"entries": entries, "cursor": if next < total { Value::from(next.to_string()) } else { Value::Null }});
        if hidden > 0 {
            out["hidden"] = hidden.into();
        }
        Ok(out)
    }

    /// `os_fs_stat`: one file or folder. A link inside the root is followed (`kind: "link"`, the rest is the target's).
    pub fn stat(&self, rel: &str) -> Result<Value, FsError> {
        let o = self.open_checked(rel)?;
        let p = self.resolve(rel)?;
        let is_link = std::fs::symlink_metadata(&p).map(|m| m.file_type().is_symlink()).unwrap_or(false)
            // A junction is a reparse point that is not a symlink to std on every version: its real path differs.
            || !rel.is_empty() && !under(&o.real, &p) && !under(&p, &o.real);
        let name = rel.rsplit('/').next().filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_default();
        Ok(json!({
            "name": name,
            "kind": if is_link { "link" } else if o.meta.is_dir() { "dir" } else { "file" },
            "target": if o.meta.is_dir() { "dir" } else { "file" },
            "size": if o.meta.is_dir() { 0 } else { o.meta.len() },
            "modified": millis(o.meta.modified()),
            "created": millis(o.meta.created()),
            "readonly": o.meta.permissions().readonly(),
            "display": display(&o.real),
        }))
    }

    /// `os_fs_read`: at most `fs.readMaxBytes` from `offset`, as UTF-8 text (cut at a character boundary) or base64.
    pub fn read(&self, rel: &str, offset: u64, length: Option<u64>, as_text: bool) -> Result<Value, FsError> {
        let mut o = self.open_checked(rel)?;
        if o.meta.is_dir() {
            return Err(FsError::NotAFile);
        }
        let size = o.meta.len();
        let want = length.unwrap_or(self.settings.read_max_bytes).min(self.settings.read_max_bytes);
        o.file.seek(SeekFrom::Start(offset.min(size))).map_err(io_err)?;
        let mut buf = Vec::with_capacity(want.min(size.saturating_sub(offset)) as usize);
        (&mut o.file).take(want).read_to_end(&mut buf).map_err(io_err)?;
        let data = if as_text {
            match std::str::from_utf8(&buf) {
                Ok(_) => {}
                // A character cut by the chunk end: answer up to it; the next read starts there.
                Err(e) if e.error_len().is_none() && offset + (buf.len() as u64) < size && e.valid_up_to() > 0 => buf.truncate(e.valid_up_to()),
                Err(_) => return Err(FsError::NotText),
            }
            Value::from(String::from_utf8(buf.clone()).map_err(|_| FsError::NotText)?)
        } else {
            use base64::Engine;
            Value::from(base64::engine::general_purpose::STANDARD.encode(&buf))
        };
        let next = offset.min(size) + buf.len() as u64;
        Ok(json!({"data": data, "size": size, "offset": offset.min(size), "length": buf.len(), "eof": next >= size}))
    }

    /// A first look at a watched path (`os_fs_watch`): checked like any call.
    pub fn watch_start(&self, rel: &str) -> Result<Watch, FsError> {
        self.open_checked(rel)?;
        let snap = self.snapshot(rel)?;
        Ok(Watch { rel: rel.to_string(), snap })
    }

    /// What changed under a watch since its last look: `[{path, change: "created"|"changed"|"removed"}]`.
    /// A watched path that now leaves the root (a link swapped in) reads as removed.
    pub fn watch_poll(&self, w: &mut Watch) -> Vec<Value> {
        let now = self.snapshot(&w.rel).unwrap_or_default();
        let mut out = Vec::new();
        for (k, v) in &now {
            match w.snap.get(k) {
                None => out.push(json!({"path": k, "change": "created"})),
                Some(old) if old != v => out.push(json!({"path": k, "change": "changed"})),
                _ => {}
            }
        }
        for k in w.snap.keys().filter(|k| !now.contains_key(*k)) {
            out.push(json!({"path": k, "change": "removed"}));
        }
        w.snap = now;
        out
    }

    /// The watched path itself and, for a folder, its direct entries: relative path -> (kind, size, modified).
    fn snapshot(&self, rel: &str) -> Result<BTreeMap<String, (String, u64, Option<u64>)>, FsError> {
        let o = self.open_checked(rel)?;
        let mut m = BTreeMap::new();
        m.insert(rel.to_string(), (kind_of(&o.meta).to_string(), o.meta.len(), millis(o.meta.modified())));
        if o.meta.is_dir() {
            for e in std::fs::read_dir(&o.real).map_err(io_err)?.flatten() {
                if self.hidden.covers(&e.path()) {
                    continue;
                }
                let name = e.file_name().to_string_lossy().to_string();
                let key = if rel.is_empty() { name } else { format!("{rel}/{name}") };
                if let Ok(md) = std::fs::symlink_metadata(e.path()) {
                    m.insert(key, (kind_of(&md).to_string(), if md.is_dir() { 0 } else { md.len() }, millis(md.modified())));
                }
            }
        }
        Ok(m)
    }

    /// One page call (`os_fs_list` / `os_fs_stat` / `os_fs_read`) with the page's `args`. Watches go through [`Watches`].
    pub fn call(&self, cmd: &str, args: &Value) -> Result<Value, FsError> {
        let path = match args.get("path") {
            None | Some(Value::Null) => "",
            Some(Value::String(s)) => s.as_str(),
            Some(_) => return Err(FsError::BadArgs("path must be a string".into())),
        };
        let num = |k: &str| -> Result<Option<u64>, FsError> {
            match args.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(v) => v.as_u64().map(Some).ok_or_else(|| FsError::BadArgs(format!("{k} must be a whole number"))),
            }
        };
        match cmd {
            LIST => self.list(path, args.get("cursor").and_then(Value::as_str), num("limit")?.map(|n| n as usize)),
            STAT => self.stat(path),
            READ => {
                let as_text = match args.get("as").and_then(Value::as_str) {
                    None | Some("text") => true,
                    Some("base64") => false,
                    Some(o) => return Err(FsError::BadArgs(format!("as must be \"text\" or \"base64\", not '{o}'"))),
                };
                self.read(path, num("offset")?.unwrap_or(0), num("length")?, as_text)
            }
            WRITE | MKDIR | RENAME | COPY | TRASH | DELETE => self.call_write(cmd, args),
            other => Err(FsError::BadArgs(format!("'{other}' is not a file call"))),
        }
    }

    // ---- FS-API-2: the write side ----

    /// The target of a change at `rel`: its parent is OPENED and checked (TOCTOU-safe, like a read), the last name joined to
    /// the parent's real path. The target itself is not followed: a link there is acted on as the link. `""` (the root) is refused.
    fn target_checked(&self, rel: &str) -> Result<PathBuf, FsError> {
        let segs = check_rel(rel, self.settings.max_path_chars)?;
        let Some((name, parent)) = segs.split_last() else { return Err(FsError::IsRoot) };
        let o = self.open_checked(&parent.join("/"))?;
        if !o.meta.is_dir() {
            return Err(FsError::NotAFolder);
        }
        let target = o.real.join(name);
        self.allowed(&target)?;
        // FS-PRIVATE-1: the same place under another name (`TEST-K~1`) is the same place.
        match on_disk(&target) {
            Ok(place) => self.allowed(&place)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_err(e)),
        }
        Ok(target)
    }

    /// [`Fs::target_checked`] for a change that takes the whole of it away (move, bin, delete): refused when a private folder is
    /// inside (it would go along, and be in the open at its new place), or when it is a link a private folder is found through.
    fn movable_checked(&self, rel: &str) -> Result<PathBuf, FsError> {
        let target = self.target_checked(rel)?;
        if self.hidden.held_by(&on_disk(&target).map_err(io_err)?) {
            return Err(FsError::HoldsPrivate);
        }
        Ok(target)
    }

    /// A fresh hidden name beside `target` for a temp file or folder.
    fn temp_beside(target: &Path) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let name = target.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let nanos = std::time::SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        target.with_file_name(format!(".{name}.bos-{}-{nanos}-{}.tmp", std::process::id(), N.fetch_add(1, Ordering::Relaxed)))
    }

    /// Put the finished temp `tmp` at `target`: replacing a file (one rename) or, with `overwrite` false, only when nothing is
    /// there ([`place_new`]: the check and the create are one step). The temp is gone either way.
    fn publish(tmp: &Path, target: &Path, overwrite: bool, is_dir: bool) -> Result<(), FsError> {
        let r = if overwrite || is_dir { std::fs::rename(tmp, target) } else { place_new(tmp, target) };
        if r.is_err() {
            let _ = if is_dir { std::fs::remove_dir_all(tmp) } else { std::fs::remove_file(tmp) };
        }
        r.map_err(io_err)
    }

    /// `os_fs_write`: create or overwrite a file with `data`, atomically: the bytes go to a temp file beside it, flushed, then
    /// renamed over the target, so a reader sees the old file or the new one, never a part. At most `fs.writeMaxBytes`.
    pub fn write(&self, rel: &str, data: &[u8], overwrite: bool) -> Result<Value, FsError> {
        if data.len() as u64 > self.settings.write_max_bytes {
            return Err(FsError::TooLarge(format!("more than {} bytes", self.settings.write_max_bytes)));
        }
        let target = self.target_checked(rel)?;
        self.write_new(&target, data, overwrite)
    }

    /// FS-REMOTE-3: `os_fs_write` with `append: true`: `data` is added at the end of the file, which is created when missing.
    /// Not atomic (a reader may see a part of the new bytes); `overwrite` is not looked at. At most `fs.writeMaxBytes` a call.
    /// An existing file is opened (never created through a link), THEN its real path is checked, like a read.
    pub fn append(&self, rel: &str, data: &[u8]) -> Result<Value, FsError> {
        use std::io::Write;
        if data.len() as u64 > self.settings.write_max_bytes {
            return Err(FsError::TooLarge(format!("more than {} bytes", self.settings.write_max_bytes)));
        }
        let target = self.target_checked(rel)?;
        let mut f = match std::fs::symlink_metadata(&target) {
            Ok(m) if m.is_dir() || is_link(&m) && link_is_dir(&m) => return Err(FsError::NotAFile),
            Ok(_) => {
                let f = std::fs::OpenOptions::new().append(true).open(&target).map_err(io_err)?;
                let real = final_path(&f, &target).map_err(io_err)?;
                self.allowed(&real)?;
                if f.metadata().map_err(io_err)?.is_dir() {
                    return Err(FsError::NotAFile);
                }
                f
            }
            // create_new never follows a link left at the name.
            Err(_) => std::fs::OpenOptions::new().append(true).create_new(true).open(&target).map_err(io_err)?,
        };
        f.write_all(data).map_err(io_err)?;
        f.sync_all().map_err(io_err)?;
        let total = f.metadata().map_err(io_err)?.len();
        Ok(json!({"size": data.len(), "total": total}))
    }

    fn write_new(&self, target: &Path, data: &[u8], overwrite: bool) -> Result<Value, FsError> {
        let target = target.to_path_buf();
        match std::fs::symlink_metadata(&target) {
            Ok(m) if m.is_dir() || is_link(&m) && link_is_dir(&m) => return Err(FsError::NotAFile),
            Ok(_) if !overwrite => return Err(FsError::Exists),
            _ => {}
        }
        let tmp = Fs::temp_beside(&target);
        let wrote = (|| -> io::Result<()> {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
            f.write_all(data)?;
            f.sync_all()
        })();
        if let Err(e) = wrote {
            let _ = std::fs::remove_file(&tmp);
            return Err(io_err(e));
        }
        Fs::publish(&tmp, &target, overwrite, false)?;
        Ok(json!({"size": data.len()}))
    }

    /// WEB-6: a file opened for download: the open handle, its size and its name. Opened THEN checked, like a read.
    pub fn open_file(&self, rel: &str) -> Result<(File, u64, String), FsError> {
        let o = self.open_checked(rel)?;
        if o.meta.is_dir() {
            return Err(FsError::NotAFile);
        }
        let name = o.real.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Ok((o.file, o.meta.len(), name))
    }

    /// WEB-6: `os_fs_write` for a stream: exactly `len` bytes of `data` go to a temp file beside the target, flushed, then renamed
    /// into place (atomic like `write`; a short or failed stream leaves nothing). At most `fs.maxUploadMb`.
    pub fn write_stream(&self, rel: &str, data: &mut dyn Read, len: u64, overwrite: bool) -> Result<Value, FsError> {
        let max = self.settings.max_upload_mb.saturating_mul(1024 * 1024);
        if len > max {
            return Err(FsError::TooLarge(format!("more than {} MB", self.settings.max_upload_mb)));
        }
        let target = self.target_checked(rel)?;
        match std::fs::symlink_metadata(&target) {
            Ok(m) if m.is_dir() || is_link(&m) && link_is_dir(&m) => return Err(FsError::NotAFile),
            Ok(_) if !overwrite => return Err(FsError::Exists),
            _ => {}
        }
        let tmp = Fs::temp_beside(&target);
        let wrote = (|| -> io::Result<()> {
let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
            let n = io::copy(&mut data.take(len), &mut f)?;
            if n != len {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the upload ended early"));
            }
            f.sync_all()
        })();
        if let Err(e) = wrote {
            let _ = std::fs::remove_file(&tmp);
            return Err(io_err(e));
        }
        Fs::publish(&tmp, &target, overwrite, false)?;
        Ok(json!({"size": len}))
    }

    /// `os_fs_mkdir`: one new folder (its parent must exist).
    pub fn mkdir(&self, rel: &str) -> Result<Value, FsError> {
        let target = self.target_checked(rel)?;
        std::fs::create_dir(&target).map_err(io_err)?;
        Ok(Value::Null)
    }

    /// `os_fs_rename`: move or rename `from` to `to`, both under the root. A link moves as the link. Never over an existing name,
    /// never the root, never a folder into itself.
    pub fn rename(&self, from: &str, to: &str) -> Result<Value, FsError> {
        let src = self.movable_checked(from)?;
        std::fs::symlink_metadata(&src).map_err(io_err)?;
        let dst = self.target_checked(to)?;
        if under(&dst, &src) {
            return Err(FsError::BadArgs("cannot move a folder into itself".into()));
        }
        if std::fs::symlink_metadata(&dst).is_ok() {
            return Err(FsError::Exists);
        }
        std::fs::rename(&src, &dst).map_err(io_err)?;
        Ok(Value::Null)
    }

    /// `os_fs_copy`: copy a file or a whole folder from `from` to a new `to`. Every source is opened and checked first (a link
    /// inside the root is followed; one that leads out fails the copy before anything is written), then the copy is built in a
    /// temp beside `to` and renamed into place, so a failed copy leaves nothing behind. At most `fs.copyMaxEntries` entries.
    pub fn copy(&self, from: &str, to: &str) -> Result<Value, FsError> {
        let src = self.open_checked(from)?;
        // FS-PRIVATE-1: said at once, not a copy with a part missing.
        if self.hidden.held_by(&src.real) {
            return Err(FsError::HoldsPrivate);
        }
        let inside = |e: FsError| if e == FsError::Private { FsError::HoldsPrivate } else { e };
        let dst = self.target_checked(to)?;
        if under(&dst, &src.real) {
            return Err(FsError::BadArgs("cannot copy a folder into itself".into()));
        }
        if std::fs::symlink_metadata(&dst).is_ok() {
            return Err(FsError::Exists);
        }
        // The plan: (relative path below the source, is a folder), every source checked now.
        let mut plan: Vec<(String, bool)> = Vec::new();
        if src.meta.is_dir() {
            let mut stack = vec![String::new()];
            while let Some(sub) = stack.pop() {
                let here = if sub.is_empty() { from.to_string() } else if from.is_empty() { sub.clone() } else { format!("{from}/{sub}") };
                let o = self.open_checked(&here)?;
                let mut names: Vec<String> = std::fs::read_dir(&o.real).map_err(io_err)?.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
                names.sort();
                for name in names {
                    let child = if sub.is_empty() { name } else { format!("{sub}/{name}") };
                    let child_rel = if from.is_empty() { child.clone() } else { format!("{from}/{child}") };
                    let c = self.open_checked(&child_rel).map_err(inside)?; // a link to a private folder
                    plan.push((child.clone(), c.meta.is_dir()));
                    if plan.len() > self.settings.copy_max_entries {
                        return Err(FsError::TooLarge(format!("more than {} files and folders at once; copy a part at a time", self.settings.copy_max_entries)));
                    }
                    if c.meta.is_dir() {
                        stack.push(child);
                    }
                }
            }
        }
        let tmp = Fs::temp_beside(&dst);
        let built = (|| -> Result<(), FsError> {
            if !src.meta.is_dir() {
                return copy_file(&src.real, &tmp);
            }
            std::fs::create_dir(&tmp).map_err(io_err)?;
            for (sub, is_dir) in &plan {
                let out = sub.split('/').fold(tmp.clone(), |p, s| p.join(s));
                if *is_dir {
                    std::fs::create_dir(&out).map_err(io_err)?;
                } else {
                    let rel = if from.is_empty() { sub.clone() } else { format!("{from}/{sub}") };
                    // Opened again at the copy: a link swapped in since the plan is still caught.
                    let o = self.open_checked(&rel).map_err(inside)?;
                    copy_file(&o.real, &out)?;
                }
            }
            Ok(())
        })();
        if let Err(e) = built {
            let _ = if src.meta.is_dir() { std::fs::remove_dir_all(&tmp) } else { std::fs::remove_file(&tmp) };
            return Err(e);
        }
        Fs::publish(&tmp, &dst, false, src.meta.is_dir())?;
        Ok(json!({"entries": plan.len() + 1}))
    }

    /// `os_fs_trash`: move a file or folder to the OS recycle bin. A link is refused (delete it with `os_fs_delete`): the bin
    /// must never be handed a link it might follow.
    pub fn trash(&self, rel: &str) -> Result<Value, FsError> {
        let target = self.movable_checked(rel)?;
        let m = std::fs::symlink_metadata(&target).map_err(io_err)?;
        if is_link(&m) {
            return Err(FsError::BadArgs("a link is not put in the recycle bin; use Delete instead".into()));
        }
        recycle(&target)?;
        Ok(Value::Null)
    }

    /// `os_fs_delete`: remove a file, a folder (`recursive` for one that is not empty) or a link. Links are never followed: a
    /// link or junction is removed as the link, its target stays; a recursive delete does not go through links inside either.
    pub fn delete(&self, rel: &str, recursive: bool) -> Result<Value, FsError> {
        let target = self.movable_checked(rel)?;
        let m = std::fs::symlink_metadata(&target).map_err(io_err)?;
        let r = if is_link(&m) {
            if link_is_dir(&m) {
                std::fs::remove_dir(&target)
            } else {
                std::fs::remove_file(&target)
            }
        } else if m.is_dir() {
            if recursive {
                // std's remove_dir_all removes links inside as links (it never follows them).
                std::fs::remove_dir_all(&target)
            } else {
                std::fs::remove_dir(&target)
            }
        } else {
            std::fs::remove_file(&target)
        };
        r.map_err(|e| match io_err(e) {
            // Windows answers a non-empty folder with a generic code on some versions.
            FsError::Io(_) if !recursive && m.is_dir() && std::fs::read_dir(&target).map(|mut d| d.next().is_some()).unwrap_or(false) => FsError::NotEmpty,
            other => other,
        })?;
        Ok(Value::Null)
    }

    fn call_write(&self, cmd: &str, args: &Value) -> Result<Value, FsError> {
        let s = |k: &str| -> Result<&str, FsError> {
            match args.get(k) {
                Some(Value::String(s)) => Ok(s.as_str()),
                _ => Err(FsError::BadArgs(format!("{k} must be a string"))),
            }
        };
        let flag = |k: &str, d: bool| -> Result<bool, FsError> {
            match args.get(k) {
                None | Some(Value::Null) => Ok(d),
                Some(Value::Bool(b)) => Ok(*b),
                Some(_) => Err(FsError::BadArgs(format!("{k} must be true or false"))),
            }
        };
        match cmd {
            WRITE => {
                let data = s("data")?;
                let bytes = match args.get("as").and_then(Value::as_str) {
                    None | Some("text") => data.as_bytes().to_vec(),
                    Some("base64") => {
                        use base64::Engine;
                        base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| FsError::BadArgs("data is not base64".into()))?
                    }
                    Some(o) => return Err(FsError::BadArgs(format!("as must be \"text\" or \"base64\", not '{o}'"))),
                };
                if flag("append", false)? {
                    self.append(s("path")?, &bytes)
                } else {
                    self.write(s("path")?, &bytes, flag("overwrite", true)?)
                }
            }
            MKDIR => self.mkdir(s("path")?),
            RENAME => self.rename(s("from")?, s("to")?),
            COPY => self.copy(s("from")?, s("to")?),
            TRASH => self.trash(s("path")?),
            DELETE => self.delete(s("path")?, flag("recursive", false)?),
            other => Err(FsError::BadArgs(format!("'{other}' is not a file call"))),
        }
    }
}

/// A link or junction (any name-surrogate reparse point on Windows), not followed.
pub fn is_link(m: &Metadata) -> bool {
    if m.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// A link that is removed like a folder (a junction or a folder symlink on Windows); elsewhere a link is a file.
fn link_is_dir(m: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
        m.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0
    }
    #[cfg(not(windows))]
    {
        let _ = m;
        false
    }
}

/// Copy one file's bytes to a new `to` (never over an existing one), flushed.
fn copy_file(from: &Path, to: &Path) -> Result<(), FsError> {
    let mut i = open_any(from).map_err(io_err)?;
    let mut o = std::fs::OpenOptions::new().write(true).create_new(true).open(to).map_err(io_err)?;
    io::copy(&mut i, &mut o).map_err(io_err)?;
    o.sync_all().map_err(io_err)
}

/// The OS recycle bin: `SHFileOperationW` with undo on Windows.
#[cfg(windows)]
fn recycle(p: &Path) -> Result<(), FsError> {
    use windows_sys::Win32::UI::Shell::{SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE, SHFILEOPSTRUCTW};
    // The shell takes no `\\?\` path; the list ends with two NULs.
    let mut from: Vec<u16> = display(p).encode_utf16().collect();
    from.extend([0, 0]);
    // SAFETY: a zeroed struct is a valid empty SHFILEOPSTRUCTW; `from` outlives the call.
    let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    op.wFunc = FO_DELETE;
    op.pFrom = from.as_ptr();
    op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT) as _;
    // SAFETY: `op` is filled as the API wants; no window handle, so no UI.
    let r = unsafe { SHFileOperationW(&mut op) };
    if r != 0 || op.fAnyOperationsAborted != 0 {
        return Err(FsError::Io(format!("the recycle bin refused it (code {r})")));
    }
    Ok(())
}

#[cfg(not(windows))]
fn recycle(_p: &Path) -> Result<(), FsError> {
    Err(FsError::Io("this device has no recycle bin the OS can use yet; use os_fs_delete".into()))
}

/// One watched path and what it looked like last time.
#[derive(Debug, Clone)]
pub struct Watch {
    pub rel: String,
    snap: BTreeMap<String, (String, u64, Option<u64>)>,
}

/// Every app's watches, at most `fs.watchMax` per app. The app id is the frame's, never an argument.
#[derive(Debug, Default)]
pub struct Watches {
    next: u64,
    by_app: HashMap<String, BTreeMap<String, Watch>>,
}

impl Watches {
    /// Start a watch for app `app` on `rel`: its id (`w-<n>`).
    pub fn add(&mut self, fs: &Fs, app: &str, rel: &str) -> Result<String, FsError> {
        let max = fs.settings.watch_max;
        if self.by_app.get(app).map_or(0, BTreeMap::len) >= max {
            return Err(FsError::TooManyWatches(max));
        }
        let w = fs.watch_start(rel)?;
        self.next += 1;
        let id = format!("w-{}", self.next);
        self.by_app.entry(app.to_string()).or_default().insert(id.clone(), w);
        Ok(id)
    }

    /// Stop app `app`'s watch `id` (another app's id is "no such watch").
    pub fn remove(&mut self, app: &str, id: &str) -> Result<(), FsError> {
        self.by_app.get_mut(app).and_then(|m| m.remove(id)).map(|_| ()).ok_or(FsError::NoSuchWatch)
    }

    /// Drop every watch of app `app` (its frame closed).
    pub fn clear_app(&mut self, app: &str) {
        self.by_app.remove(app);
    }

    pub fn is_empty(&self) -> bool {
        self.by_app.values().all(BTreeMap::is_empty)
    }

    /// Look at every watch: `(app, watch id, path, change)` for each change, for that app's frame only.
    pub fn poll(&mut self, fs: &Fs) -> Vec<(String, String, Value)> {
        let mut out = Vec::new();
        for (app, ws) in self.by_app.iter_mut() {
            for (id, w) in ws.iter_mut() {
                for c in fs.watch_poll(w) {
                    out.push((app.clone(), id.clone(), c));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn phone_root_is_beside_the_os_home() {
        let home = std::path::Path::new("/data/user/0/app/os");
        assert_eq!(super::phone_root(home), Some(std::path::PathBuf::from("/data/user/0/app/BattalionOS")));
        assert_eq!(super::phone_root(std::path::Path::new("os")), None);
    }

    #[test]
    fn phone_root_fs_keeps_path_rules() {
        // TEST-HYGIENE-1: removed on drop (also on a panic), under TMP/TEMP.
        let t = tempfile::Builder::new().prefix("bos-fsand1-").tempdir().unwrap();
        let t = t.path();
        let home = t.join("os");
        std::fs::create_dir_all(&home).unwrap();
        let fs = super::Fs::with_root(&super::phone_root(&home).unwrap(), Some(&home), super::Settings::default()).unwrap();
        fs.call(super::WRITE, &serde_json::json!({"path": "a.txt", "data": "hi"})).unwrap();
        assert_eq!(fs.call(super::READ, &serde_json::json!({"path": "a.txt", "as": "text"})).unwrap()["data"], "hi");
        assert!(matches!(fs.call(super::READ, &serde_json::json!({"path": "../os/os.json"})), Err(super::FsError::BadPath(_))));
        // No recycle bin off Windows (a phone): trash is refused, delete works.
        #[cfg(not(windows))]
        assert!(fs.call(super::TRASH, &serde_json::json!({"path": "a.txt"})).is_err());
        fs.call(super::DELETE, &serde_json::json!({"path": "a.txt"})).unwrap();
    }

    use super::*;

    #[test]
    fn final_path_follows_the_open_handle_not_the_path() {
        // UNIFY-6: the root check resolves the OPEN handle. A file moved after it was opened reports its new place; a check
        // that resolved the path again would see the old name (gone, or by then a different file or a link).
        let t = tempfile::Builder::new().prefix("bos-fpath-").tempdir().unwrap();
        let (a, b) = (t.path().join("a.txt"), t.path().join("b.txt"));
        std::fs::write(&a, "x").unwrap();
        let f = open_any(&a).unwrap();
        std::fs::rename(&a, &b).unwrap();
        assert_eq!(final_path(&f, &a).unwrap(), std::fs::canonicalize(&b).unwrap(), "the handle's place after the move");
        // A new file at the old name is not where the handle points.
        std::fs::write(&a, "y").unwrap();
        assert_ne!(final_path(&f, &a).unwrap(), std::fs::canonicalize(&a).unwrap());
    }

    #[test]
    fn device_names_whatever_the_case_or_extension() {
        for d in ["CON", "con", "Nul.txt", "aux.tar.gz", "COM1", "lpt9.log", "PRN ", "conin$", "COM²"] {
            assert!(device_name(d), "{d}");
        }
        for ok in ["console", "nullish.txt", "COM", "COM10", "lpt", "auxiliary", "a.con"] {
            assert!(!device_name(ok), "{ok}");
        }
    }

    #[test]
    fn under_is_by_component() {
        assert!(under(Path::new("/a/b/c"), Path::new("/a/b")));
        assert!(under(Path::new("/a/b"), Path::new("/a/b")));
        assert!(!under(Path::new("/a/bc"), Path::new("/a/b")));
        assert!(!under(Path::new("/a"), Path::new("/a/b")));
    }

    #[test]
    fn display_drops_the_verbatim_prefix() {
        assert_eq!(display(Path::new(r"\\?\C:\x\y")), r"C:\x\y");
        assert_eq!(display(Path::new(r"\\?\UNC\srv\share\a")), r"\\srv\share\a");
    }

    #[test]
    fn place_new_creates_once_and_never_replaces() {
        // PHONE-PARITY-1: the no-clobber create (hard link, or a rename that never replaces where links are refused).
        let t = tempfile::Builder::new().prefix("bos-placenew-").tempdir().unwrap();
        let (tmp, target) = (t.path().join(".a.tmp"), t.path().join("a.txt"));
        std::fs::write(&tmp, b"one").unwrap();
        super::place_new(&tmp, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"one");
        assert!(!tmp.exists(), "the temp is gone");
        std::fs::write(&tmp, b"two").unwrap();
        assert_eq!(super::place_new(&tmp, &target).unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&target).unwrap(), b"one", "an existing file is never replaced");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn rename_noreplace_refuses_an_existing_name() {
        let t = tempfile::Builder::new().prefix("bos-noreplace-").tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();
        assert_eq!(super::rename_noreplace(&a, &b).unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
        std::fs::remove_file(&b).unwrap();
        super::rename_noreplace(&a, &b).unwrap();
        assert_eq!(std::fs::read(&b).unwrap(), b"a");
    }
}

/// Put file `tmp` at `target` only when nothing is there, the check and the create as one step; `tmp` is gone afterwards. A
/// hard link does that where the file system allows links. PHONE-PARITY-1: an Android app may not make hard links (SELinux
/// denies `link` to untrusted apps, so every new-file write of a page failed with PermissionDenied there), and FAT/exFAT have
/// none: then a rename that never replaces ([`rename_noreplace`]) does the same. An existing `target` is AlreadyExists either way.
fn place_new(tmp: &Path, target: &Path) -> std::io::Result<()> {
    match std::fs::hard_link(tmp, target) {
        Ok(()) => std::fs::remove_file(tmp),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(e),
        Err(link_err) => match rename_noreplace(tmp, target) {
            Err(e) if e.kind() == std::io::ErrorKind::Unsupported => Err(link_err),
            r => r,
        },
    }
}

/// `rename(from, to)` that fails with AlreadyExists instead of replacing `to` (Linux and Android: renameat2 RENAME_NOREPLACE).
/// Unsupported where the kernel or the file system has no such rename.
#[cfg(any(target_os = "linux", all(bos_mobile, not(target_os = "ios"))))]
fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    const RENAME_NOREPLACE: libc::c_uint = 1;
    let (a, b) = (std::ffi::CString::new(from.as_os_str().as_bytes())?, std::ffi::CString::new(to.as_os_str().as_bytes())?);
    // SAFETY: two NUL-terminated paths that outlive the call; renameat2 reads them and keeps no pointer.
    let r = unsafe { libc::syscall(libc::SYS_renameat2, libc::AT_FDCWD, a.as_ptr(), libc::AT_FDCWD, b.as_ptr(), RENAME_NOREPLACE) };
    if r == 0 {
        return Ok(());
    }
    let e = std::io::Error::last_os_error();
    match e.raw_os_error() {
        Some(libc::ENOSYS) | Some(libc::EINVAL) => Err(std::io::Error::new(std::io::ErrorKind::Unsupported, e)),
        _ => Err(e),
    }
}

#[cfg(not(any(target_os = "linux", all(bos_mobile, not(target_os = "ios")))))]
fn rename_noreplace(_from: &Path, _to: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "no rename that never replaces on this platform"))
}
