// SPDX-License-Identifier: MPL-2.0
//! BOS-TERM-1: the BattalionOS terminal. A command-line program (a CLI or a TUI) runs on a pseudo terminal the OS holds (ConPTY on
//! Windows, openpty on Linux and macOS, through `portable-pty`), so no outside console window ever opens for it. Knows no app and
//! no tool by name; the desktop draws each session in an OS window of its own (xterm.js).
//!
//! ```text
//! open {command, args, cwd?, title?, env?, cols, rows}   command: a bare name (found on the BattalionOS Path, then the PATH) or a
//!   -> session id                                         full path; BOS_PATH set and first on PATH; BATTALION_* never passed on;
//!                                                         OS-ENV-1: BOS_APP_DATA, XDG_CONFIG_HOME / XDG_DATA_HOME and the installed
//!                                                         apps' exports.env ([`crate::appenv`])
//! attach(id, sink) -> what it printed so far              from then on every chunk goes to the sink, then Exit once
//! write(id, bytes)   resize(id, cols, rows)   kill(id)    kill ends the program and everything it started (its job / group)
//! ```
//!
//! Apps: `terminal.open {command, args?, cwd?, title?, env?}` -> `{terminal}` and `terminal.close {terminal}` (their own sessions
//! only), behind the manifest permission `terminal` (bos.terminal 1.1.0), from the process part and the page. Numbers are os.json
//! `terminal` settings ([`TerminalSettings`]).

use crate::caps::{Caller, CapError, Capability};
use crate::Paths;
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// The os.json section of the terminal.
pub const SECTION: &str = "terminal";

/// os.json `terminal`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TerminalSettings {
    /// How many terminals run at once (every app and the shell together).
    pub max_sessions: usize,
    /// How many bytes of output a session keeps for a view that attaches late.
    pub backlog_bytes: usize,
    /// The size a terminal starts at, before its view says its own.
    pub cols: u16,
    pub rows: u16,
    /// The largest size a view may ask for.
    pub max_cols: u16,
    pub max_rows: u16,
    /// The bytes one read from the terminal takes (one output event at most).
    pub read_chunk: usize,
    /// The longest command, argument, title or variable an app may hand in (bytes), and how many arguments / variables.
    pub max_text: usize,
    pub max_args: usize,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        TerminalSettings { max_sessions: 16, backlog_bytes: 256 * 1024, cols: 100, rows: 30, max_cols: 1000, max_rows: 500, read_chunk: 16 * 1024, max_text: 4096, max_args: 64 }
    }
}

impl TerminalSettings {
    pub fn load(paths: &Paths) -> TerminalSettings {
        battalion_app_api::settings::section(&paths.os_json(), SECTION)
    }
}

/// What to run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenSpec {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub title: Option<String>,
    /// Variables set on top of the OS's (never `BATTALION_*`, `BOS_PATH`, `BOS_APP_DATA` or `PATH`).
    pub env: BTreeMap<String, String>,
    /// OS-ENV-1, the OS's own callers only (never read from an app's call): the tool the session runs when `command` is a shell
    /// around it (Settings > Path), so the session gets that tool's data folder. See [`data_dir_for`].
    #[serde(skip)]
    pub tool: Option<String>,
}

/// What a session tells its view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TermEvent {
    /// Bytes the program printed (raw: escape sequences included).
    Output(Vec<u8>),
    /// It ended: its exit code (`None` when it was killed or the code is unknown).
    Exit(Option<i32>),
}

/// Where a session's events go once its view attached.
pub type Sink = Arc<dyn Fn(TermEvent) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TermError {
    pub code: &'static str,
    pub message: String,
}

impl TermError {
    fn new(code: &'static str, message: impl Into<String>) -> TermError {
        TermError { code, message: message.into() }
    }
}

impl std::fmt::Display for TermError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl From<TermError> for CapError {
    fn from(e: TermError) -> CapError {
        CapError::new(e.code, e.message)
    }
}

/// One running (or ended) session as its view sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub id: u64,
    /// Who opened it: an app id, or `os` for the shell.
    pub owner: String,
    /// LOCK-PERSON-1: whose it is (a uid). Only this person's windows and apps reach it.
    pub user: String,
    pub title: String,
    pub command: String,
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

/// The state a reader thread and the view share.
struct Shared {
    backlog: VecDeque<u8>,
    sink: Option<Sink>,
    exit: Option<Option<i32>>,
}

struct Session {
    info: SessionInfo,
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    job: crate::job::Job,
    shared: Arc<Mutex<Shared>>,
}

impl Session {
    fn end(&self) {
        let _ = self.killer.lock().unwrap_or_else(|p| p.into_inner()).kill();
        self.job.kill();
    }
}

/// Every terminal of this OS.
pub struct Terminals {
    paths: Paths,
    settings: TerminalSettings,
    next: AtomicU64,
    sessions: Mutex<HashMap<u64, Arc<Session>>>,
}

impl Terminals {
    pub fn new(paths: Paths, settings: TerminalSettings) -> Arc<Terminals> {
        Arc::new(Terminals { paths, settings, next: AtomicU64::new(1), sessions: Mutex::new(HashMap::new()) })
    }

    pub fn settings(&self) -> &TerminalSettings {
        &self.settings
    }

    fn get(&self, id: u64) -> Result<Arc<Session>, TermError> {
        self.sessions.lock().unwrap_or_else(|p| p.into_inner()).get(&id).cloned().ok_or_else(|| TermError::new("not_found", format!("no terminal {id}")))
    }

