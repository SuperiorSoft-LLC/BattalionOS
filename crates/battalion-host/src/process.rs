// SPDX-License-Identifier: MPL-2.0
//! One OS process, no policy: start an app worker as the OS's own child (in a job, stdin held), tell
//! whether a pid is the process we started, call it over loopback HTTP, kill a leftover by pid and
//! start time. Knows no app.
//!
//! A pid alone is not an identity (pids are reused), so a process is a `ProcId { pid, start }`:
//! the pid plus the time the OS says it began. A pid whose start time differs is another process.
//! Nothing here ever kills by image name.

use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcId {
    pub pid: u32,
    /// The OS's start time of the process, as an opaque string. Empty = could not be read.
    pub start: String,
}

pub struct WorkerSpec {
    /// The OS's own program, started with the internal worker argument.
    pub exe: PathBuf,
    pub library: PathBuf,
    pub env: Vec<(String, String)>,
    /// Names removed from the inherited environment (the OS's own BATTALION_* and the manifest's envScrub prefixes).
    pub env_remove: Vec<String>,
    pub cwd: PathBuf,
    /// stdout and stderr are appended here.
    pub log: PathBuf,
    /// The app's context JSON (one line).
    pub context: String,
    /// LOG-TS-2: the log's cap (os.json `logs`), applied before the worker appends.
    pub rotate: Option<crate::applog::Settings>,
}

/// An app worker the OS started and owns: its child process, the write end of its stdin and the
/// job it lives in. Dropping the last reference ends the worker and everything it started.
pub struct Worker {
    pub id: ProcId,
    child: std::sync::Mutex<std::process::Child>,
    stdin: std::sync::Mutex<Option<std::process::ChildStdin>>,
    job: crate::job::Job,
}

impl Worker {
    /// Tell the app to stop: the worker sees end of file on its stdin, calls the app's `stop`.
    pub fn close_stdin(&self) {
        *self.stdin.lock().unwrap() = None;
    }
    /// End the worker and its whole group now.
    pub fn kill(&self) {
        self.job.kill();
        let _ = self.child.lock().unwrap().kill();
    }
    /// The exit code once it has ended (also reaps it).
    pub fn try_exit(&self) -> Option<i32> {
        self.child.lock().unwrap().try_wait().ok().flatten().map(|s| s.code().unwrap_or(-1))
    }
}

/// REF-PROC-1: the one spawn of app code (the worker, an install's `init`). The program runs as the OS's own child with no
/// console window, in its own process group and its own job (so killing the job ends everything it started), with the
/// listed variables removed from the inherited environment, its own set on top, and stdout and stderr appended to `log`
/// (rotated first when `rotate` is given).
pub struct Spec<'a> {
    pub exe: &'a Path,
    pub args: Vec<std::ffi::OsString>,
    pub cwd: &'a Path,
    pub env: &'a [(String, String)],
    /// Names removed from the inherited environment (see [`os_env_remove`]).
    pub env_remove: &'a [String],
    pub log: &'a Path,
    /// LOG-TS-2: cap the log before the program appends to it; a failed rotation only means a longer log.
    pub rotate: Option<&'a crate::applog::Settings>,
    /// The stdin is a pipe we hold (the worker's handshake); otherwise it is empty.
    pub stdin_piped: bool,
}

/// A program [`spawn`] started: its child process and the job it lives in. Dropping the job ends the whole group.
pub struct Spawned {
    pub child: std::process::Child,
    pub job: crate::job::Job,
}

/// Start `spec` (see [`Spec`]).
pub fn spawn(spec: &Spec) -> io::Result<Spawned> {
    if let Some(d) = spec.log.parent() {
        std::fs::create_dir_all(d)?;
    }
    if let Some(r) = spec.rotate {
        if let Err(x) = crate::applog::rotate_if_over(spec.log, r) {
            eprintln!("battalion: could not rotate {}: {x}", spec.log.display());
        }
    }
    let log = std::fs::OpenOptions::new().create(true).append(true).open(spec.log)?;
    let mut cmd = Command::new(spec.exe);
    cmd.args(&spec.args).current_dir(spec.cwd).stdin(if spec.stdin_piped { Stdio::piped() } else { Stdio::null() }).stdout(log.try_clone()?).stderr(log);
    for k in spec.env_remove {
        cmd.env_remove(k);
    }
    for (k, v) in spec.env {
        cmd.env(k, v);
    }
    group(&mut cmd);
    let job = crate::job::Job::new()?;
    let mut child = cmd.spawn()?;
    if let Err(e) = job.assign(child.id()) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e);
    }
    Ok(Spawned { child, job })
}

