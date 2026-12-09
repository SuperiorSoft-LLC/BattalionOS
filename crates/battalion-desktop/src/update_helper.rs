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
//! New in BOS-P0-2 (a rolled-back OS re-ran the broken version every poll, and the helper said "Updated" while the old one ran):
//!
//! 4. The new version counts as started only when the run that came up is the TARGET version (`boot.json`'s `version`, which the
//!    running program writes about itself). An installer that says "done" but left another version in place is not "Updated".
//! 5. A version that was rolled back, or that the installer did not put in place, goes on the skip list
//!    (`battalion_host::armory::osupdate::os_skip_version`): no check offers it again until a newer version appears.
//! 6. The rollback puts the Windows Installer registration back too: before installing, the installed version's own package
//!    (its install source) is copied to `<home>/staging/rollback.msi`; a rollback runs it (a downgrade, which the MSI allows), so
//!    the registry says the old version again and the next installer run is not a no-op. Without that package the folder copy
//!    is put back as before (files only) and the log says the registration still names the new version.
//!
//! The order of the steps is `run` over [`Ops`] (tested with a fake); the Windows `Ops` is below it.

use std::path::{Path, PathBuf};

/// The internal argument.
pub const ARG: &str = "--bos-os-update";
/// The helper's copy of the OS program, in `<home>/staging`.
pub const HELPER_EXE: &str = "bos-update-helper.exe";
/// The installed folder's copy, in `<home>/staging`.
pub const ROLLBACK_DIR: &str = "rollback";
/// BOS-P0-2: the installed version's own package, kept to put the installer registration back on a rollback (in `<home>/staging`).
pub const RESTORE_MSI: &str = "rollback.msi";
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
    /// BOS-P0-2: the program that started is another version (this one) than the target: the installer did not replace it.
    WrongVersion(String),
}

/// Two version strings name the same version (a leading `v` and spaces do not count).
pub fn same_version(a: &str, b: &str) -> bool {
    let n = |s: &str| s.trim().trim_start_matches('v').to_string();
    n(a) == n(b)
}

/// OS-TEST-ISOLATION-1: a version's numeric core and whether it is a pre-release (`0.2.20-dev.1`), for the downgrade check.
fn version_key(v: &str) -> (Vec<u64>, bool) {
    let v = v.trim().trim_start_matches('v');
    let (core, pre) = match v.split_once(['-', '+']) {
        Some((c, _)) => (c, v.contains('-') && !v.starts_with('+')),
        None => (v, false),
    };
    (core.split('.').map(|p| p.parse().unwrap_or(0)).collect(), pre)
}

/// True when `to` is strictly older than `from` (a pre-release is older than its release).
pub fn is_downgrade(from: &str, to: &str) -> bool {
    let ((mut a, pa), (mut b, pb)) = (version_key(from), version_key(to));
    let n = a.len().max(b.len());
    a.resize(n, 0);
    b.resize(n, 0);
    match b.cmp(&a) {
        std::cmp::Ordering::Less => true,
        std::cmp::Ordering::Greater => false,
        std::cmp::Ordering::Equal => pb && !pa,
    }
}

/// Env var that makes a downgrade an explicit rollback (the only way a helper installs an older version).
pub const ROLLBACK_ENV: &str = "BOS_UPD_ALLOW_ROLLBACK";

fn same_path(a: &Path, b: &Path) -> bool {
    let n = |p: &Path| p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase();
    n(a) == n(b)
}

/// OS-TEST-ISOLATION-1: refuse an update that must never run. The real installer (msiexec, a per-user MSI of the one
/// BattalionOS product) always installs over the user's real install, so (1) only the default home may run it; a sandbox or
/// test home (`BATTALION_HOME`) is refused unless a stand-in installer (test build) is used; (2) an older version is never
/// installed over a newer one unless `allow_rollback`. `default_home` is the home of a start without `BATTALION_HOME`.
pub fn preflight(p: &Plan, default_home: Option<&Path>, stand_in_installer: bool, allow_rollback: bool) -> Result<(), String> {
    if !stand_in_installer {
        match default_home {
            Some(d) if same_path(d, &p.home) => {}
            _ => {
                return Err(format!(
                    "refused: home {} is not the default home, and the real installer would replace the installed BattalionOS; a sandbox home never runs it",
                    p.home.display()
                ))
            }
        }
    }
    if !allow_rollback && is_downgrade(&p.from, &p.to) {
        return Err(format!("refused: {} is older than the installed {}; a downgrade needs an explicit rollback", p.to, p.from));
    }
    Ok(())
}