    /// Session `id`, for person `user` (LOCK-PERSON-1: another person's is `not_found`, as one that is not there).
    pub fn of(&self, user: &crate::paths::UserId, id: u64) -> Result<SessionInfo, TermError> {
        self.info(id).ok().filter(|i| i.user == user.as_str()).ok_or_else(|| TermError::new("not_found", format!("no terminal {id}")))
    }

    /// LOCK-PERSON-1: person `user` is gone from this host: their terminals end.
    pub fn kill_of(&self, user: &str) {
        let ids: Vec<u64> = self.sessions.lock().unwrap_or_else(|p| p.into_inner()).iter().filter(|(_, s)| s.info.user == user).map(|(id, _)| *id).collect();
        for id in ids {
            let _ = self.kill(id);
        }
    }

    /// Start `spec` for `owner` (an app id, or `os`). The program runs until it ends or [`Terminals::kill`].
    pub fn open(&self, owner: &str, spec: &OpenSpec) -> Result<SessionInfo, TermError> {
        self.open_as(&self.paths.user(), owner, spec)
    }

    /// UR-4: as [`Self::open`], for a session of `user` (the data folders it gets are that user's).
    pub fn open_as(&self, user: &crate::paths::UserId, owner: &str, spec: &OpenSpec) -> Result<SessionInfo, TermError> {
        let user_paths = self.paths.system().as_user(user);
        self.check(spec)?;
        {
            let s = self.sessions.lock().unwrap_or_else(|p| p.into_inner());
            if s.values().filter(|x| x.shared.lock().unwrap_or_else(|p| p.into_inner()).exit.is_none()).count() >= self.settings.max_sessions {
                return Err(TermError::new("busy", format!("{} terminals are open already; close one first", self.settings.max_sessions)));
            }
        }
        let (program, pre) = resolve(&self.paths, &spec.command).ok_or_else(|| TermError::new("not_found", format!("no command '{}' on the BattalionOS Path or the PATH", spec.command)))?;
        let cwd = match spec.cwd.as_deref().filter(|c| !c.trim().is_empty()) {
            Some(c) if Path::new(c).is_dir() => PathBuf::from(c),
            Some(c) => return Err(TermError::new("bad-args", format!("'{c}' is not a folder"))),
            None => default_cwd(&self.paths),
        };
        let mut cmd = CommandBuilder::new(&program);
        cmd.args(pre.iter().chain(spec.args.iter()));
        cmd.cwd(&cwd);
        for k in crate::process::os_env_remove(&[]) {
            cmd.env_remove(k);
        }
        let mut env: Vec<(String, String)> = vec![("TERM".into(), "xterm-256color".into()), ("COLORTERM".into(), "truecolor".into())];
        env.extend(spec.env.iter().map(|(k, v)| (k.clone(), v.clone())));
        crate::tools::apply_to_env(&self.paths, &mut env);
        crate::appenv::apply(&user_paths, &data_dir_for(&user_paths, owner, spec), &mut env);
        for (k, v) in &env {
            cmd.env(k, v);
        }
        let size = PtySize { rows: self.settings.rows, cols: self.settings.cols, pixel_width: 0, pixel_height: 0 };
        let pair = native_pty_system().openpty(size).map_err(|e| TermError::new("internal", format!("no pseudo terminal: {e}")))?;
        let mut child = pair.slave.spawn_command(cmd).map_err(|e| TermError::new("upstream", format!("'{}' did not start: {e}", program.display())))?;
        drop(pair.slave);
        let job = crate::job::Job::new().map_err(|e| TermError::new("internal", e.to_string()))?;
        if let Some(pid) = child.process_id() {
            if let Err(e) = job.assign(pid) {
                // ConPTY / openpty still end it with the session; the job only also catches what it starts.
                eprintln!("terminal: the job of pid {pid}: {e}");
            }
        }
        let reader = pair.master.try_clone_reader().map_err(|e| TermError::new("internal", e.to_string()))?;
        let writer = pair.master.take_writer().map_err(|e| TermError::new("internal", e.to_string()))?;
        let killer = child.clone_killer();
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let title = spec.title.clone().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| spec.command.clone());
        let info = SessionInfo { id, owner: owner.to_string(), user: user.to_string(), title, command: spec.command.clone(), running: true, exit_code: None };
        let shared = Arc::new(Mutex::new(Shared { backlog: VecDeque::new(), sink: None, exit: None }));
        let writer = Arc::new(Mutex::new(writer));
        let session = Arc::new(Session { info: info.clone(), master: Mutex::new(pair.master), writer: writer.clone(), killer: Mutex::new(killer), job, shared: shared.clone() });
        self.sessions.lock().unwrap_or_else(|p| p.into_inner()).insert(id, session);

