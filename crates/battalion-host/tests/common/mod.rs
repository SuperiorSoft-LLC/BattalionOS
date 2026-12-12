// SPDX-License-Identifier: MPL-2.0
//! Shared by the host tests: the demo library and its helper program, and a supervisor whose
//! workers are the fixture OS program (the test binary itself cannot be a worker).
#![allow(dead_code)]

use battalion_host::supervisor::{Settings, Supervisor};
use battalion_host::Paths;
use std::path::{Path, PathBuf};

/// TEST-HYGIENE-1: every scratch folder of a host test is a `TestDir` (removed on drop, under TMP/TEMP).
#[path = "../../src/test_dir.rs"]
mod test_dir;
pub use test_dir::TestDir;

/// WEB-FIX-13: a test home's Files stay in its temp dir, and the user home is a folder in the cargo target.
#[path = "../../src/test_home.rs"]
pub mod test_home;

/// The fixture OS program: answers to the worker argument like the real OS.
pub fn fixture_os() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_bos-fixture-os"))
}

pub fn sup(paths: Paths, settings: Settings) -> Supervisor {
    Supervisor::with_worker_exe(paths, settings, fixture_os())
}

/// The fixture's build output, freshly built: a cdylib is not a dependency of the tests, so cargo
/// would not rebuild a stale one. `cargo build -p demo-app` is a no-op when it is current.
fn find(name: &str, build: &[&str]) -> PathBuf {
    static BUILT: std::sync::Once = std::sync::Once::new();
    BUILT.call_once(|| {
        let ws = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        assert!(std::process::Command::new("cargo").args(build).current_dir(ws).status().unwrap().success(), "could not build the fixture");
    });
    std::env::current_exe().unwrap().ancestors().skip(1).take(6).map(|d| d.join(name)).find(|p| p.is_file()).unwrap_or_else(|| panic!("{name} not found near the test binary"))
}

/// File name of the demo library on this platform and its place inside a package.
pub const LIB_IN_PACKAGE: &str = if cfg!(windows) {
    "lib/demo_app.dll"
} else if cfg!(target_os = "macos") {
    "lib/libdemo_app.dylib"
} else {
    "lib/libdemo_app.so"
};
pub const HELPER_IN_PACKAGE: &str = if cfg!(windows) { "bin/demo-helper.exe" } else { "bin/demo-helper" };

pub fn demo_lib() -> PathBuf {
    static P: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    P.get_or_init(|| {
        let name = if cfg!(windows) {
            "demo_app.dll"
        } else if cfg!(target_os = "macos") {
            "libdemo_app.dylib"
        } else {
            "libdemo_app.so"
        };
        find(name, &["build", "-p", "demo-app"])
    })
    .clone()
}

pub fn demo_helper() -> PathBuf {
    static P: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    P.get_or_init(|| find(if cfg!(windows) { "demo-helper.exe" } else { "demo-helper" }, &["build", "-p", "demo-app"])).clone()
}

/// Lay the demo package into a version folder: the library, the helper program, `app.json`.
pub fn lay_demo(vdir: &Path) {
    std::fs::create_dir_all(vdir.join("lib")).unwrap();
    std::fs::create_dir_all(vdir.join("bin")).unwrap();
    std::fs::copy(demo_lib(), vdir.join(LIB_IN_PACKAGE)).unwrap();
    std::fs::copy(demo_helper(), vdir.join(HELPER_IN_PACKAGE)).unwrap();
}

pub fn pid_alive(pid: u32) -> bool {
    battalion_host::process::pid_running(pid)
}

/// End a process by pid, tree and all (a test cleanup; never by name).
pub fn kill_pid_tree(pid: u32) {
    battalion_host::process::kill_tree(&battalion_host::process::ProcId { pid, start: String::new() });
}