/// The inherited variables that are not an app's: the OS's own `BATTALION_*` and whatever starts with one of the
/// manifest's `envScrub` prefixes (any case). The rest (the user's tools) passes through.
pub fn os_env_remove(scrub: &[String]) -> Vec<String> {
    std::env::vars_os()
        .filter_map(|(k, _)| k.into_string().ok())
        .filter(|k| {
            let u = k.to_ascii_uppercase();
            u.starts_with("BATTALION_") || scrub.iter().any(|p| u.starts_with(&p.to_ascii_uppercase()))
        })
        .collect()
}

/// Start the app worker as the OS's own child: no console window, its own process group, in its
/// own job from before it reads its first line (it does nothing until the handshake below), with
/// its stdin held by us.
pub fn spawn_worker(spec: &WorkerSpec) -> io::Result<Worker> {
    let nonce = random_token()?;
    let mut env = spec.env.clone();
    env.push((crate::worker::NONCE_ENV.to_string(), nonce.clone()));
    let Spawned { mut child, job } = spawn(&Spec {
        exe: &spec.exe,
        args: vec![crate::worker::ARG.into(), spec.library.clone().into_os_string()],
        cwd: &spec.cwd,
        env: &env,
        env_remove: &spec.env_remove,
        log: &spec.log,
        rotate: spec.rotate.as_ref(),
        stdin_piped: true,
    })?;
    let pid = child.id();
    // The worker is blocked on its stdin: nothing of the app exists yet, and it is in the job already.
    let mut stdin = child.stdin.take().expect("piped stdin");
    if let Err(e) = writeln!(stdin, "{nonce}").and_then(|_| writeln!(stdin, "{}", spec.context)).and_then(|_| stdin.flush()) {
        job.kill();
        let _ = child.wait();
        return Err(e);
    }
    Ok(Worker { id: ProcId { pid, start: start_token(pid).unwrap_or_default() }, child: std::sync::Mutex::new(child), stdin: std::sync::Mutex::new(Some(stdin)), job })
}

#[cfg(windows)]
fn group(cmd: &mut Command) {
    use crate::win32::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
}
#[cfg(unix)]
fn group(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0); // its own group: the job
}

/// REF-WIN32-1: no console window for `cmd` on Windows (`CREATE_NO_WINDOW`); nothing elsewhere.
pub fn quiet(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(crate::win32::CREATE_NO_WINDOW);
    }
    cmd
}

/// A helper command (taskkill) with no console window and no stdio.
#[cfg(windows)]
fn helper(program: &str) -> Command {
    let mut c = Command::new(program);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    quiet(&mut c);
    c
}

#[cfg(windows)]
mod sys {
    use std::ffi::c_void;
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    pub struct FileTime {
        pub lo: u32,
        pub hi: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetExitCodeProcess(h: *mut c_void, code: *mut u32) -> i32;
        pub fn GetProcessTimes(h: *mut c_void, c: *mut FileTime, e: *mut FileTime, k: *mut FileTime, u: *mut FileTime) -> i32;
        pub fn WaitForSingleObject(h: *mut c_void, ms: u32) -> u32;
    }
    pub use crate::win32::{CloseHandle, OpenProcess};
    pub const QUERY_LIMITED: u32 = 0x1000;
    pub const STILL_ACTIVE: u32 = 259;
    pub const SYNCHRONIZE: u32 = 0x0010_0000;
    pub const WAIT_TIMEOUT: u32 = 258;
}

/// `None` when the process does not exist (or cannot be queried).
#[cfg(windows)]
fn start_token(pid: u32) -> Option<String> {
    use sys::*;
    unsafe {
        let h = OpenProcess(QUERY_LIMITED, 0, pid);
        if h.is_null() {
            return None;
        }
        let (mut c, mut e, mut k, mut u) = (FileTime::default(), FileTime::default(), FileTime::default(), FileTime::default());
        let ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0;
        let mut code = 0u32;
        let got = GetExitCodeProcess(h, &mut code) != 0;
        CloseHandle(h);
        if !ok || !got || code != STILL_ACTIVE {
            return None;
        }
        Some((((c.hi as u64) << 32) | c.lo as u64).to_string())
    }
}