        let (keep, chunk) = (self.settings.backlog_bytes, self.settings.read_chunk.max(1));
        let out = shared.clone();
        let read = std::thread::Builder::new().name(format!("bos-term-{id}-read")).spawn(move || pump(reader, out, writer, keep, chunk));
        let done = shared;
        let _ = std::thread::Builder::new().name(format!("bos-term-{id}-wait")).spawn(move || {
            let code = child.wait().ok().map(|s| s.exit_code() as i32);
            // The last output first: on Windows the reader ends only once the pseudo terminal closes, so it is not waited for there.
            if let (false, Ok(r)) = (cfg!(windows), read) {
                let _ = r.join();
            }
            let mut g = done.lock().unwrap_or_else(|p| p.into_inner());
            g.exit = Some(code);
            if let Some(s) = g.sink.clone() {
                s(TermEvent::Exit(code));
            }
        });
        Ok(info)
    }

    fn check(&self, spec: &OpenSpec) -> Result<(), TermError> {
        let max = self.settings.max_text;
        let too_long = |s: &str| s.len() > max || s.contains('\0');
        if spec.command.trim().is_empty() || too_long(&spec.command) {
            return Err(TermError::new("bad-args", "'command' is a program name or path"));
        }
        if spec.args.len() > self.settings.max_args || spec.env.len() > self.settings.max_args {
            return Err(TermError::new("bad-args", format!("at most {} arguments and {} variables", self.settings.max_args, self.settings.max_args)));
        }
        if spec.args.iter().any(|a| too_long(a)) || spec.title.as_deref().is_some_and(too_long) || spec.cwd.as_deref().is_some_and(too_long) {
            return Err(TermError::new("bad-args", format!("an argument, the title or the folder is longer than {max} bytes")));
        }
        for (k, v) in &spec.env {
            let u = k.to_ascii_uppercase();
            let name_ok = !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') && !k.as_bytes()[0].is_ascii_digit();
            if !name_ok || too_long(v) || u.starts_with("BATTALION_") || u == battalion_app_api::env::BOS_PATH || u == battalion_app_api::env::BOS_APP_DATA || u == "PATH" {
                return Err(TermError::new("bad-args", format!("variable '{k}' may not be set (a name of letters, digits and _, never BATTALION_*, BOS_PATH, BOS_APP_DATA or PATH)")));
            }
        }
        Ok(())
    }

    /// The view of session `id` is ready: what it printed so far (and its exit when it ended), then every event to `sink`.
    pub fn attach(&self, id: u64, sink: Sink) -> Result<(Vec<u8>, Option<Option<i32>>), TermError> {
        let s = self.get(id)?;
        let mut g = s.shared.lock().unwrap_or_else(|p| p.into_inner());
        g.sink = Some(sink);
        Ok((g.backlog.iter().copied().collect(), g.exit))
    }

    /// Keys the person typed (or pasted), as bytes.
    pub fn write(&self, id: u64, data: &[u8]) -> Result<(), TermError> {
        let s = self.get(id)?;
        let mut w = s.writer.lock().unwrap_or_else(|p| p.into_inner());
        w.write_all(data).and_then(|_| w.flush()).map_err(|e| TermError::new("closed", format!("terminal {id} takes no input: {e}")))
    }

    /// The view's size in character cells.
    pub fn resize(&self, id: u64, cols: u16, rows: u16) -> Result<(), TermError> {
        if cols == 0 || rows == 0 || cols > self.settings.max_cols || rows > self.settings.max_rows {
            return Err(TermError::new("bad-args", format!("a size is 1..{} columns by 1..{} rows", self.settings.max_cols, self.settings.max_rows)));
        }
        let s = self.get(id)?;
        let m = s.master.lock().unwrap_or_else(|p| p.into_inner());
        m.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).map_err(|e| TermError::new("internal", e.to_string()))
    }

    /// End session `id` (its window closed, or its owner asked): the program and everything it started, then forget it.
    pub fn kill(&self, id: u64) -> Result<(), TermError> {
        let s = self.sessions.lock().unwrap_or_else(|p| p.into_inner()).remove(&id).ok_or_else(|| TermError::new("not_found", format!("no terminal {id}")))?;
        s.shared.lock().unwrap_or_else(|p| p.into_inner()).sink = None;
        s.end();
        Ok(())
    }

    /// End every session (the OS is ending).
    pub fn kill_all(&self) {
        let all: Vec<Arc<Session>> = self.sessions.lock().unwrap_or_else(|p| p.into_inner()).drain().map(|(_, s)| s).collect();
        for s in all {
            s.end();
        }
    }

    pub fn info(&self, id: u64) -> Result<SessionInfo, TermError> {
        let s = self.get(id)?;
        let exit = s.shared.lock().unwrap_or_else(|p| p.into_inner()).exit;
        Ok(SessionInfo { running: exit.is_none(), exit_code: exit.flatten(), ..s.info.clone() })
    }
}

impl Drop for Terminals {
    fn drop(&mut self) {
        self.kill_all();
    }
}

/// LOCK-PERSON-1: is `data` only what a terminal view answers by itself (where the cursor is, what it is, that it has the focus), and no
/// key of anyone's? Programs ask, and wait for it, also while nobody is there.
pub fn is_auto_reply(data: &[u8]) -> bool {
    let mut rest = data;
    while let Some(r) = rest.strip_prefix(b"\x1b[") {
        let Some(n) = r.iter().position(|b| !(b.is_ascii_digit() || b"?>;$".contains(b))) else { return false };
        // R: cursor position; n: status; c: device; y (after $): mode; I, O with nothing before: focus.
        let ok = match r[n] {
            b'R' => r[..n].contains(&b';'),
            b'n' | b'c' => n > 0,
            b'y' => n > 0 && r[n - 1] == b'$',
            b'I' | b'O' => n == 0,
            _ => false,
        };
        if !ok {
            return false;
        }
        rest = &r[n + 1..];
    }
    rest.is_empty() && !data.is_empty()
}

