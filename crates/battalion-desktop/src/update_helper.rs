// SPDX-License-Identifier: MPL-2.0
//! BOS-P0-1: the OS update helper. The OS's own program, run from a COPY in `<home>/staging` (so the installer can replace the
//! installed program while the helper runs) as `<copy> --bos-os-update`, with every input in `BOS_UPD_*` (never on the command
//! line). It replaces BOS-UPDATE-1's PowerShell one-liner, keeping its contract: the helper says it runs (the ready file)
//! before anything else and the OS exits only after it sees that; the installer runs per user with its own progress and
//! Cancel (`/passive`); its exit code goes into `os-update.log`; BattalionOS is started again whatever the installer did.
//! New in BOS-P0-1:
//!
//! 1. The old OS is given `launch.updateWaitOsMs` to end; then, and in any case once it has gone, every process left of the
//!    installed program file (a stuck OS window process, an orphaned app worker) and what they started (its WebView2) is ended,
//!    by program path, never by image name. The installer never runs over a live BattalionOS.
//! 2. The installed folder is copied to `<home>/staging/rollback` before the installer runs.
//! 3. After a successful install the new version must start healthy (`boot.json`: its pid, `healthy`) within
//!    `launch.updateHealthMs`. If it exits or does not get there, its tree is ended, the copied folder is put back, the old
//!    version is started, and `<home>/os-update-rollback.json` tells the next start to say so.
//!
//! The order of the steps is `run` over [`Ops`] (tested with a fake); the Windows `Ops` is below it.

use std::path::{Path, PathBuf};

/// The internal argument.
pub const ARG: &str = "--bos-os-update";
/// The helper's copy of the OS program, in `<home>/staging`.
pub const HELPER_EXE: &str = "bos-update-helper.exe";
/// The installed folder's copy, in `<home>/staging`.
pub const ROLLBACK_DIR: &str = "rollback";
/// The note the old version reads at its next start after a rollback.
pub const ROLLBACK_NOTE: &str = "os-update-rollback.json";
/// A folder copy that hits a file still held is tried again this many times, this far apart (about 10 s in all).
pub const COPY_TRIES: u32 = 20;
pub const COPY_PAUSE: std::time::Duration = std::time::Duration::from_millis(500);

/// The helper's inputs (from `BOS_UPD_*`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub os_pid: u32,
    pub msi: PathBuf,
    /// The installed OS program (what the installer replaces and what is started after).
    pub exe: PathBuf,
    pub ready: PathBuf,
    pub log: PathBuf,
    /// The OS home (`boot.json`, `staging`).
    pub home: PathBuf,
    pub from: String,
    pub to: String,
    pub wait_os_ms: u64,
    pub health_ms: u64,
}

/// How the new version's start went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Health {
    Healthy,
    Exited,
    TimedOut,
}

/// What the helper did, for the log and the tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The installer did not finish (cancelled or failed): the installed version was started again, nothing rolled back.
    InstallerFailed(i32),
    Updated,
    RolledBack(Health),
}

/// The side effects, one call each.
pub trait Ops {
    fn write_ready(&mut self) -> std::io::Result<()>;
    /// True when process `pid` is gone within `ms`.
    fn wait_gone(&mut self, pid: u32, ms: u64) -> bool;
    /// End every process of program `exe` and what they started; returns the pids.
    fn end_tree(&mut self, exe: &Path) -> Vec<u32>;
    fn copy_dir(&mut self, from: &Path, to: &Path) -> std::io::Result<()>;
    /// Run the installer; its exit code.
    fn install(&mut self, msi: &Path) -> std::io::Result<i32>;
    /// Start the OS program; the new pid.
    fn start(&mut self, exe: &Path) -> std::io::Result<u32>;
    fn health(&mut self, pid: u32, ms: u64) -> Health;
    fn write_note(&mut self, path: &Path, text: &str) -> std::io::Result<()>;
    fn log(&mut self, line: &str);
}

/// msiexec's "done, restart needed" is a success too.
pub fn installer_ok(code: i32) -> bool {
    code == 0 || code == 3010 || code == 1641
}