/// Whether the process is inside any Job Object (Windows) or leads its own group (unix).
/// `worker` leads the job: on unix the job is its process group; a Windows job has no leader.
pub fn in_job(pid: u32, worker: u32) -> bool {
    #[cfg(windows)]
    unsafe {
        let _ = worker;
        #[link(name = "kernel32")]
        extern "system" {
            fn OpenProcess(a: u32, i: i32, p: u32) -> *mut std::ffi::c_void;
            fn CloseHandle(h: *mut std::ffi::c_void) -> i32;
            fn IsProcessInJob(p: *mut std::ffi::c_void, job: *mut std::ffi::c_void, r: *mut i32) -> i32;
        }
        let h = OpenProcess(0x1000, 0, pid);
        assert!(!h.is_null());
        let mut r = 0;
        let ok = IsProcessInJob(h, std::ptr::null_mut(), &mut r);
        CloseHandle(h);
        ok != 0 && r != 0
    }
    #[cfg(unix)]
    {
        let out = std::process::Command::new("ps").args(["-o", "pgid=", "-p", &pid.to_string()]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim() == worker.to_string()
    }
}

/// The parent of a process (unix: ps; windows: toolhelp snapshot).
pub fn parent_of(pid: u32) -> Option<u32> {
    #[cfg(windows)]
    unsafe {
        #[repr(C)]
        struct Entry {
            size: u32,
            usage: u32,
            pid: u32,
            heap: usize,
            module: u32,
            threads: u32,
            parent: u32,
            pri: i32,
            flags: u32,
            exe: [u16; 260],
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn CreateToolhelp32Snapshot(f: u32, p: u32) -> *mut std::ffi::c_void;
            fn Process32FirstW(s: *mut std::ffi::c_void, e: *mut Entry) -> i32;
            fn Process32NextW(s: *mut std::ffi::c_void, e: *mut Entry) -> i32;
            fn CloseHandle(h: *mut std::ffi::c_void) -> i32;
        }
        let snap = CreateToolhelp32Snapshot(2, 0);
        let mut e: Entry = std::mem::zeroed();
        e.size = std::mem::size_of::<Entry>() as u32;
        let mut found = None;
        let mut ok = Process32FirstW(snap, &mut e);
        while ok != 0 {
            if e.pid == pid {
                found = Some(e.parent);
                break;
            }
            ok = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
        found
    }
    #[cfg(unix)]
    {
        let out = std::process::Command::new("ps").args(["-o", "ppid=", "-p", &pid.to_string()]).output().ok()?;
        String::from_utf8_lossy(&out.stdout).trim().parse().ok()
    }
}

/// A directory link `link` -> `target`: a junction on Windows (no admin needed), a symlink elsewhere. False if not possible.
pub fn dir_link(link: &Path, target: &Path) -> bool {
    #[cfg(windows)]
    {
        std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).output().map(|o| o.status.success()).unwrap_or(false)
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
}

/// TEST-HYGIENE-1: can this host make a directory link AND follow it? Some hosts (a sandbox, a filesystem without reparse
/// points, a policy that blocks junction traversal) make the junction but cannot open a file through it; a test that
/// proves links are refused would then fail for the wrong reason. Probes in a scratch folder of its own; when the answer
/// is no it prints why, so the caller's skip is visible in the test output.
/// AUDIT-FIX-1 (CODE-AUDIT-1 finding 7): the gate of a junction-escape security test. Links work: run it (`true`). They do not:
/// FAIL (panic) when this host must run it: the env flag `BOS_REQUIRE_LINK_TESTS=1`, any `CI` run, or a temp folder on NTFS/ReFS
/// (which makes and follows junctions, so a failure there is a real fault, not the filesystem). Anywhere else (an exFAT or FAT
/// TMP, a sandbox) the skip is printed to the real stderr, past the test harness's capture, so `cargo test` shows
/// `SKIPPED (not run)` for it instead of a silent "ok".
pub fn dir_links_or_skip(test: &str) -> bool {
    if dir_links_work() {
        return true;
    }
    let fs = tmp_filesystem();
    let flag = std::env::var("BOS_REQUIRE_LINK_TESTS").is_ok_and(|v| v == "1") || std::env::var_os("CI").is_some();
    let ntfs = fs.as_deref().is_some_and(|f| f.eq_ignore_ascii_case("NTFS") || f.eq_ignore_ascii_case("ReFS"));
    if flag || ntfs {
        panic!("{test}: directory links do not work on this host (TMP filesystem {fs:?}); this security test must run here (BOS_REQUIRE_LINK_TESTS/CI/NTFS)");
    }
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "SKIPPED (not run): {test}: this host cannot make or follow a directory link (TMP filesystem {fs:?}); set TMP to an NTFS folder to run it");
    false
}

/// The filesystem name of the volume that holds the temp folder (`NTFS`, `exFAT`, …), where the host can tell.
#[cfg(windows)]
pub fn tmp_filesystem() -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetVolumeInformationW, GetVolumePathNameW};
    let tmp: Vec<u16> = std::env::temp_dir().as_os_str().encode_wide().chain(Some(0)).collect();
    let mut vol = [0u16; 512];
    // SAFETY: both buffers are valid for the lengths given; the strings are NUL terminated.
    if unsafe { GetVolumePathNameW(tmp.as_ptr(), vol.as_mut_ptr(), vol.len() as u32) } == 0 {
        return None;
    }
    let mut name = [0u16; 64];
    let ok = unsafe { GetVolumeInformationW(vol.as_ptr(), std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), name.as_mut_ptr(), name.len() as u32) };
    if ok == 0 {
        return None;
    }
    let n = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    Some(String::from_utf16_lossy(&name[..n]))
}

#[cfg(not(windows))]
pub fn tmp_filesystem() -> Option<String> {
    None
}

pub fn dir_links_work() -> bool {
    let t = TestDir::new("bos-linkprobe");
    let target = t.join("target");
    let link = t.join("link");
    if std::fs::create_dir(&target).and_then(|_| std::fs::write(target.join("probe.txt"), "probe")).is_err() {
        eprintln!("skipped: cannot write the link probe in {}", t.display());
        return false;
    }
    if !dir_link(&link, &target) {
        eprintln!("skipped: this host cannot make a directory link (junction on Windows, symlink elsewhere)");
        return false;
    }
    match std::fs::read_to_string(link.join("probe.txt")) {
        Ok(s) if s == "probe" => true,
        r => {
            eprintln!("skipped: this host makes directory links but cannot follow them ({r:?}); the link tests run where links work");
            false
        }
    }
}
