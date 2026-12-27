// SPDX-License-Identifier: MPL-2.0
//! PEER-UPDATE-1: `bos-server update-apply`, the step that applies an update a paired computer sent (docs/pairing.md section 14).
//!
//! The running server cannot do it: on an `install.sh` server the program under `/opt/bos` belongs to root and the server does not run
//! as root. So the server only leaves the checked package and a request in its staging folder; a small unit of its own
//! (`bos-update.path` sees the request, `bos-update.service` runs this) does the rest. In the dev loop's container its own loop runs it.
//!
//! ```text
//! <prefix>/<version>/{VERSION,PLATFORM,bin/bos-server,ui/,bundled/}   <prefix>/current -> <version>
//! <prefix>/update/state.json     the last update's Run (the server reads it)
//! <prefix>/update/journal.json   there while an update is under way: found at the next start, the update is undone
//! <prefix>/update/{package,trust/,backup/}                             only this step's
//! ```
//!
//! The request is written by the less trusted side, so nothing in it is believed: the package is copied out of the server's reach, its
//! signature is checked again with the key of the INSTALLED program (and this step's own pins), and platform and version are read from
//! inside the package. The request cannot name a path or a command.
//!
//! Order: check -> unpack beside the running version -> stop -> back up the data -> switch -> start -> healthy for a while -> done. Not
//! healthy, or cut short by a power loss: stop, put the data and the program back, start. The data must go back with the program: a
//! home a newer version started on is refused by the older one (`homeversion`). What a person keeps in Files is neither copied nor
//! restored.

use battalion_host::peerupdate::{self, Begin, Phase, Run, What};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// Names the apply step's folder (`<prefix>/update`) to the server; set by the unit (or the loop) that has an apply step.
pub const UPDATE_DIR_ENV: &str = "BOS_UPDATE_DIR";
/// Where `install.sh` puts the program.
pub const INSTALL_PREFIX: &str = "/opt/bos";
pub const STATE_FILE: &str = "state.json";
const JOURNAL_FILE: &str = "journal.json";
const PACKAGE: &str = "package";
const CURRENT: &str = "current";
/// Never backed up or restored: the package itself, the logs (they tell what went wrong), and Files.
const NOT_DATA: [&str; 2] = ["staging", "logs"];
const FILES_DIR: &str = "BattalionOS Files";

/// Where and how. The commands come from the unit file, never from the request.
#[derive(Debug, Clone)]
pub struct Plan {
    pub home: PathBuf,
    pub prefix: PathBuf,
    /// `http://<addr>:<port>/v1/health`.
    pub health: String,
    pub stop: String,
    pub start: String,
    /// How long the new version may take to answer.
    pub wait: Duration,
    /// How long it must then keep answering.
    pub settle: Duration,
    /// Extra free space asked for besides the copies.
    pub disk_margin: u64,
    /// The pause between two health questions.
    pub poll: Duration,
    /// How long one health question may take.
    pub answer: Duration,
}

// limits:begin
// This runs without the server and before any home is trusted, so its numbers are the unit's flags (`--wait`, `--settle`), not web.*.
impl Default for Plan {
    fn default() -> Plan {
        Plan {
            home: PathBuf::new(),
            prefix: PathBuf::from(INSTALL_PREFIX),
            health: String::new(),
            stop: String::new(),
            start: String::new(),
            wait: Duration::from_secs(120),
            settle: Duration::from_secs(15),
            disk_margin: 256 << 20,
            poll: Duration::from_millis(250),
            answer: Duration::from_secs(3),
        }
    }
}
/// A request is a few signatures: nothing larger is read.
const REQUEST_MAX_BYTES: u64 = 1 << 20;
// limits:end
const MIB: u64 = 1024 * 1024; // not-a-limit: a unit
/// `HTTP/1.1 200`: the code starts after the version and its blank.
const STATUS_AT: std::ops::Range<usize> = 9..12; // not-a-limit: the protocol's status line

impl Plan {
    fn update_dir(&self) -> PathBuf {
        self.prefix.join("update")
    }
    fn backup(&self) -> PathBuf {
        self.update_dir().join("backup")
    }
    fn journal(&self) -> PathBuf {
        self.update_dir().join(JOURNAL_FILE)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Journal {
    run: Run,
    /// The version folder that ran before.
    from_dir: String,
    /// The backup is whole, so the data may have been touched since.
    backed_up: bool,
    /// What the backup left out ([`excluded`], as it was then): the rollback leaves exactly this alone. Never read again from the home,
    /// whose os.json the new version (or a less trusted hand) may have changed.
    kept: Vec<PathBuf>,
}

/// `bos-server update-apply --home <dir> --prefix <dir> --health <url> [--service <unit> | --stop <cmd> --start <cmd>]`.
pub fn main(mut args: impl Iterator<Item = String>) -> Result<(), String> {
    let mut p = Plan::default();
    while let Some(a) = args.next() {
        let mut v = || args.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--home" => p.home = v()?.into(),
            "--prefix" => p.prefix = v()?.into(),
            "--health" => p.health = v()?,
            "--service" => {
                let unit = v()?;
                if unit.is_empty() || !unit.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.@".contains(&b)) {
                    return Err("--service: a unit name".into());
                }
                p.stop = format!("systemctl stop {unit}");
                p.start = format!("systemctl start {unit}");
            }
            "--stop" => p.stop = v()?,
            "--start" => p.start = v()?,
            "--wait" => p.wait = secs(&v()?)?,
            "--settle" => p.settle = secs(&v()?)?,
            other => return Err(format!("update-apply: unknown argument '{other}'")),
        }
    }
    if p.home.as_os_str().is_empty() || p.health.is_empty() || p.stop.is_empty() || p.start.is_empty() {
        return Err("update-apply needs --home, --health and --service (or --stop and --start)".into());
    }
    let feed = crate::os_feed().ok_or("this build names no OS key")?;
    run(&p, &feed)
}