pub fn run(p: &Plan, ops: &mut dyn Ops) -> Outcome {
    if let Err(e) = ops.write_ready() {
        ops.log(&format!("helper: could not write the ready file: {e}"));
    }
    if !ops.wait_gone(p.os_pid, p.wait_os_ms) {
        ops.log(&format!("helper: BattalionOS (pid {}) did not end within {} ms; ending it", p.os_pid, p.wait_os_ms));
    }
    let left = ops.end_tree(&p.exe);
    if !left.is_empty() {
        ops.log(&format!("helper: ended what was left of BattalionOS before installing: {left:?}"));
    }
    let install_dir = p.exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let backup = p.home.join("staging").join(ROLLBACK_DIR);
    let can_roll_back = match ops.copy_dir(&install_dir, &backup) {
        Ok(()) => true,
        Err(e) => {
            ops.log(&format!("helper: could not copy {} for a rollback ({e}); installing without one", install_dir.display()));
            false
        }
    };
    let code = match ops.install(&p.msi) {
        Ok(c) => c,
        Err(e) => {
            ops.log(&format!("helper: the installer did not run: {e}"));
            -1
        }
    };
    ops.log(&format!("msiexec exit {code}"));
    if !installer_ok(code) {
        // The installer rolled its own changes back (or never started): the installed version starts again, as before.
        start_logged(ops, &p.exe, &p.from);
        return Outcome::InstallerFailed(code);
    }
    let Some(pid) = start_logged(ops, &p.exe, &p.to) else {
        return roll_back(p, ops, &install_dir, &backup, can_roll_back, Health::Exited);
    };
    match ops.health(pid, p.health_ms) {
        Health::Healthy => {
            ops.log(&format!("helper: BattalionOS {} started healthy (pid {pid})", p.to));
            Outcome::Updated
        }
        h => roll_back(p, ops, &install_dir, &backup, can_roll_back, h),
    }
}

fn start_logged(ops: &mut dyn Ops, exe: &Path, version: &str) -> Option<u32> {
    match ops.start(exe) {
        Ok(pid) => {
            ops.log(&format!("helper: started BattalionOS {version} (pid {pid})"));
            Some(pid)
        }
        Err(e) => {
            ops.log(&format!("helper: could not start BattalionOS {version}: {e}"));
            None
        }
    }
}

fn roll_back(p: &Plan, ops: &mut dyn Ops, install_dir: &Path, backup: &Path, can: bool, why: Health) -> Outcome {
    let reason = match why {
        Health::Exited => "it ended before it was ready",
        Health::TimedOut => "it did not get ready in time",
        Health::Healthy => "",
    };
    if !can {
        ops.log(&format!("helper: BattalionOS {} did not start ({reason}) and there is no copy to roll back to; safe mode takes over at the next start", p.to));
        return Outcome::RolledBack(why);
    }
    ops.log(&format!("helper: BattalionOS {} did not start ({reason}); rolling back to {}", p.to, p.from));
    ops.end_tree(&p.exe);
    if let Err(e) = ops.copy_dir(backup, install_dir) {
        ops.log(&format!("helper: the rollback copy failed: {e}"));
    }
    let note = serde_json::json!({"from": p.to, "to": p.from, "reason": reason}).to_string();
    let _ = ops.write_note(&p.home.join(ROLLBACK_NOTE), &note);
    start_logged(ops, &p.exe, &p.from);
    Outcome::RolledBack(why)
}

/// The rollback note, read once (and removed) by the next start: the line the person is shown.
pub fn take_rollback_notice(home: &Path) -> Option<String> {
    let path = home.join(ROLLBACK_NOTE);
    let text = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("?").to_string();
    Some(format!("The update to BattalionOS {} did not start ({}), so BattalionOS went back to {}. Your apps and data are as they were.", s("from"), s("reason"), s("to")))
}

/// Read the plan from the environment (`None` when this is not a helper start or an input is missing).
pub fn plan_from_env(get: impl Fn(&str) -> Option<String>) -> Option<Plan> {
    let s = battalion_host::boot::LaunchSettings::default();
    let num = |k: &str, d: u64| get(k).and_then(|v| v.parse().ok()).unwrap_or(d);
    Some(Plan {
        os_pid: get("BOS_UPD_PID")?.parse().ok()?,
        msi: get("BOS_UPD_MSI")?.into(),
        exe: get("BOS_UPD_EXE")?.into(),
        ready: get("BOS_UPD_READY")?.into(),
        log: get("BOS_UPD_LOG")?.into(),
        home: get("BOS_UPD_HOME")?.into(),
        from: get("BOS_UPD_FROM").unwrap_or_default(),
        to: get("BOS_UPD_TO").unwrap_or_default(),
        wait_os_ms: num("BOS_UPD_WAIT_MS", s.update_wait_os_ms),
        health_ms: num("BOS_UPD_HEALTH_MS", s.update_health_ms),
    })
}