/// Read the terminal until it closes: into the backlog (the newest `keep` bytes) and to the sink once there is one.
/// While no view is attached the session answers a cursor-position request (`ESC[6n`) itself: ConPTY asks one at start and the
/// program waits for the answer (a view's xterm.js answers it from then on).
fn pump(mut reader: Box<dyn Read + Send>, shared: Arc<Mutex<Shared>>, writer: Arc<Mutex<Box<dyn Write + Send>>>, keep: usize, chunk: usize) {
    let mut buf = vec![0u8; chunk];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        let mut g = shared.lock().unwrap_or_else(|p| p.into_inner());
        g.backlog.extend(&buf[..n]);
        let over = g.backlog.len().saturating_sub(keep);
        g.backlog.drain(..over);
        match g.sink.clone() {
            Some(s) => s(TermEvent::Output(buf[..n].to_vec())),
            None if buf[..n].windows(4).any(|w| w == b"[6n") => {
                let mut w = writer.lock().unwrap_or_else(|p| p.into_inner());
                let _ = w.write_all(b"[1;1R").and_then(|_| w.flush());
            }
            None => {}
        }
    }
}

/// Where a terminal starts when nobody names a folder: the person's home folder, else the OS's own.
/// OS-ENV-1: the data folder (`BOS_APP_DATA`) of a session `owner` opens: the folder of the app that placed the tool it runs
/// (`spec.tool`, else `command` as a bare name, found on the BattalionOS Path); else the opening app's own; else, opened by the OS,
/// a folder of the command's own (`<home>/data/_tools/<name>`).
pub fn data_dir_for(paths: &Paths, owner: &str, spec: &OpenSpec) -> PathBuf {
    let tool = spec.tool.as_deref().filter(|t| !t.trim().is_empty());
    let named = tool.unwrap_or(&spec.command);
    if let Some(dir) = crate::tools::find(paths, named).and_then(|t| t.app).and_then(|a| crate::appenv::app_data_dir(paths, &a)) {
        return dir;
    }
    if owner != OS_OWNER {
        if let Some(dir) = crate::appenv::app_data_dir(paths, owner) {
            return dir;
        }
    }
    crate::appenv::tool_data_dir(paths, named)
}

/// The owner name of a session the OS itself opens.
pub const OS_OWNER: &str = "os";

fn default_cwd(paths: &Paths) -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_dir()).unwrap_or_else(|| paths.root().to_path_buf())
}

/// The program for `command` and the arguments that go before the caller's: a full path as given; a bare name as a process the
/// OS starts finds it (the BattalionOS Path first, then the PATH it would have had). On Windows a tool's real `.exe` is started
/// rather than its `.cmd` shim, and a batch file goes through `cmd.exe /d /c`.
pub fn resolve(paths: &Paths, command: &str) -> Option<(PathBuf, Vec<String>)> {
    let given = Path::new(command);
    let file = if given.is_absolute() {
        given.is_file().then(|| given.to_path_buf())?
    } else if let Some(t) = crate::tools::find(paths, command) {
        let startable = |p: &Path| !cfg!(windows) || ext_is(p, &["exe", "com"]);
        t.target.map(PathBuf::from).filter(|p| startable(p) && p.is_file()).unwrap_or_else(|| PathBuf::from(&t.path))
    } else {
        search_path(command)?
    };
    if cfg!(windows) && ext_is(&file, &["cmd", "bat"]) {
        let comspec = std::env::var_os("ComSpec").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("cmd.exe"));
        return Some((comspec, vec!["/d".into(), "/c".into(), file.display().to_string()]));
    }
    Some((file, Vec::new()))
}

/// BOS-TERM-2: `command` (a tool's bare name) run from the person's command shell, which stays open after it ends: a CLI that needs
/// arguments prints its usage and the person types the next command (`starbase tui`), with the BattalionOS Path first as for any
/// terminal program. Windows: `%ComSpec% /d /k <command> <args>`; elsewhere `sh -c '"$@"; exec "${SHELL:-/bin/sh}" -i' sh <command>
/// <args>`. Only a plain name (letters, digits, `.`, `-`, `_`) is taken: it reaches a shell's command line.
pub fn in_shell(command: &str, args: &[String]) -> Result<(String, Vec<String>), String> {
    let plain = !command.is_empty() && command.len() <= 64 && command.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) && !command.starts_with(['-', '.']);
    if !plain {
        return Err(format!("'{command}' is not a tool name"));
    }
    if cfg!(windows) {
        let comspec = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into());
        Ok((comspec, ["/d", "/k", command].into_iter().map(String::from).chain(args.iter().cloned()).collect()))
    } else {
        let script = r#""$@"; exec "${SHELL:-/bin/sh}" -i"#;
        Ok(("/bin/sh".into(), ["-c", script, "sh", command].into_iter().map(String::from).chain(args.iter().cloned()).collect()))
    }
}

fn ext_is(p: &Path, exts: &[&str]) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| exts.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// A bare name on the OS's own PATH (with PATHEXT on Windows).
fn search_path(name: &str) -> Option<PathBuf> {
    if name.contains(['/', '\\', ':', '\0']) {
        return None;
    }
    let exts: Vec<String> = if cfg!(windows) {
        let mut v = vec![String::new()];
        v.extend(std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into()).split(';').filter(|e| !e.is_empty()).map(|e| e.to_string()));
        v
    } else {
        vec![String::new()]
    };
    std::env::split_paths(&std::env::var_os("PATH")?).flat_map(|d| exts.iter().map(move |e| d.join(format!("{name}{e}")))).find(|p| p.is_file())
}

// ---- the capability ----------------------------------------------------------------------------------------------------------

/// The shell's half of `terminal.open`: show session `info` in an OS window of its own. An `Err` ends the session again.
pub type Opener = dyn Fn(&SessionInfo) -> Result<(), String> + Send + Sync;