/// SERVER-KIT-1: `bos-server kit-check <kit> <kit.json>`: is this a whole server kit, signed by the key this program was built with? Run
/// by the desktop's "Add a server" on the new server, as a user without rights, before the installer runs as root.
pub fn kit_check(mut args: impl Iterator<Item = String>) -> Result<(), String> {
    let (Some(file), Some(about), None) = (args.next(), args.next(), args.next()) else { return Err("kit-check needs the kit and its kit.json".into()) };
    let about = std::fs::read(&about).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or("kit.json cannot be read")?;
    let feed = crate::os_feed().ok_or("this build names no OS key")?;
    // A new server holds no pins: an empty home of its own, gone afterwards.
    let home = std::env::temp_dir().join(format!("bos-kit-check-{}", std::process::id()));
    let r = battalion_host::serverkit::check(&battalion_host::Paths::new(&home), &feed, &about, Path::new(&file));
    let _ = std::fs::remove_dir_all(&home);
    r.map(|k| println!("kit ok: BattalionOS {} sha256 {}", k.version, k.sha256))
}

fn secs(s: &str) -> Result<Duration, String> {
    s.parse().map(Duration::from_secs).map_err(|_| format!("'{s}' is not a number of seconds"))
}

fn log(msg: impl std::fmt::Display) {
    eprintln!("bos-update: {msg}");
}

/// Undo an update that was cut short, then apply the one waiting, if any.
pub fn run(p: &Plan, feed: &battalion_host::armory::osupdate::OsFeed) -> Result<(), String> {
    let dir = p.update_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let _one = battalion_host::Lock::try_acquire(&dir.join("lock")).map_err(|e| format!("another update step runs ({e})"))?;
    if let Ok(Some(j)) = battalion_host::store::read_json::<Journal>(&p.journal()) {
        log(format!("the update to {} was cut short: putting {} back", j.run.version, j.run.from));
        undo(p, j, "it was cut short (the computer stopped meanwhile)")?;
    }
    let paths = battalion_host::Paths::new(&p.home);
    let inbox = peerupdate::dir(&paths);
    let request = inbox.join(peerupdate::REQUEST_FILE);
    let Some(text) = read_small(&request) else { return Ok(()) };
    let asked: Option<Begin> = serde_json::from_str(&text).ok();
    let mut run = Run { phase: Phase::Checking, text: "Checking the package.".into(), from: version_of(&p.prefix.join(CURRENT)).unwrap_or_default(), ..Run::default() };
    if let Some(b) = &asked {
        (run.id, run.version) = (b.sha256.clone(), b.version.clone());
    }
    say(p, &mut run, Phase::Checking, "Checking the package.");
    // Taken: the unit watches for this file, so it must be gone whatever happens next.
    take_away(&request).map_err(|e| format!("the request cannot be removed: {e}"))?;
    let checked = asked.ok_or_else(|| "the request is not readable".to_string()).and_then(|b| check(p, feed, &b, &inbox.join(peerupdate::PACKAGE_FILE), &run.from));
    let _ = std::fs::remove_file(inbox.join(peerupdate::PACKAGE_FILE));
    let _ = std::fs::remove_file(dir.join(PACKAGE));
    match checked {
        Err(e) => {
            say(p, &mut run, Phase::Failed, &format!("The update was refused: {e}. Nothing was changed."));
            Err(e)
        }
        Ok(version) => {
            run.version = version;
            switch(p, run)
        }
    }
}

/// The request is written by the server's user: a plain file of a small size, or nothing.
fn read_small(path: &Path) -> Option<String> {
    use std::io::Read;
    std::fs::symlink_metadata(path).ok()?;
    let mut text = String::new();
    let read = open_plain(path).and_then(|f| f.take(REQUEST_MAX_BYTES).read_to_string(&mut text));
    Some(read.map(|_| text).unwrap_or_default())
}

/// Remove what is at `path`, also a folder somebody put there; a link goes itself, never what it names.
fn take_away(path: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(path)?.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) }
}

/// Open a file the server's user left, which may change under us: never through a link, never a pipe or a device. What is then read
/// is the file that was looked at.
fn open_plain(path: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let f = o.open(path)?;
    if f.metadata()?.is_file() { Ok(f) } else { Err(std::io::Error::other("not a plain file")) }
}