/// SRV-WORKER-1: on Linux the token is read from `/proc/<pid>/stat` (its state and start time in clock ticks since boot), so no
/// `ps` is needed: the server image (Debian slim) has no procps, and every worker read as gone at once ("exited before it was
/// ready", an empty log). `ps` stays the answer where there is no `/proc` (macOS).
#[cfg(target_os = "linux")]
fn start_token(pid: u32) -> Option<String> {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => proc_stat_token(&stat),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None, // gone
        Err(_) => ps_start_token(pid),
    }
}

/// The token of one `/proc/<pid>/stat` line: `None` for a zombie (or a line that is not one), else `proc:<starttime>`. The
/// program name (field 2) is in parentheses and may hold spaces or `)`, so the fields are counted after its LAST `)`.
#[cfg(any(target_os = "linux", test))]
fn proc_stat_token(stat: &str) -> Option<String> {
    let after = &stat[stat.rfind(')')? + 1..];
    let mut f = after.split_whitespace();
    let state = f.next()?; // field 3
    if state.starts_with(['Z', 'X', 'x']) {
        return None; // a zombie, or dead
    }
    let start = f.nth(18)?; // field 22: starttime
    Some(format!("proc:{start}"))
}

#[cfg(all(unix, not(target_os = "linux")))]
fn start_token(pid: u32) -> Option<String> {
    ps_start_token(pid)
}

#[cfg(unix)]
fn ps_start_token(pid: u32) -> Option<String> {
    let out = Command::new("ps").args(["-o", "stat=,lstart=", "-p", &pid.to_string()]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || text.is_empty() || text.starts_with('Z') {
        return None; // gone, or a zombie
    }
    Some(text.split_once(char::is_whitespace).map(|(_, rest)| rest.trim().to_string()).unwrap_or_default())
}

/// The OS's start-time token of a running process (what a record keeps to tell it from a reused pid).
pub fn start_token_of(pid: u32) -> Option<String> {
    start_token(pid)
}

/// The process exists, is running, and is the same one that was identified (same start time).
pub fn is_alive(id: &ProcId) -> bool {
    match start_token(id.pid) {
        None => false,
        Some(now) => id.start.is_empty() || now == id.start,
    }
}

/// A process we did not start, by pid only: used to say "foreign process, not touched".
pub fn pid_running(pid: u32) -> bool {
    start_token(pid).is_some()
}

/// Kill the process and everything it started, by pid. Never by image name.
pub fn kill_tree(id: &ProcId) {
    if !is_alive(id) {
        return; // the pid may belong to another process now: do not touch it
    }
    #[cfg(windows)]
    {
        let _ = helper("taskkill").args(["/PID", &id.pid.to_string(), "/T", "/F"]).status();
    }
    #[cfg(unix)]
    {
        // The process leads its own group (see `group`): signal the whole group, then the process. SRV-WORKER-1: the signal is
        // sent by the OS itself (libc `kill`, as job.rs does), not by a `kill` program: the server image has none.
        if let Ok(pid) = libc::pid_t::try_from(id.pid) {
            // SAFETY: kill(2) with a pid we started and just confirmed is still that process; no memory is touched.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
                libc::kill(pid, libc::SIGKILL);
            }
        }
    }
}

/// BOS-P0-1: one row of the process table: the pid, its parent's pid (which may have ended) and its program, when readable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcRow {
    pub pid: u32,
    pub ppid: u32,
    pub exe: Option<PathBuf>,
}

/// BOS-P0-1: the full path of the program process `pid` runs. `None` when it is gone or cannot be queried.
#[cfg(windows)]
pub fn exe_of(pid: u32) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 32_768];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) != 0;
        CloseHandle(h);
        ok.then(|| PathBuf::from(std::ffi::OsString::from_wide(&buf[..len as usize])))
    }
}

#[cfg(unix)]
pub fn exe_of(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}