/// The variables a helper start reads; removed from what it starts.
pub const ENV: [&str; 10] = ["BOS_UPD_PID", "BOS_UPD_MSI", "BOS_UPD_EXE", "BOS_UPD_READY", "BOS_UPD_LOG", "BOS_UPD_HOME", "BOS_UPD_FROM", "BOS_UPD_TO", "BOS_UPD_WAIT_MS", "BOS_UPD_HEALTH_MS"];

/// In `main`, before any window code: a helper start runs the update and returns its exit code.
pub fn run_if_helper() -> Option<i32> {
    if !std::env::args().skip(1).any(|a| a == ARG) {
        return None;
    }
    let Some(plan) = plan_from_env(|k| std::env::var(k).ok().filter(|v| !v.is_empty())) else {
        return Some(2);
    };
    #[cfg(windows)]
    {
        let mut ops = win::Real::new(&plan);
        let out = run(&plan, &mut ops);
        ops.log(&format!("helper: done: {out:?}"));
        Some(0)
    }
    #[cfg(not(windows))]
    {
        let _ = plan;
        Some(2)
    }
}

/// Copy a folder tree (files over files; nothing deleted at the target).
pub fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if e.file_type()?.is_dir() {
            copy_tree(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

#[cfg(windows)]
mod win {
    use super::*;
    use battalion_host::{boot, process};
    use std::io::Write;
    use std::os::windows::process::CommandExt;

    pub struct Real {
        ready: PathBuf,
        log: PathBuf,
        paths: battalion_host::Paths,
    }

    impl Real {
        pub fn new(p: &Plan) -> Real {
            Real { ready: p.ready.clone(), log: p.log.clone(), paths: battalion_host::Paths::new(p.home.clone()) }
        }
    }

    impl Ops for Real {
        fn write_ready(&mut self) -> std::io::Result<()> {
            std::fs::write(&self.ready, std::process::id().to_string())
        }
        fn wait_gone(&mut self, pid: u32, ms: u64) -> bool {
            match process::start_token_of(pid) {
                None => true,
                Some(start) => process::wait_gone(&process::ProcId { pid, start }, std::time::Duration::from_millis(ms)),
            }
        }
        fn end_tree(&mut self, exe: &Path) -> Vec<u32> {
            let me = std::process::id();
            let pids: Vec<u32> = process::tree_of_exe(&process::processes(), exe).into_iter().filter(|p| *p != me).collect();
            for &pid in &pids {
                if let Some(start) = process::start_token_of(pid) {
                    let id = process::ProcId { pid, start };
                    process::kill_tree(&id);
                    process::wait_gone(&id, std::time::Duration::from_secs(5));
                }
            }
            pids
        }
        fn copy_dir(&mut self, from: &Path, to: &Path) -> std::io::Result<()> {
            // Just after the old tree was ended its program file can still be held for a moment (the image being released, a
            // virus scanner): retry a sharing violation for up to COPY_TRIES x COPY_PAUSE before giving up.
            let mut last = None;
            for _ in 0..COPY_TRIES {
                if to.ends_with(ROLLBACK_DIR) {
                    let _ = std::fs::remove_dir_all(to);
                }
                match copy_tree(from, to) {
                    Ok(()) => return Ok(()),
                    Err(e) => last = Some(e),
                }
                std::thread::sleep(COPY_PAUSE);
            }
            Err(last.unwrap_or_else(|| std::io::Error::other("copy failed")))
        }
        fn install(&mut self, msi: &Path) -> std::io::Result<i32> {
            // Test builds only (cargo feature `test-update`): a stand-in installer, given the package path.
            #[cfg(feature = "test-update")]
            if let Ok(prog) = std::env::var("BATTALION_OS_UPDATE_INSTALLER") {
                let st = std::process::Command::new(prog).arg(msi).status()?;
                return Ok(st.code().unwrap_or(-1));
            }
            let mut c = std::process::Command::new("msiexec.exe");
            // The path is quoted for msiexec (a profile path can hold a space).
            c.raw_arg("/i").raw_arg(format!("\"{}\"", msi.display())).raw_arg("/passive").raw_arg("/norestart");
            Ok(c.status()?.code().unwrap_or(-1))
        }
        fn start(&mut self, exe: &Path) -> std::io::Result<u32> {
            let mut c = std::process::Command::new(exe);
            for k in ENV {
                c.env_remove(k);
            }
            c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            let flags = crate::osupdate::CREATE_NEW_PROCESS_GROUP;
            let child = match c.creation_flags(flags | crate::osupdate::CREATE_BREAKAWAY_FROM_JOB).spawn() {
                Ok(ch) => ch,
                Err(_) => c.creation_flags(flags).spawn()?,
            };
            Ok(child.id())
        }
        fn health(&mut self, pid: u32, ms: u64) -> Health {
            let start = process::start_token_of(pid).unwrap_or_default();
            let id = process::ProcId { pid, start };
            let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
            loop {
                if boot::is_healthy(&self.paths, pid) {
                    return Health::Healthy;
                }
                if !process::is_alive(&id) {
                    return Health::Exited;
                }
                if std::time::Instant::now() >= end {
                    return Health::TimedOut;
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
        }
        fn write_note(&mut self, path: &Path, text: &str) -> std::io::Result<()> {
            battalion_host::store::write_atomic(path, text.as_bytes())
        }
        fn log(&mut self, line: &str) {
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.log) {
                let _ = writeln!(f, "{} {line}", battalion_host::oslog::utc_now());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake that records every call and answers from its fields.
    #[derive(Default)]
    struct Fake {
        calls: Vec<String>,
        os_ends: bool,
        copy_fails: bool,
        code: i32,
        health: Option<Health>,
        start_fails: bool,
    }
    impl Ops for Fake {
        fn write_ready(&mut self) -> std::io::Result<()> {
            self.calls.push("ready".into());
            Ok(())
        }
        fn wait_gone(&mut self, pid: u32, _ms: u64) -> bool {
            self.calls.push(format!("wait {pid}"));
            self.os_ends
        }
        fn end_tree(&mut self, _exe: &Path) -> Vec<u32> {
            self.calls.push("end_tree".into());
            if self.os_ends { vec![] } else { vec![7] }
        }
        fn copy_dir(&mut self, from: &Path, to: &Path) -> std::io::Result<()> {
            self.calls.push(format!("copy {} -> {}", from.file_name().unwrap().to_string_lossy(), to.file_name().unwrap().to_string_lossy()));
            if self.copy_fails { Err(std::io::Error::other("disk full")) } else { Ok(()) }
        }
        fn install(&mut self, _msi: &Path) -> std::io::Result<i32> {
            self.calls.push("install".into());
            Ok(self.code)
        }
        fn start(&mut self, _exe: &Path) -> std::io::Result<u32> {
            self.calls.push("start".into());
            if self.start_fails { Err(std::io::Error::other("gone")) } else { Ok(42) }
        }
        fn health(&mut self, _pid: u32, _ms: u64) -> Health {
            self.calls.push("health".into());
            self.health.clone().unwrap_or(Health::Healthy)
        }
        fn write_note(&mut self, path: &Path, _text: &str) -> std::io::Result<()> {
            self.calls.push(format!("note {}", path.file_name().unwrap().to_string_lossy()));
            Ok(())
        }
        fn log(&mut self, line: &str) {
            self.calls.push(format!("log {line}"));
        }
    }

    fn plan() -> Plan {
        Plan {
            os_pid: 1234,
            msi: "C:/h/staging/BattalionOS-0.2.14.msi".into(),
            exe: "C:/Programs/BattalionOS/battalion-desktop.exe".into(),
            ready: "C:/h/logs/ready".into(),
            log: "C:/h/logs/os-update.log".into(),
            home: "C:/h".into(),
            from: "0.2.13".into(),
            to: "0.2.14".into(),
            wait_os_ms: 10,
            health_ms: 10,
        }
    }
    fn steps(f: &Fake) -> Vec<&str> {
        f.calls.iter().filter(|c| !c.starts_with("log ")).map(String::as_str).collect()
    }

    #[test]
    fn ready_first_then_nothing_of_the_old_os_runs_when_the_installer_starts() {
        let mut f = Fake { os_ends: true, ..Default::default() };
        assert_eq!(run(&plan(), &mut f), Outcome::Updated);
        assert_eq!(steps(&f), ["ready", "wait 1234", "end_tree", "copy BattalionOS -> rollback", "install", "start", "health"]);
        assert!(f.calls.contains(&"log msiexec exit 0".to_string()), "the installer's exit code is logged (BOS-UPDATE-1)");
    }

    #[test]
    fn an_os_that_does_not_end_is_ended_before_the_installer() {
        let mut f = Fake { os_ends: false, ..Default::default() };
        run(&plan(), &mut f);
        let s = steps(&f);
        assert!(s.iter().position(|c| *c == "end_tree").unwrap() < s.iter().position(|c| *c == "install").unwrap());
        assert!(f.calls.iter().any(|c| c.contains("did not end within")));
    }

    #[test]
    fn a_cancelled_installer_starts_the_installed_version_again_without_a_rollback() {
        let mut f = Fake { os_ends: true, code: 1602, ..Default::default() };
        assert_eq!(run(&plan(), &mut f), Outcome::InstallerFailed(1602));
        assert_eq!(*steps(&f).last().unwrap(), "start", "BattalionOS starts again whatever the installer did");
        assert!(!steps(&f).contains(&"health"));
        assert!(installer_ok(3010) && installer_ok(1641) && !installer_ok(1603));
    }

    #[test]
    fn a_new_version_that_does_not_start_is_rolled_back_and_the_old_one_started() {
        for h in [Health::Exited, Health::TimedOut] {
            let mut f = Fake { os_ends: true, health: Some(h.clone()), ..Default::default() };
            assert_eq!(run(&plan(), &mut f), Outcome::RolledBack(h));
            let s = steps(&f);
            let tail = &s[s.len() - 4..];
            assert_eq!(tail, ["end_tree", "copy rollback -> BattalionOS", "note os-update-rollback.json", "start"]);
        }
    }

    #[test]
    fn no_copy_means_no_rollback_but_the_update_still_runs() {
        let mut f = Fake { os_ends: true, copy_fails: true, health: Some(Health::Exited), ..Default::default() };
        assert_eq!(run(&plan(), &mut f), Outcome::RolledBack(Health::Exited));
        assert!(steps(&f).contains(&"install"));
        assert!(!steps(&f).iter().any(|c| c.starts_with("note")));
    }

    #[test]
    fn the_plan_comes_from_the_environment_only() {
        let env: std::collections::HashMap<&str, &str> = [("BOS_UPD_PID", "9"), ("BOS_UPD_MSI", "m"), ("BOS_UPD_EXE", "e"), ("BOS_UPD_READY", "r"), ("BOS_UPD_LOG", "l"), ("BOS_UPD_HOME", "h"), ("BOS_UPD_HEALTH_MS", "5")].into();
        let p = plan_from_env(|k| env.get(k).map(|v| v.to_string())).unwrap();
        assert_eq!((p.os_pid, p.health_ms, p.wait_os_ms), (9, 5, battalion_host::boot::LaunchSettings::default().update_wait_os_ms));
        assert!(plan_from_env(|k| if k == "BOS_UPD_MSI" { None } else { env.get(k).map(|v| v.to_string()) }).is_none());
    }

    #[test]
    fn the_rollback_notice_is_shown_once() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(ROLLBACK_NOTE), r#"{"from":"0.2.14","to":"0.2.13","reason":"it ended before it was ready"}"#).unwrap();
        let n = take_rollback_notice(d.path()).unwrap();
        assert!(n.contains("0.2.14") && n.contains("went back to 0.2.13"), "{n}");
        assert!(take_rollback_notice(d.path()).is_none());
    }

    #[test]
    fn copy_tree_copies_nested_files() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        std::fs::create_dir_all(a.join("bundled")).unwrap();
        std::fs::write(a.join("x.exe"), b"1").unwrap();
        std::fs::write(a.join("bundled").join("y.bosapp"), b"2").unwrap();
        copy_tree(&a, &b).unwrap();
        assert_eq!(std::fs::read(b.join("bundled").join("y.bosapp")).unwrap(), b"2");
    }
}