/// Copy the package out of the server's reach, check it, unpack it to `<prefix>/<version>`. Answers the version it holds.
fn check(p: &Plan, feed: &battalion_host::armory::osupdate::OsFeed, b: &Begin, sent: &Path, from: &str) -> Result<String, String> {
    if b.what != What::Os || !peerupdate::valid_version(&b.version) {
        return Err("the request is not for BattalionOS".into());
    }
    let io = |e: std::io::Error| format!("the package cannot be read: {e}");
    let file = open_plain(sent).map_err(io)?;
    let m = file.metadata().map_err(io)?;
    if m.len() != b.size {
        return Err("the package is not whole".into());
    }
    // Room for the package, its unpacked copy and the backup, before anything stops.
    let need = m.len().saturating_mul(4).saturating_add(size_of(&p.home, &units(&p.home, &excluded(&p.home)))).saturating_add(p.disk_margin);
    if battalion_host::diskspace::disk_space(&p.prefix).is_some_and(|d| d.free < need) {
        return Err(format!("too little free disk space ({} MB needed)", need / MIB));
    }
    let pkg = p.update_dir().join(PACKAGE);
    // No more than its size: the server runs meanwhile and could make the file grow.
    std::fs::File::create(&pkg).and_then(|mut to| std::io::copy(&mut std::io::Read::take(file, b.size), &mut to)).map_err(io)?;
    private(&pkg);
    if peerupdate::sha256_file(&pkg).map_err(io)? != b.sha256 {
        return Err("the package did not arrive whole".into());
    }
    let trust = battalion_host::Paths::new(p.update_dir().join("trust"));
    std::fs::create_dir_all(trust.root()).map_err(io)?;
    battalion_host::armory::osupdate::verify_os_package(&trust, feed, &b.sigs.to_os(&b.version), &pkg).map_err(|e| format!("it is not signed by a key this BattalionOS trusts ({e})"))?;
    let new = p.prefix.join(format!("{}.new", b.version));
    let _ = std::fs::remove_dir_all(&new);
    std::fs::create_dir_all(&new).map_err(io)?;
    let r = (|| {
        let out = Command::new("tar").args(["--no-same-owner", "-xzf"]).arg(&pkg).arg("-C").arg(&new).output().map_err(|e| format!("tar: {e}"))?;
        if !out.status.success() {
            return Err("the package cannot be unpacked".into());
        }
        // Signed, so these two say what it is: an app package, a Linux desktop build or an old bundle replayed stops here.
        let platform = std::fs::read_to_string(new.join("PLATFORM")).unwrap_or_default();
        if platform.trim() != feed.platform {
            return Err(format!("the package is for '{}', not {}", platform.trim(), feed.platform));
        }
        let version = version_of(&new).filter(|v| v == &b.version).ok_or("the package holds another version than it says")?;
        if !peerupdate::newer(&version, from) {
            return Err(format!("{from} runs already; {version} is not newer"));
        }
        let exe = new.join("bin/bos-server");
        if !new.join("ui/index.html").is_file() || !Command::new(&exe).arg("--help").output().is_ok_and(|o| o.status.success()) {
            return Err("its program does not run on this system".into());
        }
        std::fs::create_dir_all(new.join("bundled")).map_err(|e| e.to_string())?;
        let dest = p.prefix.join(&version);
        let _ = std::fs::remove_dir_all(&dest);
        std::fs::rename(&new, &dest).map_err(|e| e.to_string())?;
        Ok(version)
    })();
    let _ = std::fs::remove_dir_all(&new);
    r
}

fn version_of(dir: &Path) -> Option<String> {
    let v = std::fs::read_to_string(dir.join("VERSION")).ok()?.lines().next()?.trim().to_string();
    peerupdate::valid_version(&v).then_some(v)
}

/// Stop, back up, switch, start, watch; anything wrong puts everything back.
fn switch(p: &Plan, mut run: Run) -> Result<(), String> {
    let from_dir = std::fs::read_link(p.prefix.join(CURRENT)).map_err(|e| format!("{}: {e}", CURRENT))?.to_string_lossy().into_owned();
    let mut j = Journal { run: run.clone(), from_dir, backed_up: false, kept: Vec::new() };
    let label = format!("BattalionOS {}", run.version);
    let r = (|| {
        save(&p.journal(), &j)?;
        say(p, &mut run, Phase::BackingUp, "Stopping and backing up the data.");
        shell(&p.stop)?;
        let _ = std::fs::remove_dir_all(p.backup());
        j.kept = excluded(&p.home);
        back_up(&p.home, &p.backup(), &j.kept)?;
        j.backed_up = true;
        save(&p.journal(), &j)?;
        say(p, &mut run, Phase::Starting, &format!("Starting {label}."));
        point(&p.prefix, &run.version)?;
        shell(&p.start)?;
        healthy(p)
    })();
    match r {
        Ok(()) => {
            // The commit point: from here the new version stays.
            std::fs::remove_file(p.journal()).map_err(|e| e.to_string())?;
            let _ = std::fs::remove_dir_all(p.backup());
            prune(&p.prefix, &[&run.version, &j.from_dir]);
            let text = format!("{label} runs (before: {}).", run.from);
            say(p, &mut run, Phase::Done, &text);
            Ok(())
        }
        Err(e) => undo(p, j, &e).and(Err(e)),
    }
}