/// The inputs `preflight` needs, read from this process.
pub fn preflight_here(p: &Plan) -> Result<(), String> {
    let default = battalion_host::Paths::default_home();
    let stand_in = cfg!(feature = "test-update") && std::env::var_os("BATTALION_OS_UPDATE_INSTALLER").is_some_and(|v| !v.is_empty());
    let rollback = std::env::var(ROLLBACK_ENV).is_ok_and(|v| v == "1");
    preflight(p, default.as_ref().map(|d| d.root()), stand_in, rollback)
}

/// What the helper did, for the log and the tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The installer did not finish (cancelled or failed): the installed version was started again, nothing rolled back.
    InstallerFailed(i32),
    Updated,
    RolledBack(Health),
    /// BOS-P0-2: the installer said it was done, but the version that started is this one, not the target. Nothing is rolled
    /// back (the installed version runs), and the target is skipped.
    NotUpdated(String),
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
    /// How run `pid` came up within `ms`; `want` is the version it must be.
    fn health(&mut self, pid: u32, ms: u64, want: &str) -> Health;
    fn write_note(&mut self, path: &Path, text: &str) -> std::io::Result<()>;
    /// BOS-P0-2: copy the installed version's own package (of the product `new_msi` upgrades) to `dest`; its version.
    fn save_installed_package(&mut self, new_msi: &Path, dest: &Path) -> Result<String, String>;
    /// BOS-P0-2: run the saved package into `install_dir` (the rollback's installer run); its exit code.
    fn restore_install(&mut self, msi: &Path, install_dir: &Path) -> std::io::Result<i32>;
    /// BOS-P0-2: the version(s) the installer registration names now for the product `new_msi` belongs to.
    fn registered_version(&mut self, new_msi: &Path) -> Option<String>;
    /// BOS-P0-2: never offer `version` again.
    fn skip_version(&mut self, version: &str) -> std::io::Result<()>;
    fn log(&mut self, line: &str);
}

/// OS-UPDHELPER-RM-1: Windows Installer properties on every helper msiexec run. Restart Manager is off
/// (`MSIRESTARTMANAGERCONTROL=Disable`, `MSIDISABLERMRESTART=1`), so the installer never closes or restarts other running
/// programs it thinks hold files (the user's Explorer among them); the helper ends BattalionOS's own processes itself before
/// it installs. `REBOOT=ReallySuppress` keeps the machine from restarting.
pub const MSI_NO_RESTART_PROPS: [&str; 3] = ["MSIRESTARTMANAGERCONTROL=Disable", "MSIDISABLERMRESTART=1", "REBOOT=ReallySuppress"];

/// The msiexec arguments of a helper install (`/i`, the quoted package, `INSTALLDIR` when given, the UI level, `/norestart`
/// and [`MSI_NO_RESTART_PROPS`]), passed raw: msiexec reads its own quoting (a profile path can hold a space).
pub fn msiexec_args(msi: &Path, install_dir: Option<&Path>) -> Vec<String> {
    let mut a = vec!["/i".to_string(), format!("\"{}\"", msi.display())];
    if let Some(d) = install_dir {
        a.push(format!("INSTALLDIR=\"{}\"", d.display().to_string().trim_end_matches('\\')));
    }
    a.push("/passive".into());
    a.push("/norestart".into());
    a.extend(MSI_NO_RESTART_PROPS.iter().map(|s| s.to_string()));
    a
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
    let restore_dest = p.home.join("staging").join(RESTORE_MSI);
    let restore = match ops.save_installed_package(&p.msi, &restore_dest) {
        Ok(v) => {
            ops.log(&format!("helper: kept the installed version's package ({v}) to put the installer registration back on a rollback"));
            Some(restore_dest)
        }
        Err(e) => {
            ops.log(&format!("helper: no package of the installed version to put the installer registration back on a rollback ({e}); a rollback restores files only"));
            None
        }
    };
    let rb = Rollback { install_dir: &install_dir, backup: &backup, can: can_roll_back, msi: restore.as_deref() };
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
        return roll_back(p, ops, &rb, Health::Exited);
    };
    match ops.health(pid, p.health_ms, &p.to) {
        Health::Healthy => {
            ops.log(&format!("helper: BattalionOS {} started healthy (pid {pid})", p.to));
            Outcome::Updated
        }
        Health::WrongVersion(v) => {
            // The installer did not replace the program (e.g. its registration already named the target): the version that
            // runs is the installed one, so there is nothing to roll back, and installing the target again would do the same.
            ops.log(&format!("helper: the installer said it was done, but BattalionOS {v} started (pid {pid}), not {}: NOT updated; {} is skipped until a newer version is offered", p.to, p.to));
            skip(ops, &p.to);
            Outcome::NotUpdated(v)
        }
        h => roll_back(p, ops, &rb, h),
    }
}