/// `terminal.*` (bos.terminal 1.1.0, permission `terminal`): `terminal.open {command, args?, cwd?, title?, env?}` starts the
/// program in a BattalionOS terminal window and answers `{terminal}`; `terminal.close {terminal}` ends one of the app's own.
pub struct TerminalCap {
    terminals: Arc<Terminals>,
    opener: Arc<Opener>,
}

impl TerminalCap {
    pub fn new(terminals: Arc<Terminals>, opener: Arc<Opener>) -> TerminalCap {
        TerminalCap { terminals, opener }
    }
}

impl Capability for TerminalCap {
    fn prefix(&self) -> &'static str {
        "terminal."
    }
    fn permission(&self) -> Option<&'static str> {
        Some(battalion_app_api::manifest::PERM_TERMINAL)
    }
    fn call(&self, caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        match cmd {
            "terminal.open" => {
                let spec: OpenSpec = serde_json::from_value(args.clone()).map_err(|e| CapError::bad_args(format!("{{command, args?, cwd?, title?, env?}}: {e}")))?;
                let info = self.terminals.open_as(&caller.user, &caller.id, &spec)?;
                if let Err(e) = (self.opener)(&info) {
                    let _ = self.terminals.kill(info.id);
                    return Err(CapError::new("internal", format!("the terminal window did not open: {e}")));
                }
                Ok(json!({"terminal": info.id, "title": info.title}))
            }
            "terminal.close" => {
                let id = args.get("terminal").and_then(Value::as_u64).ok_or_else(|| CapError::bad_args("'terminal' (the id terminal.open answered) is needed"))?;
                match self.terminals.of(&caller.user, id) {
                    Ok(i) if i.owner == caller.id => {
                        self.terminals.kill(id)?;
                        Ok(json!({"closed": true}))
                    }
                    _ => Err(CapError::new("not_found", format!("app '{}' has no terminal {id}", caller.id))),
                }
            }
            _ => Err(CapError::new("unknown", format!("'{cmd}' is not a terminal call"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn home() -> (tempfile::TempDir, Paths) {
        let d = tempfile::tempdir().unwrap();
        let p = Paths::new(d.path());
        std::fs::create_dir_all(p.bin()).unwrap();
        (d, p)
    }

    /// A program that prints `text` (and with `wait` reads one line first, echoing it).
    fn shell(script: &str) -> OpenSpec {
        if cfg!(windows) {
            OpenSpec { command: "cmd".into(), args: vec!["/d".into(), "/c".into(), script.into()], ..Default::default() }
        } else {
            OpenSpec { command: "sh".into(), args: vec!["-c".into(), script.into()], ..Default::default() }
        }
    }

    /// Attach as a view would: collect the output and the exit, and answer a cursor-position request as xterm.js does.
    fn collect(t: &Arc<Terminals>, id: u64) -> (Arc<Mutex<Vec<u8>>>, Arc<Mutex<Option<Option<i32>>>>) {
        let out = Arc::new(Mutex::new(Vec::new()));
        let exit = Arc::new(Mutex::new(None));
        let (o, x, me) = (out.clone(), exit.clone(), Arc::downgrade(t));
        let (back, ended) = t
            .attach(
                id,
                Arc::new(move |e| match e {
                    TermEvent::Output(b) => {
                        if b.windows(4).any(|w| w == b"[6n") {
                            if let Some(t) = me.upgrade() {
                                let _ = t.write(id, b"[1;1R");
                            }
                        }
                        o.lock().unwrap().extend(b)
                    }
                    TermEvent::Exit(c) => *x.lock().unwrap() = Some(c),
                }),
            )
            .unwrap();
        out.lock().unwrap().splice(0..0, back);
        if ended.is_some() {
            *exit.lock().unwrap() = ended;
        }
        (out, exit)
    }

    fn until(what: impl Fn() -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            if what() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    #[test]
    fn what_a_view_answers_by_itself_is_told_from_keys() {
        for yes in ["\x1b[1;1R", "\x1b[0n", "\x1b[?1;2c", "\x1b[>0;276;0c", "\x1b[?2026;2$y", "\x1b[I", "\x1b[O", "\x1b[1;1R\x1b[?1;2c"] {
            assert!(is_auto_reply(yes.as_bytes()), "{yes:?}");
        }
        // Text, Enter, arrows, F3 (with a modifier it looks nearly like a cursor answer and is let through), a paste, a mixed one.
        for no in ["", "a", "\r", "\x03", "\x1b", "\x1b[A", "\x1b[R", "\x1b[3~", "\x1b[200~rm\x1b[201~", "\x1b[1;1Rdel", "x\x1b[0n"] {
            assert!(!is_auto_reply(no.as_bytes()), "{no:?}");
        }
    }

    #[test]
    fn a_terminal_is_its_persons() {
        let (_d, p) = home();
        let t = Terminals::new(p, TerminalSettings::default());
        let (owner, sam) = (crate::paths::UserId::owner(), crate::paths::UserId::new("sam").unwrap());
        let spec = shell(if cfg!(windows) { "ping -n 30 127.0.0.1" } else { "sleep 30" });
        let (a, b) = (t.open_as(&owner, "os", &spec).unwrap().id, t.open_as(&sam, "os", &spec).unwrap().id);
        assert!(t.of(&owner, a).is_ok() && t.of(&sam, b).is_ok());
        assert_eq!(t.of(&sam, a).unwrap_err().code, "not_found");
        t.kill_of("sam");
        assert!(t.info(b).is_err() && t.info(a).unwrap().running);
    }

    #[test]
    fn a_program_runs_on_the_pseudo_terminal_with_the_os_path_first_and_its_exit_code_comes_back() {
        let (_d, p) = home();
        let t = Terminals::new(p.clone(), TerminalSettings::default());
        let script = if cfg!(windows) { "echo BOS=%BOS_PATH%& exit 7" } else { "echo BOS=$BOS_PATH; echo PATH=$PATH; exit 7" };
        let i = t.open("os", &shell(script)).unwrap();
        let (out, exit) = collect(&t, i.id);
        assert!(until(|| exit.lock().unwrap().is_some()), "it ends");
        assert!(until(|| String::from_utf8_lossy(&out.lock().unwrap()).contains("BOS=")), "output arrives");
        let text = String::from_utf8_lossy(&out.lock().unwrap()).to_string();
        assert!(text.contains(&p.bin().display().to_string()), "BOS_PATH holds the OS tools folder: {text}");
        assert_eq!(*exit.lock().unwrap(), Some(Some(7)));
        assert!(!t.info(i.id).unwrap().running);
    }

    #[test]
    fn input_reaches_the_program_and_resize_is_taken() {
        let (_d, p) = home();
        let t = Terminals::new(p, TerminalSettings::default());
        // cmd expands %X% when it reads the line, so the delayed !X! (cmd /v:on) shows what set /p read.
        let spec = if cfg!(windows) {
            OpenSpec { command: "cmd".into(), args: vec!["/v:on".into(), "/d".into(), "/c".into(), "echo READY& set /p X=& echo GOT=!X!".into()], ..Default::default() }
        } else {
            shell("echo READY; read X; echo GOT=$X")
        };
        let i = t.open("os", &spec).unwrap();
        let (out, exit) = collect(&t, i.id);
        t.resize(i.id, 120, 40).unwrap();
        assert_eq!(t.resize(i.id, 0, 40).unwrap_err().code, "bad-args");
        assert!(until(|| String::from_utf8_lossy(&out.lock().unwrap()).contains("READY")));
        t.write(i.id, b"hello\r").unwrap();
        assert!(until(|| exit.lock().unwrap().is_some()));
        assert!(until(|| String::from_utf8_lossy(&out.lock().unwrap()).contains("GOT=hello")), "{}", String::from_utf8_lossy(&out.lock().unwrap()));
    }

    /// BOS-TERM-2: a tool run from the person's shell prints its output, and the shell stays open for the next command.
    #[test]
    fn a_tool_in_the_shell_runs_from_the_os_path_and_the_shell_stays_for_the_next_command() {
        let (_d, p) = home();
        if cfg!(windows) {
            std::fs::write(p.bin().join("bos-term-hello.cmd"), "@echo HELLO-FROM-TOOL\r\n@exit /b 2\r\n").unwrap();
        } else {
            let f = p.bin().join("bos-term-hello");
            std::fs::write(&f, "#!/bin/sh\necho HELLO-FROM-TOOL\nexit 2\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let t = Terminals::new(p, TerminalSettings::default());
        let (command, args) = in_shell("bos-term-hello", &[]).unwrap();
        let i = t.open("os", &OpenSpec { command, args, ..Default::default() }).unwrap();
        let (out, exit) = collect(&t, i.id);
        let text = || String::from_utf8_lossy(&out.lock().unwrap()).to_string();
        assert!(until(|| text().contains("HELLO-FROM-TOOL")), "{}", text());
        std::thread::sleep(Duration::from_millis(300));
        assert!(exit.lock().unwrap().is_none(), "the shell stays open after the tool ends: {}", text());
        t.write(i.id, b"exit 5\r").unwrap();
        assert!(until(|| exit.lock().unwrap().is_some()), "{}", text());
        assert_eq!(*exit.lock().unwrap(), Some(Some(5)));
        for bad in ["", "a&b", "a b", "x|y", "-rf", "..", "a\"b", "%PATH%", "$(x)"] {
            assert!(in_shell(bad, &[]).is_err(), "{bad}");
        }
    }

    #[test]
    fn kill_ends_a_running_program_and_forgets_it() {
        let (_d, p) = home();
        let t = Terminals::new(p, TerminalSettings::default());
        let script = if cfg!(windows) { "ping -n 60 127.0.0.1 >nul" } else { "sleep 60" };
        let i = t.open("os", &shell(script)).unwrap();
        let pid_alive = t.info(i.id).unwrap().running;
        assert!(pid_alive);
        t.kill(i.id).unwrap();
        assert_eq!(t.info(i.id).unwrap_err().code, "not_found");
        assert_eq!(t.kill(i.id).unwrap_err().code, "not_found");
    }

    #[test]
    fn output_before_the_view_attaches_is_kept_and_the_newest_bytes_win() {
        let (_d, p) = home();
        let t = Terminals::new(p, TerminalSettings { backlog_bytes: 64, ..TerminalSettings::default() });
        let script = if cfg!(windows) { "echo EARLY-LINE" } else { "echo EARLY-LINE" };
        let i = t.open("os", &shell(script)).unwrap();
        assert!(until(|| !t.info(i.id).unwrap().running));
        std::thread::sleep(Duration::from_millis(300));
        let (out, exit) = collect(&t, i.id);
        assert!(String::from_utf8_lossy(&out.lock().unwrap()).contains("EARLY-LINE"));
        assert!(out.lock().unwrap().len() <= 64);
        assert!(exit.lock().unwrap().is_some(), "a late view hears the exit too");
    }

    #[test]
    fn bad_specs_are_refused_before_anything_starts() {
        let (_d, p) = home();
        let t = Terminals::new(p, TerminalSettings { max_sessions: 1, ..TerminalSettings::default() });
        let code = |s: OpenSpec| t.open("app", &s).unwrap_err().code;
        assert_eq!(code(OpenSpec::default()), "bad-args");
        assert_eq!(code(OpenSpec { command: "no-such-tool-bos-term".into(), ..Default::default() }), "not_found");
        let with_env = |k: &str| OpenSpec { env: BTreeMap::from([(k.to_string(), "x".to_string())]), ..shell("echo") };
        for k in ["BATTALION_HOME", "PATH", "Path", "BOS_PATH", "BOS_APP_DATA", "bos_app_data", "A=B", "1X", ""] {
            assert_eq!(code(with_env(k)), "bad-args", "{k}");
        }
        assert_eq!(code(OpenSpec { cwd: Some("/no/such/folder/bos".into()), ..shell("echo") }), "bad-args");
        let script = if cfg!(windows) { "ping -n 30 127.0.0.1 >nul" } else { "sleep 30" };
        let first = t.open("app", &shell(script)).unwrap();
        assert_eq!(code(shell("echo")), "busy", "terminal.maxSessions");
        t.kill(first.id).unwrap();
    }

    /// OS-ENV-1: app `id` installed (version 1.0.0) with `exports.env`.
    fn install(p: &Paths, id: &str, exports: Value) {
        let dir = p.version_dir(id, "1.0.0").unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let m = json!({"manifest": 1, "id": id, "name": id, "version": "1.0.0", "contract": {"min": 1, "max": 1}, "ui": {"entry": "index.html"}, "exports": {"env": exports}});
        std::fs::write(dir.join("app.json"), m.to_string()).unwrap();
        std::fs::write(p.current_json(id).unwrap(), r#"{"version":"1.0.0","state":"stopped"}"#).unwrap();
    }

    /// OS-ENV-1: a tool app `app` placed in the OS tools folder (its entry and its tools.json record), printing `body`.
    fn place_tool(p: &Paths, name: &str, app: &str, posix: &str, cmd: &str) {
        let (file, body) = if cfg!(windows) { (format!("{name}.cmd"), format!("@echo off\r\n{cmd}\r\n")) } else { (name.to_string(), format!("#!/bin/sh\n{posix}\n")) };
        let f = p.bin().join(&file);
        std::fs::write(&f, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::create_dir_all(p.etc()).unwrap();
        let rec = json!({name: {"app": app, "version": "1.0.0", "file": file, "target": "missing/so-the-entry-runs"}});
        std::fs::write(p.etc().join("tools.json"), rec.to_string()).unwrap();
    }

    /// OS-ENV-1: a tool in a terminal gets its app's data folder (created, XDG under it) and every installed app's exports.
    #[test]
    fn a_tool_gets_its_apps_data_folder_xdg_and_the_installed_exports() {
        let (_d, p) = home();
        install(&p, "svcx", json!({"BOS_SVCX_HOME": "."}));
        install(&p, "starx", json!({}));
        place_tool(&p, "bos-term-env", "starx", "echo D=$BOS_APP_DATA; echo C=$XDG_CONFIG_HOME; echo S=$BOS_SVCX_HOME", "echo D=%BOS_APP_DATA%& echo C=%XDG_CONFIG_HOME%& echo S=%BOS_SVCX_HOME%");
        let t = Terminals::new(p.clone(), TerminalSettings::default());
        let i = t.open("os", &OpenSpec { command: "bos-term-env".into(), ..Default::default() }).unwrap();
        let (out, exit) = collect(&t, i.id);
        assert!(until(|| exit.lock().unwrap().is_some()));
        assert!(until(|| String::from_utf8_lossy(&out.lock().unwrap()).contains("S=")));
        // ConPTY may wrap a long line: compare with the line breaks taken out.
        let text: String = String::from_utf8_lossy(&out.lock().unwrap()).chars().filter(|c| *c != '\r' && *c != '\n').collect();
        let data = p.data_dir("starx").unwrap();
        assert!(text.contains(&format!("D={}", data.display())), "BOS_APP_DATA is the tool's app's folder: {text}");
        assert!(text.contains(&format!("C={}", data.join("config").display())), "XDG_CONFIG_HOME under it: {text}");
        assert!(text.contains(&format!("S={}", p.data_dir("svcx").unwrap().display())), "the export: {text}");
        assert!(data.join("config").is_dir() && data.join("data").is_dir(), "created on first use");
    }

    /// OS-ENV-1: which data folder a session gets; an app's call can never name the tool.
    #[test]
    fn the_data_folder_follows_the_tool_then_the_opener() {
        let (_d, p) = home();
        install(&p, "starx", json!({}));
        place_tool(&p, "bos-term-env", "starx", "true", "rem");
        let shell_around = |tool: Option<&str>| OpenSpec { command: "cmd-or-sh".into(), tool: tool.map(String::from), ..Default::default() };
        // Settings > Path: the shell around the tool gets the tool's app's folder.
        assert_eq!(data_dir_for(&p, OS_OWNER, &shell_around(Some("bos-term-env"))), p.data_dir("starx").unwrap());
        // The tool by its bare name, whoever opens it.
        assert_eq!(data_dir_for(&p, "other-app", &OpenSpec { command: "bos-term-env".into(), ..Default::default() }), p.data_dir("starx").unwrap());
        // Another command an app opens: the app's own folder.
        assert_eq!(data_dir_for(&p, "other-app", &shell_around(None)), p.data_dir("other-app").unwrap());
        // A command no app placed, opened by the OS: a folder of its own.
        assert_eq!(data_dir_for(&p, OS_OWNER, &shell_around(Some("plain-tool"))), p.root().join("data").join("_tools").join("plain-tool"));
        let from_app: OpenSpec = serde_json::from_value(json!({"command": "x", "tool": "bos-term-env"})).unwrap();
        assert_eq!(from_app.tool, None, "`tool` is the OS's own field");
    }

    #[test]
    fn a_tool_on_the_os_path_is_found_by_its_bare_name() {
        let (_d, p) = home();
        let (name, body) = if cfg!(windows) { ("bos-term-probe.cmd", "@echo PROBE-RAN %*\r\n") } else { ("bos-term-probe", "#!/bin/sh\necho PROBE-RAN \"$@\"\n") };
        let f = p.bin().join(name);
        std::fs::write(&f, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let (prog, pre) = resolve(&p, "bos-term-probe").unwrap();
        if cfg!(windows) {
            assert_eq!(pre.last().map(PathBuf::from), Some(f.clone()), "a batch file goes through cmd /c");
        } else {
            assert_eq!(prog, f);
        }
        let t = Terminals::new(p, TerminalSettings::default());
        let i = t.open("os", &OpenSpec { command: "bos-term-probe".into(), args: vec!["one".into()], ..Default::default() }).unwrap();
        let (out, exit) = collect(&t, i.id);
        assert!(until(|| exit.lock().unwrap().is_some()));
        assert!(until(|| String::from_utf8_lossy(&out.lock().unwrap()).contains("PROBE-RAN one")), "{}", String::from_utf8_lossy(&out.lock().unwrap()));
    }

    /// A real TUI on the OS's pseudo terminal: it draws, takes keys and redraws at a new size. Opt in with the program to run:
    /// `BOS_TERM_TUI=<exe> [BOS_TERM_TUI_ARGS="tui ..."] cargo test -p battalion-host --lib terminal -- --ignored`.
    #[test]
    #[ignore = "needs BOS_TERM_TUI (a TUI program)"]
    fn a_real_tui_draws_takes_keys_and_redraws_on_resize() {
        let exe = std::env::var("BOS_TERM_TUI").expect("BOS_TERM_TUI");
        let args: Vec<String> = std::env::var("BOS_TERM_TUI_ARGS").unwrap_or_else(|_| "tui".into()).split_whitespace().map(String::from).collect();
        let (d, p) = home();
        let t = Terminals::new(p, TerminalSettings::default());
        let i = t.open("os", &OpenSpec { command: exe, args, cwd: Some(d.path().display().to_string()), ..Default::default() }).unwrap();
        let (out, exit) = collect(&t, i.id);
        let len = || out.lock().unwrap().len();
        assert!(until(|| len() > 200), "it draws: {}", String::from_utf8_lossy(&out.lock().unwrap()));
        assert!(String::from_utf8_lossy(&out.lock().unwrap()).contains("\x1b["), "with escape sequences (a full-screen TUI)");
        std::thread::sleep(Duration::from_millis(500));
        let drawn = len();
        t.write(i.id, b"\x1b[B").unwrap(); // the Down arrow
        assert!(until(|| len() > drawn), "a key redraws it");
        std::thread::sleep(Duration::from_millis(500));
        let keyed = len();
        t.resize(i.id, 140, 45).unwrap();
        assert!(until(|| len() > keyed), "a resize redraws it");
        assert!(exit.lock().unwrap().is_none(), "still running");
        eprintln!("--- the screen after the resize (tail) ---\n{}", String::from_utf8_lossy(&out.lock().unwrap()[keyed..]).chars().filter(|c| !c.is_control() || *c == '\n').take(1500).collect::<String>());
        t.kill(i.id).unwrap();
    }

    #[test]
    fn the_capability_needs_its_own_terminals_and_tells_the_shell_to_open_a_window() {
        let (_d, p) = home();
        let t = Terminals::new(p, TerminalSettings::default());
        let opened = Arc::new(Mutex::new(Vec::new()));
        let o = opened.clone();
        let cap = TerminalCap::new(t.clone(), Arc::new(move |i: &SessionInfo| (o.lock().unwrap().push(i.clone()), Ok(())).1));
        assert_eq!(cap.permission(), Some("terminal"));
        let me = Caller { id: "svc".into(), permissions: vec!["terminal".into()], user: crate::paths::UserId::owner() };
        let other = Caller { id: "other".into(), permissions: vec!["terminal".into()], user: crate::paths::UserId::owner() };
        let s = shell(if cfg!(windows) { "ping -n 30 127.0.0.1 >nul" } else { "sleep 30" });
        let v = cap.call(&me, "terminal.open", &json!({"command": s.command, "args": s.args, "title": "Probe"})).unwrap();
        let id = v["terminal"].as_u64().unwrap();
        assert_eq!(opened.lock().unwrap()[0].title, "Probe");
        assert_eq!(opened.lock().unwrap()[0].owner, "svc");
        assert_eq!(cap.call(&other, "terminal.close", &json!({"terminal": id})).unwrap_err().code, "not_found", "only its own");
        assert_eq!(cap.call(&me, "terminal.close", &json!({"terminal": id})).unwrap()["closed"], true);
        let failing = TerminalCap::new(t.clone(), Arc::new(|_: &SessionInfo| Err("no window".to_string())));
        assert_eq!(failing.call(&me, "terminal.open", &json!({"command": s.command, "args": s.args})).unwrap_err().code, "internal");
        assert_eq!(cap.call(&me, "terminal.open", &json!({"command": 5})).unwrap_err().code, "bad-args");
    }
}