/// Put the program and (when it may have been touched) the data back, start the old version and say so.
fn undo(p: &Plan, j: Journal, why: &str) -> Result<(), String> {
    let mut run = j.run.clone();
    let text = format!("{} did not work; putting {} and its data back.", run.version, run.from);
    say(p, &mut run, Phase::Restoring, &text);
    let r = (|| {
        shell(&p.stop)?;
        if j.backed_up {
            restore(&p.home, &p.backup(), &j.kept)?;
        }
        point(&p.prefix, &j.from_dir)?;
        // Only now: a stop before this line undoes it all again from the whole backup.
        std::fs::remove_file(p.journal()).map_err(|e| e.to_string())?;
        shell(&p.start)?;
        healthy(&Plan { settle: Duration::ZERO, ..p.clone() })
    })();
    match &r {
        Ok(()) => {
            let _ = std::fs::remove_dir_all(p.backup());
            if run.version != j.from_dir {
                let _ = std::fs::remove_dir_all(p.prefix.join(&run.version));
            }
            run.rolled_back = true;
            let text = format!("BattalionOS {} did not start well ({why}). BattalionOS {} runs again with its data as it was before.", run.version, run.from);
            say(p, &mut run, Phase::Failed, &text);
        }
        Err(e) => {
            // The backup stays for a person.
            let text = format!("BattalionOS {} did not work ({why}) and putting {} back failed: {e}. The data from before is in {} on that computer.", run.version, run.from, p.backup().display());
            say(p, &mut run, Phase::Failed, &text);
        }
    }
    r
}

/// Write the state the server (and through it the paired computer) reads.
fn say(p: &Plan, run: &mut Run, phase: Phase, text: &str) {
    (run.phase, run.text) = (phase, text.to_string());
    log(text);
    let f = p.update_dir().join(STATE_FILE);
    if let Err(e) = save(&f, run) {
        log(format!("the state cannot be written: {e}"));
    }
    readable(&f);
}

fn save<T: Serialize>(f: &Path, v: &T) -> Result<(), String> {
    battalion_host::store::write_json(f, v).map_err(|e| format!("{}: {e}", f.display()))
}

#[cfg(unix)]
fn mode(f: &Path, m: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(f, std::fs::Permissions::from_mode(m));
}
#[cfg(not(unix))]
fn mode(_: &Path, _: u32) {}
fn readable(f: &Path) {
    mode(f, 0o644);
}
/// The package and the backup (it holds the server's accounts and keystore) are this step's alone.
fn private(f: &Path) {
    mode(f, if f.is_dir() { 0o700 } else { 0o600 });
}

fn shell(cmd: &str) -> Result<(), String> {
    let o = Command::new("sh").args(["-c", cmd]).output().map_err(|e| format!("{cmd}: {e}"))?;
    if o.status.success() {
        return Ok(());
    }
    Err(format!("'{cmd}' failed: {}", String::from_utf8_lossy(&o.stderr).trim()))
}

/// Swap `<prefix>/current` in one rename.
fn point(prefix: &Path, version_dir: &str) -> Result<(), String> {
    #[cfg(unix)]
    {
        let tmp = prefix.join("current.new");
        let _ = std::fs::remove_file(&tmp);
        std::os::unix::fs::symlink(version_dir, &tmp).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, prefix.join(CURRENT)).map_err(|e| e.to_string())
    }
    #[cfg(not(unix))]
    {
        let _ = (prefix, version_dir);
        Err("updates are applied this way on a Linux server only".into())
    }
}

/// Version folders other than `keep` go (the running one and the one before it stay).
fn prune(prefix: &Path, keep: &[&str]) {
    for e in std::fs::read_dir(prefix).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if e.file_type().is_ok_and(|t| t.is_dir()) && peerupdate::valid_version(&n) && !keep.contains(&n.as_str()) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// The server answers within `wait`, and keeps answering for `settle` (a program that dies and is started again does not).
fn healthy(p: &Plan) -> Result<(), String> {
    let start = Instant::now();
    let mut since: Option<Instant> = None;
    loop {
        if answers(&p.health, p.answer) {
            if since.get_or_insert_with(Instant::now).elapsed() >= p.settle {
                return Ok(());
            }
        } else {
            since = None;
            if start.elapsed() >= p.wait {
                return Err(format!("it did not answer within {} s", p.wait.as_secs()));
            }
        }
        if start.elapsed() >= p.wait + p.settle * 2 {
            return Err("it kept stopping".into());
        }
        std::thread::sleep(p.poll);
    }
}

/// One `GET` of the health address (plain http on the server itself): 200.
fn answers(url: &str, limit: Duration) -> bool {
    use std::io::{Read, Write};
    use std::net::ToSocketAddrs;
    let Some((host, path)) = url.strip_prefix("http://").and_then(|u| u.split_once('/')) else { return false };
    let Some(addr) = host.to_socket_addrs().ok().and_then(|mut a| a.next()) else { return false };
    let Ok(mut s) = std::net::TcpStream::connect_timeout(&addr, limit) else { return false };
    let _ = s.set_read_timeout(Some(limit));
    let mut head = [0u8; STATUS_AT.end];
    s.write_all(format!("GET /{path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes()).is_ok() && s.read_exact(&mut head).is_ok() && &head[STATUS_AT] == b"200"
}

// ---- the data ---------------------------------------------------------------------------------------------------------------

/// What is not data of the OS: see [`NOT_DATA`], every person's Files, and a Files root set inside the home.
fn excluded(home: &Path) -> Vec<PathBuf> {
    let mut out = never_data(home);
    let root = std::fs::read_to_string(home.join("os.json")).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).and_then(|v| v.pointer("/fs/root")?.as_str().map(PathBuf::from));
    out.extend(root.filter(|r| r.starts_with(home) && r != home));
    out
}

/// The part of [`excluded`] that no setting names.
fn never_data(home: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = NOT_DATA.iter().map(|n| home.join(n)).collect();
    out.push(home.join(FILES_DIR));
    for e in std::fs::read_dir(home.join("users")).into_iter().flatten().flatten() {
        out.push(e.path().join("Files"));
    }
    out
}

/// The files and folders to copy, relative to the home: each whole, with those of `skip` left out (their parents are taken apart).
fn units(home: &Path, skip: &[PathBuf]) -> Vec<PathBuf> {
    fn walk(home: &Path, dir: &Path, skip: &[PathBuf], out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if skip.contains(&p) {
                continue;
            }
            if e.file_type().is_ok_and(|t| t.is_dir()) && skip.iter().any(|s| s.starts_with(&p)) {
                walk(home, &p, skip, out);
            } else if let Ok(rel) = p.strip_prefix(home) {
                out.push(rel.to_path_buf());
            }
        }
    }
    let mut out = Vec::new();
    walk(home, home, skip, &mut out);
    out.sort();
    out
}

fn size_of(home: &Path, units: &[PathBuf]) -> u64 {
    fn one(p: &Path) -> u64 {
        match std::fs::symlink_metadata(p) {
            Ok(m) if m.is_dir() => std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| one(&e.path())).sum(),
            Ok(m) => m.len(),
            Err(_) => 0,
        }
    }
    units.iter().map(|u| one(&home.join(u))).sum()
}