/// BOS-P0-1: every process now, with its parent pid. Empty when the table cannot be read.
#[cfg(windows)]
pub fn processes() -> Vec<ProcRow> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snap, &mut e) != 0;
        while more {
            out.push(ProcRow { pid: e.th32ProcessID, ppid: e.th32ParentProcessID, exe: None });
            more = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
    }
    for r in &mut out {
        r.exe = exe_of(r.pid);
    }
    out
}

#[cfg(unix)]
pub fn processes() -> Vec<ProcRow> {
    let Ok(rd) = std::fs::read_dir("/proc") else { return Vec::new() };
    rd.flatten()
        .filter_map(|d| {
            let pid: u32 = d.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(d.path().join("stat")).ok()?;
            let ppid = stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()?;
            Some(ProcRow { pid, ppid, exe: exe_of(pid) })
        })
        .collect()
}

/// BOS-P0-1: two program paths name the same file (case-insensitive on Windows, `\\?\` and separators ignored).
pub fn same_exe(a: &Path, b: &Path) -> bool {
    fn norm(p: &Path) -> String {
        let p = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let s = p.to_string_lossy().replace('/', "\\");
        let s = s.strip_prefix(r"\\?\").unwrap_or(&s).to_string();
        if cfg!(windows) { s.to_lowercase() } else { s }
    }
    norm(a) == norm(b)
}

/// BOS-P0-1: the processes of one program and everything they started: every process whose program is `exe`, plus each
/// descendant of one of them (a WebView2 of the OS window, a tool an app worker started), by the parent pids in `rows`. Never
/// by image name: a copy of the same program in another folder (a developer build, another install) is not in the set.
pub fn tree_of_exe(rows: &[ProcRow], exe: &Path) -> Vec<u32> {
    let mut set: Vec<u32> = rows.iter().filter(|r| r.exe.as_deref().is_some_and(|e| same_exe(e, exe))).map(|r| r.pid).collect();
    loop {
        let more: Vec<u32> = rows.iter().filter(|r| !set.contains(&r.pid) && set.contains(&r.ppid) && r.pid != r.ppid).map(|r| r.pid).collect();
        if more.is_empty() {
            return set;
        }
        set.extend(more);
    }
}

/// Waits up to `timeout` for the process to be gone: not running, and (Windows) done tearing down, so the files it held (its
/// loaded libraries, its working folder) can be removed. `false` when the time passes first.
pub fn wait_gone(id: &ProcId, timeout: Duration) -> bool {
    let end = Instant::now() + timeout;
    loop {
        if !is_alive(id) {
            return torn_down(id, end.saturating_duration_since(Instant::now()));
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// FIX-ARMORY-FLAKE-1: Windows gives a process its exit code before it has let go of its images and handles; only the
/// signalled process object says that is done. `true` when there is no such process (any more).
#[cfg(windows)]
fn torn_down(id: &ProcId, timeout: Duration) -> bool {
    use sys::*;
    unsafe {
        let h = OpenProcess(SYNCHRONIZE | QUERY_LIMITED, 0, id.pid);
        if h.is_null() {
            return true;
        }
        let (mut c, mut e, mut k, mut u) = (FileTime::default(), FileTime::default(), FileTime::default(), FileTime::default());
        let reused = !id.start.is_empty() && GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0 && (((c.hi as u64) << 32) | c.lo as u64).to_string() != id.start;
        let done = reused || WaitForSingleObject(h, timeout.as_millis().min(u32::MAX as u128 - 1) as u32) != WAIT_TIMEOUT;
        CloseHandle(h);
        done
    }
}

#[cfg(unix)]
fn torn_down(_id: &ProcId, _timeout: Duration) -> bool {
    true
}

/// One loopback HTTP/1.1 call. Returns (status, body). `base` is the ready file's `url`.
/// Anything slower than `timeout` in total is an error: a hung app must not hang the OS.
pub fn http(method: &str, base: &str, path: &str, bearer: Option<&str>, timeout: Duration) -> io::Result<(u16, String)> {
    http_body(method, base, path, bearer, None, timeout)
}

/// [http] with a JSON body (`Content-Type: application/json`).
pub fn http_body(method: &str, base: &str, path: &str, bearer: Option<&str>, body: Option<&str>, timeout: Duration) -> io::Result<(u16, String)> {
    let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidInput, m.to_string());
    let rest = base.strip_prefix("http://").ok_or_else(|| bad("only http on loopback"))?;
    let hostport = rest.split('/').next().unwrap_or(rest);
    let addr = hostport.to_socket_addrs()?.next().ok_or_else(|| bad("no address"))?;
    if !addr.ip().is_loopback() {
        return Err(bad("not a loopback address"));
    }
    let deadline = Instant::now() + timeout;
    let mut s = TcpStream::connect_timeout(&addr, timeout)?;
    s.set_write_timeout(Some(timeout))?;
    let payload = body.unwrap_or("");
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {hostport}\r\nConnection: close\r\nContent-Length: {}\r\n", payload.len());
    if body.is_some() {
        req.push_str("Content-Type: application/json\r\n");
    }
    if let Some(t) = bearer {
        req.push_str(&format!("Authorization: Bearer {t}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(payload);
    s.write_all(req.as_bytes())?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "no answer in time"));
        }
        s.set_read_timeout(Some(left))?;
        match s.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > 1 << 20 {
                    return Err(bad("answer too large"));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::TimedOut || e.kind() == io::ErrorKind::WouldBlock => {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "no answer in time"))
            }
            Err(e) => return Err(e),
        }
    }
    let text = String::from_utf8_lossy(&buf).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head.split_whitespace().nth(1).and_then(|c| c.parse::<u16>().ok()).ok_or_else(|| bad("not an http answer"))?;
    Ok((status, body.to_string()))
}