fn skip(ops: &mut dyn Ops, version: &str) {
    if let Err(e) = ops.skip_version(version) {
        ops.log(&format!("helper: could not put {version} on the skip list: {e}"));
    }
}

/// What a rollback has to work with.
struct Rollback<'a> {
    install_dir: &'a Path,
    backup: &'a Path,
    /// The folder copy exists.
    can: bool,
    /// The installed version's package (puts the installer registration back).
    msi: Option<&'a Path>,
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

fn roll_back(p: &Plan, ops: &mut dyn Ops, rb: &Rollback, why: Health) -> Outcome {
    let reason = match why {
        Health::Exited => "it ended before it was ready",
        Health::TimedOut => "it did not get ready in time",
        Health::Healthy | Health::WrongVersion(_) => "",
    };
    // Whatever can be put back: this version is not offered again (no update loop).
    skip(ops, &p.to);
    if !rb.can && rb.msi.is_none() {
        ops.log(&format!("helper: BattalionOS {} did not start ({reason}) and there is no copy to roll back to; safe mode takes over at the next start", p.to));
        return Outcome::RolledBack(why);
    }
    ops.log(&format!("helper: BattalionOS {} did not start ({reason}); rolling back to {}", p.to, p.from));
    ops.end_tree(&p.exe);
    // The installed version's own package first: it puts the files AND the installer registration back.
    let mut restored = false;
    if let Some(msi) = rb.msi {
        match ops.restore_install(msi, rb.install_dir) {
            Ok(c) if installer_ok(c) => {
                ops.log(&format!("helper: reinstalled {} from its own package (msiexec exit {c})", p.from));
                restored = true;
            }
            Ok(c) => ops.log(&format!("helper: reinstalling {} from its own package failed (msiexec exit {c}); putting the folder copy back", p.from)),
            Err(e) => ops.log(&format!("helper: reinstalling {} from its own package did not run ({e}); putting the folder copy back", p.from)),
        }
    }
    if !restored && rb.can {
        if let Err(e) = ops.copy_dir(rb.backup, rb.install_dir) {
            ops.log(&format!("helper: the rollback copy failed: {e}"));
        }
    }
    match ops.registered_version(&p.msi) {
        Some(v) if same_version(&v, &p.from) => ops.log(&format!("helper: the installer registration names {v} again")),
        Some(v) => ops.log(&format!("helper: the installer registration still names {v} (the files are {}); {} stays skipped", p.from, p.to)),
        None => ops.log("helper: the installer registration could not be read"),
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
        if let Err(why) = preflight_here(&plan) {
            ops.log(&format!("helper: {why}; nothing was changed"));
            return Some(3);
        }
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

/// BOS-P0-2: the Windows Installer facts the rollback needs, read through msi.dll: the product a package upgrades (its
/// UpgradeCode), the installed product(s) of that code, their version and the package they were installed from.
#[cfg(windows)]
mod msi {
    use std::path::{Path, PathBuf};
    use windows_sys::Win32::System::ApplicationInstallationAndServicing::{
        MsiCloseHandle, MsiDatabaseOpenViewW, MsiEnumRelatedProductsW, MsiGetProductInfoW, MsiOpenDatabaseW, MsiRecordGetStringW, MsiViewExecute, MsiViewFetch, MSIDBOPEN_READONLY,
    };

    const OK: u32 = 0;
    const MORE_DATA: u32 = 234;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct H(u32);
    impl Drop for H {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe { MsiCloseHandle(self.0) };
            }
        }
    }

    /// A string out of an msi.dll call that takes (buffer, length in chars), retried once with the size it asked for.
    fn read_string(mut call: impl FnMut(*mut u16, *mut u32) -> u32) -> Result<String, u32> {
        let mut len: u32 = 256;
        for _ in 0..2 {
            let mut buf = vec![0u16; len as usize + 1];
            let mut n = len + 1;
            match call(buf.as_mut_ptr(), &mut n) {
                OK => return Ok(String::from_utf16_lossy(&buf[..n as usize])),
                MORE_DATA => len = n + 1,
                e => return Err(e),
            }
        }
        Err(MORE_DATA)
    }

    /// The UpgradeCode of a package file (its Property table), read without installing anything.
    pub fn upgrade_code(package: &Path) -> Result<String, String> {
        let path = wide(&package.display().to_string());
        let mut db = H(0);
        let r = unsafe { MsiOpenDatabaseW(path.as_ptr(), MSIDBOPEN_READONLY, &mut db.0) };
        if r != OK {
            return Err(format!("could not open {} (msi error {r})", package.display()));
        }
        let q = wide("SELECT `Value` FROM `Property` WHERE `Property` = 'UpgradeCode'");
        let mut view = H(0);
        let r = unsafe { MsiDatabaseOpenViewW(db.0, q.as_ptr(), &mut view.0) };
        if r != OK || unsafe { MsiViewExecute(view.0, 0) } != OK {
            return Err(format!("could not read the Property table of {} (msi error {r})", package.display()));
        }
        let mut rec = H(0);
        if unsafe { MsiViewFetch(view.0, &mut rec.0) } != OK {
            return Err(format!("{} has no UpgradeCode", package.display()));
        }
        read_string(|b, n| unsafe { MsiRecordGetStringW(rec.0, 1, b, n) }).map_err(|e| format!("UpgradeCode not readable (msi error {e})"))
    }

    fn product_info(code: &str, attr: &str) -> Option<String> {
        let (c, a) = (wide(code), wide(attr));
        read_string(|b, n| unsafe { MsiGetProductInfoW(c.as_ptr(), a.as_ptr(), b, n) }).ok()
    }

    /// The installed products of `upgrade`: (product code, version string).
    fn related(upgrade: &str) -> Vec<(String, String)> {
        let u = wide(upgrade);
        let mut out = Vec::new();
        for i in 0..16u32 {
            let mut buf = [0u16; 39];
            if unsafe { MsiEnumRelatedProductsW(u.as_ptr(), 0, i, buf.as_mut_ptr()) } != OK {
                break;
            }
            let code = String::from_utf16_lossy(&buf[..38]);
            let v = product_info(&code, "VersionString").unwrap_or_default();
            out.push((code, v));
        }
        out
    }

    /// The versions the registration names for the product `package` belongs to.
    pub fn registered_versions(package: &Path) -> Result<Vec<String>, String> {
        Ok(related(&upgrade_code(package)?).into_iter().map(|(_, v)| v).collect())
    }

    /// The installed version of the product `package` upgrades, and the full package it was installed from (Windows keeps
    /// only a stripped copy, which cannot reinstall: the install source is used, and must still be there).
    pub fn installed_package(package: &Path) -> Result<(String, PathBuf), String> {
        let list = related(&upgrade_code(package)?);
        let [(code, version)] = list.as_slice() else {
            return Err(format!("{} installed versions of this product are registered (one expected)", list.len()));
        };
        let dir = product_info(code, "InstallSource").filter(|s| !s.is_empty()).ok_or("its install source is not registered")?;
        let name = product_info(code, "PackageName").filter(|s| !s.is_empty()).ok_or("its package name is not registered")?;
        let src = Path::new(&dir).join(name);
        if !src.is_file() {
            return Err(format!("its package {} is gone", src.display()));
        }
        Ok((version.clone(), src))
    }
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
            for a in super::msiexec_args(msi, None) {
                c.raw_arg(a);
            }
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
        fn health(&mut self, pid: u32, ms: u64, want: &str) -> Health {
            let start = process::start_token_of(pid).unwrap_or_default();
            let id = process::ProcId { pid, start };
            let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
            loop {
                // The run writes its own version into boot.json as it starts (boot::begin): the real version of the program.
                if let Some(r) = boot::read(&self.paths).filter(|r| r.pid == pid) {
                    if !want.is_empty() && !r.version.is_empty() && !same_version(&r.version, want) {
                        return Health::WrongVersion(r.version);
                    }
                    if r.healthy {
                        return Health::Healthy;
                    }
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
        fn save_installed_package(&mut self, new_msi: &Path, dest: &Path) -> Result<String, String> {
            let (version, source) = msi::installed_package(new_msi)?;
            let _ = std::fs::remove_file(dest);
            std::fs::copy(&source, dest).map_err(|e| format!("copy {}: {e}", source.display()))?;
            Ok(version)
        }
        fn restore_install(&mut self, msi: &Path, install_dir: &Path) -> std::io::Result<i32> {
            let mut c = std::process::Command::new("msiexec.exe");
            // The old version's own package over the newer one: a downgrade (the MSI allows it), so the registration names it
            // again. INSTALLDIR keeps the folder (the newer version's remembered folder is the same one).
            for a in super::msiexec_args(msi, Some(install_dir)) {
                c.raw_arg(a);
            }
            Ok(c.status()?.code().unwrap_or(-1))
        }
        fn registered_version(&mut self, new_msi: &Path) -> Option<String> {
            msi::registered_versions(new_msi).ok().filter(|v| !v.is_empty()).map(|v| v.join(", "))
        }
        fn skip_version(&mut self, version: &str) -> std::io::Result<()> {
            battalion_host::armory::osupdate::os_skip_version(&self.paths, version)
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

    #[test]
    fn msiexec_turns_restart_manager_off() {
        // OS-UPDHELPER-RM-1: the installer must never close other running programs (Explorer) or restart the machine.
        let msi = Path::new(r"D:\BOS home\staging\BattalionOS.msi");
        let a = msiexec_args(msi, None);
        assert_eq!(
            a,
            ["/i", r#""D:\BOS home\staging\BattalionOS.msi""#, "/passive", "/norestart", "MSIRESTARTMANAGERCONTROL=Disable", "MSIDISABLERMRESTART=1", "REBOOT=ReallySuppress"]
        );
        let r = msiexec_args(msi, Some(Path::new(r"C:\Apps\BattalionOS\")));
        assert_eq!(r[2], r#"INSTALLDIR="C:\Apps\BattalionOS""#, "the folder without its trailing slash");
        for p in MSI_NO_RESTART_PROPS.iter().chain(["/passive", "/norestart"].iter()) {
            assert!(r.iter().any(|x| x == p), "the rollback reinstall carries {p} too");
        }
    }

    /// A fake that records every call and answers from its fields.
    #[derive(Default)]
    struct Fake {
        calls: Vec<String>,
        os_ends: bool,
        copy_fails: bool,
        code: i32,
        health: Option<Health>,
        start_fails: bool,
        /// The installed version's package: None = none found; Some(code) = found, and its reinstall exits `code`.
        restore: Option<i32>,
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
        fn health(&mut self, _pid: u32, _ms: u64, want: &str) -> Health {
            self.calls.push(format!("health {want}"));
            self.health.clone().unwrap_or(Health::Healthy)
        }
        fn write_note(&mut self, path: &Path, _text: &str) -> std::io::Result<()> {
            self.calls.push(format!("note {}", path.file_name().unwrap().to_string_lossy()));
            Ok(())
        }
        fn log(&mut self, line: &str) {
            self.calls.push(format!("log {line}"));
        }
        fn save_installed_package(&mut self, _new: &Path, dest: &Path) -> Result<String, String> {
            self.calls.push(format!("save {}", dest.file_name().unwrap().to_string_lossy()));
            if self.restore.is_some() { Ok("0.2.13".into()) } else { Err("no install source".into()) }
        }
        fn restore_install(&mut self, msi: &Path, _dir: &Path) -> std::io::Result<i32> {
            self.calls.push(format!("restore {}", msi.file_name().unwrap().to_string_lossy()));
            Ok(self.restore.unwrap_or(-1))
        }
        fn registered_version(&mut self, _new: &Path) -> Option<String> {
            self.calls.push("registered".into());
            Some(if self.restore.is_some_and(installer_ok) { "0.2.13" } else { "0.2.14" }.into())
        }
        fn skip_version(&mut self, v: &str) -> std::io::Result<()> {
            self.calls.push(format!("skip {v}"));
            Ok(())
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
        assert_eq!(steps(&f), ["ready", "wait 1234", "end_tree", "copy BattalionOS -> rollback", "save rollback.msi", "install", "start", "health 0.2.14"]);
        assert!(!steps(&f).iter().any(|c| c.starts_with("skip")), "a good update skips nothing");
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
        assert!(!steps(&f).iter().any(|c| c.starts_with("health")));
        assert!(installer_ok(3010) && installer_ok(1641) && !installer_ok(1603));
    }

    #[test]
    fn a_new_version_that_does_not_start_is_rolled_back_and_the_old_one_started() {
        for h in [Health::Exited, Health::TimedOut] {
            let mut f = Fake { os_ends: true, health: Some(h.clone()), ..Default::default() };
            assert_eq!(run(&plan(), &mut f), Outcome::RolledBack(h));
            let s = steps(&f);
            let tail = &s[s.len() - 6..];
            assert_eq!(tail, ["skip 0.2.14", "end_tree", "copy rollback -> BattalionOS", "registered", "note os-update-rollback.json", "start"]);
            assert!(f.calls.iter().any(|c| c.contains("registration still names 0.2.14")), "files only: the log says so");
        }
    }

    #[test]
    fn a_rollback_reinstalls_the_old_package_so_the_registration_matches_the_files() {
        let mut f = Fake { os_ends: true, health: Some(Health::Exited), restore: Some(0), ..Default::default() };
        assert_eq!(run(&plan(), &mut f), Outcome::RolledBack(Health::Exited));
        let s = steps(&f);
        let tail = &s[s.len() - 6..];
        assert_eq!(tail, ["skip 0.2.14", "end_tree", "restore rollback.msi", "registered", "note os-update-rollback.json", "start"], "no folder copy after a good reinstall");
        assert!(f.calls.iter().any(|c| c.contains("registration names 0.2.13 again")));
        // The reinstall fails: the folder copy is put back instead.
        let mut f = Fake { os_ends: true, health: Some(Health::TimedOut), restore: Some(1603), ..Default::default() };
        run(&plan(), &mut f);
        let s = steps(&f);
        let r = s.iter().position(|c| *c == "restore rollback.msi").unwrap();
        assert_eq!(s[r + 1], "copy rollback -> BattalionOS");
    }

    #[test]
    fn another_version_coming_up_is_not_updated_and_the_target_is_skipped() {
        // The MERGE-8 loop: the installer was a no-op (its registration named the target already), so the old program started.
        let mut f = Fake { os_ends: true, health: Some(Health::WrongVersion("0.2.13".into())), restore: Some(0), ..Default::default() };
        assert_eq!(run(&plan(), &mut f), Outcome::NotUpdated("0.2.13".into()));
        let s = steps(&f);
        assert_eq!(&s[s.len() - 2..], ["health 0.2.14", "skip 0.2.14"], "nothing rolled back, nothing started again");
        assert!(!f.calls.iter().any(|c| c.contains("started healthy")), "no false Updated");
        assert!(f.calls.iter().any(|c| c.contains("NOT updated")));
    }

    #[test]
    fn versions_compare_without_a_v_prefix() {
        assert!(same_version("v0.91.1", "0.91.1") && same_version(" 0.91.1", "0.91.1"));
        assert!(!same_version("0.91.1", "0.91.2"));
    }

    #[test]
    fn no_copy_means_no_rollback_but_the_update_still_runs() {
        let mut f = Fake { os_ends: true, copy_fails: true, health: Some(Health::Exited), ..Default::default() };
        assert_eq!(run(&plan(), &mut f), Outcome::RolledBack(Health::Exited));
        assert!(steps(&f).contains(&"install"));
        assert!(!steps(&f).iter().any(|c| c.starts_with("note")));
        assert!(steps(&f).contains(&"skip 0.2.14"), "even with nothing to roll back to, the version is not offered again");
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

    // ---- OS-TEST-ISOLATION-1 ----
    fn plan_at(home: &str, from: &str, to: &str) -> Plan {
        Plan { home: home.into(), from: from.into(), to: to.into(), ..plan() }
    }
    const DEF: &str = "C:/Users/u/AppData/Local/SuperiorSoft/BattalionOS";

    #[test]
    fn a_sandbox_home_never_runs_the_real_installer() {
        let p = plan_at("C:/Users/u/bos-coll11-dev/os", "0.2.20-dev.1", "0.2.21");
        let e = preflight(&p, Some(Path::new(DEF)), false, false).unwrap_err();
        assert!(e.contains("not the default home"), "{e}");
        assert!(preflight(&p, None, false, false).is_err(), "no known default home: refuse");
        // a test build's stand-in installer never touches the real product
        assert!(preflight(&p, Some(Path::new(DEF)), true, false).is_ok());
    }

    #[test]
    fn the_default_home_updates_forward_only() {
        let p = plan_at(r"C:\USERS\U\appdata\local\superiorsoft\battalionos\","0.2.18", "0.2.19");
        assert!(preflight(&p, Some(Path::new(DEF)), false, false).is_ok(), "case, slash and trailing slash do not matter");
        let d = plan_at(DEF, "0.2.20-dev.1", "0.2.18");
        assert!(preflight(&d, Some(Path::new(DEF)), false, false).unwrap_err().contains("older"));
        assert!(preflight(&d, Some(Path::new(DEF)), false, true).is_ok(), "an explicit rollback may go back");
        assert!(preflight(&d, Some(Path::new(DEF)), true, false).is_err(), "a stand-in installer still refuses a downgrade");
    }

    #[test]
    fn version_order() {
        assert!(is_downgrade("0.2.20-dev.1", "0.2.18"));
        assert!(is_downgrade("0.2.20", "0.2.20-dev.1"));
        assert!(!is_downgrade("0.2.20-dev.1", "0.2.20"));
        assert!(!is_downgrade("0.2.18", "v0.2.18"));
        assert!(!is_downgrade("0.2.9", "0.2.10"));
        assert!(is_downgrade("0.10.0", "0.9.9"));
    }

    fn files_under(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                if !matches!(p.file_name().and_then(|n| n.to_str()), Some("target" | ".git" | "node_modules")) {
                    files_under(&p, ext, out);
                }
            } else if p.extension().is_some_and(|x| x == ext) {
                out.push(p);
            }
        }
    }

    /// GUARD: msiexec is run from exactly one Rust file (this one), and the helper start and the hand-over both call the
    /// preflight first; every script that runs msiexec is on the audited list below.
    #[test]
    fn no_path_runs_msiexec_on_the_real_product_unguarded() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
        let mut rs = vec![];
        files_under(&root.join("crates"), "rs", &mut rs);
        for f in rs {
            let t = std::fs::read_to_string(&f).unwrap_or_default();
            let runs = t.contains("Command::new(\"msiexec") || t.contains("Command::new(\"msiexec.exe\")");
            let me = f.file_name().is_some_and(|n| n == "update_helper.rs");
            assert!(!runs || me, "{} runs msiexec; only update_helper.rs may (behind preflight)", f.display());
        }
        let helper = include_str!("update_helper.rs");
        let (run_if, pre) = (helper.find("pub fn run_if_helper").unwrap(), helper.find("preflight_here(&plan)").unwrap());
        assert!(pre > run_if && pre < helper[run_if..].find("run(&plan").map(|i| i + run_if).unwrap(), "the helper start must preflight before run");
        let cmds = include_str!("commands.rs");
        let (g, sp) = (cmds.find("preflight_here(&guard)").unwrap(), cmds.find("std::fs::copy(&exe, &helper)").unwrap());
        assert!(g < sp, "the hand-over must preflight before it copies or starts the helper");

        // Audited scripts that run msiexec (OS-TEST-ISOLATION-1): each drives its own throwaway install folder / sandbox and
        // never the default home's product, or is the owner's local-repo tool. A new script must be added here deliberately.
        const AUDITED: [&str; 3] = ["local-os-repo.ps1", "bos-p0-1-e2e.ps1", "bos-p0-2-proof.ps1"];
        let mut ps = vec![];
        files_under(&root.join("scripts"), "ps1", &mut ps);
        for f in ps {
            let name = f.file_name().unwrap().to_string_lossy().to_string();
            let t = std::fs::read_to_string(&f).unwrap_or_default().to_lowercase();
            if t.contains("msiexec") && !AUDITED.contains(&name.as_str()) {
                panic!("script {name} runs msiexec and is not on the audited list");
            }
        }
    }
}