/// `cp -a`: owners, modes, times and links as they are.
fn copy(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let o = Command::new("cp").arg("-a").arg("--").arg(from).arg(to).output().map_err(|e| format!("cp: {e}"))?;
    if o.status.success() { Ok(()) } else { Err(format!("the data could not be copied: {}", String::from_utf8_lossy(&o.stderr).trim())) }
}

fn back_up(home: &Path, backup: &Path, skip: &[PathBuf]) -> Result<(), String> {
    std::fs::create_dir_all(backup).map_err(|e| e.to_string())?;
    private(backup);
    for u in units(home, skip) {
        copy(&home.join(&u), &backup.join(&u))?;
    }
    Ok(())
}

/// The home's data is exactly the backup again: what the new version added goes too. The backup itself is kept (an interrupted restore
/// starts over). `kept`: what the backup left out; with the Files of a person added since, it is all that stays as it is.
fn restore(home: &Path, backup: &Path, kept: &[PathBuf]) -> Result<(), String> {
    if !backup.is_dir() {
        return Err("the backup is gone".into());
    }
    let skip: Vec<PathBuf> = kept.iter().cloned().chain(never_data(home)).collect();
    for u in units(home, &skip) {
        let p = home.join(&u);
        let r = if std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir()) { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        r.map_err(|e| format!("{}: {e}", p.display()))?;
    }
    // Taken apart the same way as when it was made: only `users` and a Files root's parents are folders that stay in the home.
    // A link is never a folder here: root would follow it out of the home.
    fn put(home: &Path, backup: &Path, rel: &Path) -> Result<(), String> {
        let (src, dst) = (backup.join(rel), home.join(rel));
        let folder = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir());
        if folder(&src) && (rel.as_os_str().is_empty() || folder(&dst)) {
            for e in std::fs::read_dir(&src).map_err(|e| e.to_string())?.flatten() {
                put(home, backup, &rel.join(e.file_name()))?;
            }
            return Ok(());
        }
        copy(&src, &dst)
    }
    put(home, backup, Path::new(""))
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use base64::Engine;

    const OLD: &str = "1.0.0";
    const NEW: &str = "1.1.0";

    /// A throwaway minisign key (the form `scripts/local-repo/sign-file.mjs` signs with): public line, and a signer.
    struct Key(ed25519_dalek::SigningKey);
    fn b64(b: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(b)
    }
    impl Key {
        fn new(seed: u8) -> Key {
            Key(ed25519_dalek::SigningKey::from_bytes(&[seed; 32]))
        }
        fn public(&self) -> String {
            let mut b = b"Ed".to_vec();
            b.extend([9u8; 8]);
            b.extend(self.0.verifying_key().to_bytes());
            b64(format!("untrusted comment: test\n{}\n", b64(&b)).as_bytes())
        }
        /// The base64 of a `.minisig`, as `latest.json` holds it.
        fn sign(&self, data: &[u8]) -> String {
            use blake2::Digest;
            use ed25519_dalek::Signer;
            let sig = self.0.sign(&blake2::Blake2b512::digest(data)).to_bytes();
            let mut bin = b"ED".to_vec();
            bin.extend([9u8; 8]);
            bin.extend(sig);
            let mut g = sig.to_vec();
            g.extend(b"t");
            let global = self.0.sign(&g).to_bytes();
            b64(format!("untrusted comment: test\n{}\ntrusted comment: t\n{}\n", b64(&bin), b64(&global)).as_bytes())
        }
    }

    /// A server as install.sh lays it down, with a shell script for a program and a tiny health answerer run by this test.
    struct World {
        _tmp: tempfile::TempDir,
        plan: Plan,
        feed: battalion_host::armory::osupdate::OsFeed,
        key: Key,
    }

    /// The "program": `serve` marks the home as the version's (like `homeversion`), refuses a newer home, changes data; a bad one stops.
    fn program(version: &str, good: bool) -> String {
        format!(
            "#!/bin/sh\n[ \"$1\" = --help ] && exit 0\nhome=$1\nhave=$(cat $home/state/home-version 2>/dev/null || echo 0)\n[ \"$(printf '%s\\n' \"$have\" {version} | sort -V | tail -1)\" = {version} ] || {{ echo newer home >&2; exit 3; }}\nmkdir -p $home/state; echo {version} > $home/state/home-version\n[ -f $home/on-start ] && sh $home/on-start {version}\necho migrated-by-{version} > $home/db; echo x > $home/added-{version}; echo new > \"$home/BattalionOS Files/made-by-{version}\"\n{}\n",
            if good { format!("echo {version} > $home/logs/up") } else { "exit 1".into() }
        )
    }

    impl World {
        fn new() -> World {
            let tmp = tempfile::tempdir().unwrap();
            let (home, prefix) = (tmp.path().join("home"), tmp.path().join("opt"));
            for d in ["state", "logs", "staging/peer-update", "peers", "BattalionOS Files", "users/ann/Files", "users/ann/data", "users/owner/vault"] {
                std::fs::create_dir_all(home.join(d)).unwrap();
            }
            for (f, t) in [("peers/peers.json", "pairing"), ("users/ann/Files/a.txt", "ann"), ("users/ann/data/d", "1"), ("users/owner/vault/vault.bin", "v"), ("BattalionOS Files/mine", "1")] {
                std::fs::write(home.join(f), t).unwrap();
            }
            let port = { std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port() };
            // Health: answers 200 while <home>/logs/up is there.
            let up = home.join("logs/up");
            let l = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
            std::thread::spawn(move || {
                use std::io::{Read, Write};
                for s in l.incoming().flatten() {
                    let mut s = s;
                    let _ = s.read(&mut [0u8; 512]);
                    let code = if up.exists() { "200 OK" } else { "503 no" };
                    let _ = s.write_all(format!("HTTP/1.1 {code}\r\nContent-Length: 0\r\n\r\n").as_bytes());
                }
            });
            let key = Key::new(7);
            let feed = battalion_host::armory::osupdate::OsFeed { url: String::new(), pubkey: key.public(), platform: battalion_host::osupdate::SERVER_PLATFORM_KEY.into() };
            let (h, x) = (home.display().to_string(), prefix.display().to_string());
            let plan = Plan { home, prefix, health: format!("http://127.0.0.1:{port}/v1/health"), stop: format!("rm -f {h}/logs/up"), start: format!("{x}/current/bin/bos-server {h} || true"), wait: Duration::from_secs(1), settle: Duration::from_millis(300), disk_margin: 0, poll: Duration::from_millis(50), ..Plan::default() };
            let w = World { _tmp: tmp, plan, feed, key };
            w.lay(&w.plan.prefix.join(OLD), OLD, true, battalion_host::osupdate::SERVER_PLATFORM_KEY);
            point(&w.plan.prefix, OLD).unwrap();
            shell(&w.plan.start).unwrap();
            w
        }
        fn lay(&self, dir: &Path, version: &str, good: bool, platform: &str) {
            std::fs::create_dir_all(dir.join("bin")).unwrap();
            std::fs::create_dir_all(dir.join("ui")).unwrap();
            std::fs::write(dir.join("ui/index.html"), "x").unwrap();
            std::fs::write(dir.join("VERSION"), version).unwrap();
            std::fs::write(dir.join("PLATFORM"), platform).unwrap();
            std::fs::write(dir.join("bin/bos-server"), program(version, good)).unwrap();
            mode(&dir.join("bin/bos-server"), 0o755);
        }
        /// The server left a package and a request, as `peerupdate::far` does.
        fn request(&self, version: &str, good: bool, platform: &str, signer: &Key) {
            let src = self._tmp.path().join("src");
            let _ = std::fs::remove_dir_all(&src);
            self.lay(&src, version, good, platform);
            let inbox = self.plan.home.join("staging/peer-update");
            let pkg = inbox.join(peerupdate::PACKAGE_FILE);
            assert!(Command::new("tar").arg("-czf").arg(&pkg).arg("-C").arg(&src).arg(".").status().unwrap().success());
            let bytes = std::fs::read(&pkg).unwrap();
            let b = Begin { what: What::Os, version: version.into(), platform: platform.into(), size: bytes.len() as u64, sha256: peerupdate::sha256_file(&pkg).unwrap(), sigs: battalion_host::armory::sent::SentSigs { signature: signer.sign(&bytes), ..Default::default() } };
            save(&inbox.join(peerupdate::REQUEST_FILE), &b).unwrap();
        }
        fn run(&self) -> Run {
            let _ = run(&self.plan, &self.feed);
            battalion_host::store::read_json(&self.plan.update_dir().join(STATE_FILE)).unwrap().unwrap()
        }
        fn read(&self, f: &str) -> String {
            std::fs::read_to_string(self.plan.home.join(f)).unwrap_or_default().trim().to_string()
        }
        fn current(&self) -> String {
            version_of(&self.plan.prefix.join(CURRENT)).unwrap()
        }
        fn clean(&self) -> bool {
            !self.plan.journal().exists() && !self.plan.backup().exists() && !self.plan.home.join("staging/peer-update/request.json").exists() && !self.plan.home.join("staging/peer-update/package").exists()
        }
    }
    const SRV: &str = battalion_host::osupdate::SERVER_PLATFORM_KEY;

    #[test]
    fn a_good_update_switches_keeps_the_pairing_and_the_version_before() {
        let w = World::new();
        w.request(NEW, true, SRV, &w.key);
        let r = w.run();
        assert_eq!((r.phase, r.rolled_back, r.from.as_str(), r.version.as_str()), (Phase::Done, false, OLD, NEW), "{}", r.text);
        assert_eq!((w.current(), w.read("db"), w.read("peers/peers.json")), (NEW.into(), "migrated-by-1.1.0".into(), "pairing".into()));
        assert!(w.clean() && w.plan.prefix.join(OLD).is_dir());
        // Nothing waits: a second start does nothing.
        assert_eq!(w.run(), r);
    }

    #[test]
    fn an_unhealthy_version_is_rolled_back_with_the_data_and_files_are_left_alone() {
        let w = World::new();
        w.request(NEW, false, SRV, &w.key);
        let r = w.run();
        assert_eq!((r.phase, r.rolled_back), (Phase::Failed, true), "{}", r.text);
        assert!(r.text.contains("1.0.0 runs again with its data"), "{}", r.text);
        // The trap: the old program refuses a home the new one marked, so it answers only because the data went back too.
        assert_eq!((w.current(), w.read("state/home-version"), w.read("db"), w.read("logs/up")), (OLD.into(), OLD.into(), "migrated-by-1.0.0".into(), OLD.into()));
        assert!(!w.plan.home.join("added-1.1.0").exists(), "what the new version added is gone");
        assert_eq!((w.read("peers/peers.json"), w.read("users/owner/vault/vault.bin"), w.read("users/ann/data/d")), ("pairing".into(), "v".into(), "1".into()));
        // Files: never copied, never put back.
        assert_eq!((w.read("users/ann/Files/a.txt"), w.read("BattalionOS Files/mine"), w.read("BattalionOS Files/made-by-1.1.0")), ("ann".into(), "1".into(), "new".into()));
        assert!(w.clean() && !w.plan.prefix.join(NEW).exists());
    }

    #[test]
    fn a_wrong_key_platform_version_or_a_changed_package_changes_nothing() {
        let w = World::new();
        let untouched = |w: &World, why: &str| {
            let r = w.run();
            assert_eq!((r.phase, r.rolled_back), (Phase::Failed, false), "{why}");
            assert!(r.text.contains(why) && r.text.contains("Nothing was changed"), "{why}: {}", r.text);
            assert_eq!((w.current(), w.read("db"), w.read("logs/up")), (OLD.into(), "migrated-by-1.0.0".into(), OLD.into()));
            assert!(w.clean());
        };
        w.request(NEW, true, SRV, &Key::new(8));
        untouched(&w, "not signed by a key");
        w.request(NEW, true, "linux-x86_64", &w.key);
        untouched(&w, "the package is for 'linux-x86_64'");
        w.request("0.9.0", true, SRV, &w.key);
        untouched(&w, "is not newer");
        // A signed old package offered as a new version: the version inside decides.
        w.request("0.9.0", true, SRV, &w.key);
        let f = w.plan.home.join("staging/peer-update/request.json");
        let t = std::fs::read_to_string(&f).unwrap().replace("0.9.0", "9.0.0");
        std::fs::write(&f, t).unwrap();
        untouched(&w, "another version than it says");
        w.request(NEW, true, SRV, &w.key);
        let pkg = w.plan.home.join("staging/peer-update/package");
        let mut b = std::fs::read(&pkg).unwrap();
        *b.last_mut().unwrap() ^= 1;
        std::fs::write(&pkg, b).unwrap();
        untouched(&w, "did not arrive whole");
        std::fs::write(&f, "not json").unwrap();
        untouched(&w, "not readable");
    }

    #[test]
    fn an_update_cut_short_is_undone_at_the_next_start() {
        let w = World::new();
        // As a power loss in the health window leaves it: backed up, switched, the new version ran on the data.
        shell(&w.plan.stop).unwrap();
        let kept = excluded(&w.plan.home);
        back_up(&w.plan.home, &w.plan.backup(), &kept).unwrap();
        w.lay(&w.plan.prefix.join(NEW), NEW, true, SRV);
        save(&w.plan.journal(), &Journal { run: Run { id: "i".into(), version: NEW.into(), from: OLD.into(), ..Run::default() }, from_dir: OLD.into(), backed_up: true, kept }).unwrap();
        point(&w.plan.prefix, NEW).unwrap();
        shell(&w.plan.start).unwrap();
        assert_eq!(w.read("state/home-version"), NEW);
        let r = w.run();
        assert_eq!((r.phase, r.rolled_back), (Phase::Failed, true), "{}", r.text);
        assert_eq!((w.current(), w.read("state/home-version"), w.read("logs/up")), (OLD.into(), OLD.into(), OLD.into()));
        assert!(w.clean());
    }

    /// Runs in the home when version NEW starts, as code of the server's user (or the new version itself) would.
    fn when_new_starts(w: &World, script: &str) {
        std::fs::write(w.plan.home.join("on-start"), format!("[ \"$1\" = {NEW} ] || exit 0\n{script}\n")).unwrap();
    }

    /// SEC-REVIEW-1: the home's owner is less trusted than this step: a link it leaves in the home must not lead root out of it.
    #[test]
    fn a_rollback_never_writes_through_a_link_the_home_holds() {
        let w = World::new();
        let (home, outside) = (w.plan.home.clone(), w._tmp.path().join("outside"));
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(home.join("a/b")).unwrap();
        std::fs::write(home.join("a/b/evil.service"), "x").unwrap();
        let (h, o) = (home.display(), outside.display());
        when_new_starts(&w, &format!("rm -rf {h}/a/b; ln -s {o} {h}/a/b; printf '{{\"fs\":{{\"root\":\"{h}/a/b\"}}}}' > {h}/os.json"));
        w.request(NEW, false, SRV, &w.key);
        let r = w.run();
        assert!(!outside.join("evil.service").exists(), "root wrote outside the home");
        assert_eq!((r.phase, r.rolled_back), (Phase::Failed, true), "{}", r.text);
        assert!(!std::fs::symlink_metadata(home.join("a/b")).unwrap().file_type().is_symlink());
        assert_eq!(w.read("a/b/evil.service"), "x", "the data is as it was");
    }

    /// SEC-REVIEW-1: a Files root inside the home is not in the backup, so a rollback must leave it alone whatever os.json says by then.
    #[test]
    fn a_rollback_keeps_a_files_root_the_new_version_forgot() {
        let w = World::new();
        let home = w.plan.home.clone();
        std::fs::create_dir_all(home.join("mine")).unwrap();
        std::fs::write(home.join("mine/letter"), "dear").unwrap();
        std::fs::write(home.join("os.json"), format!("{{\"fs\":{{\"root\":\"{}/mine\"}}}}", home.display())).unwrap();
        when_new_starts(&w, &format!("echo broken > {}/os.json", home.display()));
        w.request(NEW, false, SRV, &w.key);
        let r = w.run();
        assert_eq!((r.phase, r.rolled_back), (Phase::Failed, true), "{}", r.text);
        assert_eq!(w.read("mine/letter"), "dear");
        assert!(w.read("os.json").contains("mine"));
    }

    /// SEC-REVIEW-1: the server runs while the package is copied, so what is read is the plain file that was looked at, and no more.
    #[test]
    fn the_package_and_the_request_are_plain_files_never_links() {
        let w = World::new();
        w.request(NEW, true, SRV, &w.key);
        let inbox = w.plan.home.join("staging/peer-update");
        let real = w._tmp.path().join("real");
        std::fs::rename(inbox.join("package"), &real).unwrap();
        std::os::unix::fs::symlink(&real, inbox.join("package")).unwrap();
        assert!(open_plain(&inbox.join("package")).is_err());
        assert!(open_plain(&inbox).is_err());
        let r = w.run();
        assert_eq!((r.phase, w.current()), (Phase::Failed, OLD.into()));
    }

    /// SEC-LAND-1 (O5): the unit watches for the request, so whatever lies there is gone after one run and the next update works.
    #[test]
    fn a_folder_named_like_the_request_goes_and_the_next_update_works() {
        let w = World::new();
        let request = w.plan.home.join("staging/peer-update").join(peerupdate::REQUEST_FILE);
        let outside = w._tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep"), "x").unwrap();
        std::fs::create_dir_all(request.join("sub")).unwrap();
        std::os::unix::fs::symlink(&outside, request.join("sub/link")).unwrap();
        let r = w.run();
        assert_eq!((r.phase, w.current()), (Phase::Failed, OLD.into()), "{}", r.text);
        assert!(std::fs::symlink_metadata(&request).is_err(), "gone");
        std::os::unix::fs::symlink(&outside, &request).unwrap();
        assert_eq!(w.run().phase, Phase::Failed);
        assert!(std::fs::symlink_metadata(&request).is_err() && outside.join("keep").exists(), "the link went, not what it names");
        w.request(NEW, true, SRV, &w.key);
        assert_eq!((w.run().phase, w.current()), (Phase::Done, NEW.into()));
    }

    /// SEC-REVIEW-1: the next start runs the apps again that ran before the update (APPS-COME-BACK-1): its list and the apps' own state
    /// are data, so a rollback brings back both after the new version used them up.
    #[test]
    fn a_rollback_brings_back_which_apps_ran() {
        let w = World::new();
        let home = w.plan.home.clone();
        let paths = battalion_host::Paths::new(&home);
        let (list, state) = (paths.os_update_resume_file(), paths.current_json("services").unwrap());
        std::fs::create_dir_all(state.parent().unwrap()).unwrap();
        std::fs::write(&list, "the list").unwrap();
        std::fs::write(&state, "running").unwrap();
        when_new_starts(&w, &format!("rm {}; echo stopped > {}", list.display(), state.display()));
        w.request(NEW, false, SRV, &w.key);
        assert!(w.run().rolled_back);
        assert_eq!((std::fs::read_to_string(list).unwrap(), std::fs::read_to_string(state).unwrap()), ("the list".into(), "running".into()));
    }
}