/// Last bytes of a log file, for an error message.
pub fn log_tail(path: &Path, max: usize) -> String {
    let b = std::fs::read(path).unwrap_or_default();
    let from = b.len().saturating_sub(max);
    String::from_utf8_lossy(&b[from..]).trim().to_string()
}

/// The app's last plain reason line: the last non-empty line of its log, without a leading `[tag] ` of the app's own log
/// (kept only when the line is nothing else). Empty when the log has no text. Names no app and no wording.
pub fn reason_line(log_text: &str) -> String {
    let line = log_text.lines().map(str::trim).filter(|l| !l.is_empty()).last().unwrap_or("");
    if let Some(rest) = line.strip_prefix('[').and_then(|r| r.split_once(']')).map(|(_, r)| r.trim()) {
        if !rest.is_empty() {
            return rest.to_string();
        }
    }
    line.chars().take(400).collect()
}

/// What the person reads when a worker exits before it is ready: the app's last plain reason line, or a plain fallback.
pub fn exit_reason(path: &Path) -> String {
    let r = reason_line(&log_tail(path, 4000));
    if r.is_empty() { "exited before it was ready (it wrote no reason).".to_string() } else { r }
}

#[cfg(test)]
mod tree_tests {
    use super::*;

    fn row(pid: u32, ppid: u32, exe: Option<&str>) -> ProcRow {
        ProcRow { pid, ppid, exe: exe.map(PathBuf::from) }
    }

    #[cfg(windows)] // Windows paths and its case-insensitive file names
    #[test]
    fn the_tree_is_the_program_file_and_its_descendants_never_the_image_name() {
        let os = r"D:\Apps\BattalionOS\battalion-desktop.exe";
        let rows = vec![
            row(10, 1, Some(os)),                                                                // the OS window process
            row(11, 10, Some(os)),                                                               // an app worker (same program)
            row(12, 10, Some(r"C:\Program Files (x86)\Microsoft\EdgeWebView\msedgewebview2.exe")), // its WebView2
            row(13, 12, Some(r"C:\Program Files (x86)\Microsoft\EdgeWebView\msedgewebview2.exe")), // a renderer
            row(20, 99, Some(r"D:\Apps\BattalionOS\BATTALION-DESKTOP.EXE")), // same file, other case: an orphan worker
            row(30, 1, Some(r"C:\dev\target\debug\battalion-desktop.exe")),                     // a developer build: same image name, not ours
            row(31, 30, Some(r"C:\x\msedgewebview2.exe")),                                       // its WebView2: not ours
            row(40, 1, None),                                                                    // unreadable
        ];
        let mut t = tree_of_exe(&rows, Path::new(os));
        t.sort();
        assert_eq!(t, vec![10, 11, 12, 13, 20]);
    }

    #[test]
    fn a_self_parented_row_does_not_loop() {
        let rows = vec![row(5, 5, Some("a.exe")), row(6, 6, None)];
        assert_eq!(tree_of_exe(&rows, Path::new("a.exe")), vec![5]);
    }

    #[cfg(windows)]
    #[test]
    fn this_process_is_in_the_table_with_its_own_program() {
        let me = std::process::id();
        let exe = std::env::current_exe().unwrap();
        assert!(same_exe(&exe_of(me).unwrap(), &exe));
        assert!(processes().iter().any(|r| r.pid == me && r.exe.as_deref().is_some_and(|e| same_exe(e, &exe))));
        assert!(tree_of_exe(&processes(), &exe).contains(&me));
    }
}

#[cfg(test)]
mod reason_tests {
    use super::reason_line;
    #[test]
    fn last_plain_line_without_the_apps_log_tag() {
        let log = "[app] starting
[app] refusing to start (code 3)
The app is already running with this data. End it, then press Retry.
";
        assert_eq!(reason_line(log), "The app is already running with this data. End it, then press Retry.");
        assert_eq!(reason_line("[app] could not open the data folder
"), "could not open the data folder");
        assert_eq!(reason_line("[only a tag]
"), "[only a tag]");
        assert_eq!(reason_line(""), "");
    }
}

/// 32 hex characters (128 bits) from the OS random source: a per-start secret for the stop call and (SVC-APP-2) the app's
/// credential at the OS capabilities. CRYPTO-HYGIENE-1 R3: fails
/// closed. There is no fallback to a hasher seeded from the pid and the clock: no random source means no token.
pub fn random_token() -> io::Result<String> {
    random_token_from(|b| getrandom::getrandom(b).map_err(|e| io::Error::other(format!("no OS random source for a token: {e}"))))
}

fn random_token_from(fill: impl FnOnce(&mut [u8]) -> io::Result<()>) -> io::Result<String> {
    let mut b = [0u8; 16];
    fill(&mut b)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

#[cfg(test)]
mod token_tests {
    use super::{random_token, random_token_from};

    /// CRYPTO-HYGIENE-1 R3: 128 random bits as hex, and no token at all when the random source fails (no pid/clock fallback).
    #[test]
    fn the_token_is_random_and_fails_closed() {
        let (a, b) = (random_token().unwrap(), random_token().unwrap());
        assert!(a.len() == 32 && a.bytes().all(|c| c.is_ascii_hexdigit()) && a != b);
        let failed = random_token_from(|_| Err(std::io::Error::other("no random source")));
        assert!(failed.is_err());
        assert_eq!(random_token_from(|b| { b.fill(0xab); Ok(()) }).unwrap(), "ab".repeat(16));
    }
}

#[cfg(all(test, windows))]
mod wait_gone_tests {
    use super::*;

    /// FIX-ARMORY-FLAKE-1: once `wait_gone` says gone, the process has finished tearing down (its handle is signalled).
    #[test]
    fn a_gone_process_has_finished_exiting() {
        for _ in 0..20 {
            let mut c = Command::new("cmd");
            c.args(["/C", "pause"]).stdin(Stdio::piped()).stdout(Stdio::null());
            let mut child = quiet(&mut c).spawn().unwrap();
            let id = ProcId { pid: child.id(), start: start_token_of(child.id()).unwrap() };
            child.kill().unwrap();
            assert!(wait_gone(&id, Duration::from_secs(10)));
            assert!(child.try_wait().unwrap().is_some());
        }
    }
}

#[cfg(test)]
mod proc_stat_tests {
    use super::proc_stat_token;

    /// SRV-WORKER-1: the start time is field 22, counted after the program name's last `)`; a zombie has none.
    #[test]
    fn the_token_of_a_proc_stat_line() {
        let line = "4242 (bos-server) S 1 4242 4242 0 -1 4194560 75 0 0 0 0 0 0 0 20 0 1 0 12118148 2695168 288";
        assert_eq!(proc_stat_token(line).as_deref(), Some("proc:12118148"));
        let odd = "7 (a b) c)) R 1 7 7 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 99 1 1";
        assert_eq!(proc_stat_token(odd).as_deref(), Some("proc:99"));
        assert_eq!(proc_stat_token("9 (x) Z 1 9 9 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 5 0 0"), None);
        assert_eq!(proc_stat_token("9 (x) S 1"), None);
        assert_eq!(proc_stat_token("garbage"), None);
    }
}
