// SPDX-License-Identifier: MPL-2.0
//! A stale WebView2 registration must not leave the window blank.
//!
//! Windows finds the WebView2 runtime through the registry: `...\EdgeUpdate\Clients\{F3017226-...}` names a version
//! (`pv`) and a folder (`location`). Some machines (Windows Sandbox's image is one) keep a `pv` whose version folder is
//! gone while a newer one sits next to it. Then the loader says "Could not find the WebView2 Runtime" and the window
//! stays white. The loader honours `WEBVIEW2_BROWSER_EXECUTABLE_FOLDER` first, so when the registered folder is missing
//! and a version folder with the runtime exists, the OS points that variable at the newest one before any window opens.
//! A machine whose registration is fine is left alone (the evergreen lookup stays in charge).

use std::path::{Path, PathBuf};

pub const FOLDER_VAR: &str = "WEBVIEW2_BROWSER_EXECUTABLE_FOLDER";
const RUNTIME_EXE: &str = "msedgewebview2.exe";

fn version_key(name: &str) -> Option<Vec<u32>> {
    let parts: Option<Vec<u32>> = name.split('.').map(|p| p.parse().ok()).collect();
    parts.filter(|p| p.len() >= 2)
}

fn has_runtime(dir: &Path) -> bool {
    dir.join(RUNTIME_EXE).is_file()
}

/// The newest version folder under `application_dir` that holds the runtime executable.
pub fn newest_runtime(application_dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(Vec<u32>, PathBuf)> = None;
    for e in std::fs::read_dir(application_dir).into_iter().flatten().flatten() {
        let path = e.path();
        let Some(key) = e.file_name().to_str().and_then(version_key) else { continue };
        if has_runtime(&path) && best.as_ref().is_none_or(|(k, _)| key > *k) {
            best = Some((key, path));
        }
    }
    best.map(|(_, p)| p)
}

/// The folder to force, or None when the registration works (or no runtime exists to force).
/// `registered` is the registry's (`location`, `pv`).
pub fn fallback_folder(registered: Option<(&Path, &str)>) -> Option<PathBuf> {
    let (location, pv) = registered?;
    if has_runtime(&location.join(pv)) {
        return None;
    }
    newest_runtime(location)
}

/// Parse `reg query` output: the data of value `name` (`    pv    REG_SZ    157.0.1`).
pub fn reg_value(output: &str, name: &str) -> Option<String> {
    output.lines().find_map(|l| {
        let rest = l.trim().strip_prefix(name)?;
        if !rest.starts_with(char::is_whitespace) {
            return None;
        }
        let data = rest.trim_start().strip_prefix("REG_SZ")?.trim();
        (!data.is_empty()).then(|| data.to_string())
    })
}

#[cfg(windows)]
fn registered() -> Option<(PathBuf, String)> {
    const CLIENT: &str = r"EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
    for root in [r"HKLM\SOFTWARE\WOW6432Node\Microsoft", r"HKLM\SOFTWARE\Microsoft", r"HKCU\SOFTWARE\Microsoft"] {
        // A `reg` that cannot start for one root does not end the search of the others.
        let Ok(out) = battalion_host::process::quiet(std::process::Command::new("reg").args(["query", &format!(r"{root}\{CLIENT}")])).output() else {
            continue;
        };
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        if let (Some(pv), Some(loc)) = (reg_value(&text, "pv"), reg_value(&text, "location")) {
            return Some((PathBuf::from(loc), pv));
        }
    }
    None
}

/// Call once at start, before the first window. Returns the folder it forced, if any.
pub fn apply_fallback() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if std::env::var_os(FOLDER_VAR).is_some() {
            return None;
        }
        let (loc, pv) = registered()?;
        let dir = fallback_folder(Some((&loc, &pv)))?;
        // SAFETY: called from main before any other thread starts.
        unsafe { std::env::set_var(FOLDER_VAR, &dir) };
        return Some(dir);
    }
    #[allow(unreachable_code)]
    None
}

/// OS-REFUSED-1 (QA): the environment variable a TEST build reads for a WebView2 DevTools (CDP) port, so QA can drive the OS's
/// windows with `--remote-debugging-port`. `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` does not work for that: the OS sets its own
/// browser arguments through the environment options (wry's defaults), and those win. A release build never reads it.
pub const QA_CDP_PORT_VAR: &str = "BOS_QA_CDP_PORT";
/// The arguments wry gives WebView2 when a window sets none (wry 0.57 `webview2/mod.rs`): kept, because setting our own replaces
/// them.
pub const WRY_DEFAULT_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";

/// The browser arguments for a CDP port: `None` in a release build (`test_build` false) whatever `port` says, and `None` for a
/// port that is not a number from 1 to 65535.
pub fn qa_cdp_args(test_build: bool, port: Option<&str>) -> Option<String> {
    if !test_build {
        return None;
    }
    let port: u16 = port?.trim().parse().ok().filter(|p| *p > 0)?;
    Some(format!("{WRY_DEFAULT_ARGS} --remote-debugging-port={port}"))
}

/// The browser arguments every OS window gets ([`crate::os_window::builder`]): a CDP port only in a test build (cargo feature
/// `test-update`, the `-TestBuild` of `packaging/release-os.ps1`) with [`QA_CDP_PORT_VAR`] set. Every window gets the same
/// arguments, so windows that share a WebView2 data folder never disagree; the first browser process (the OS shell) holds the
/// port. A release build has no such door: this is always `None` there and the variable is never read.
pub fn qa_browser_args() -> Option<String> {
    #[cfg(feature = "test-update")]
    {
        return qa_cdp_args(true, std::env::var(QA_CDP_PORT_VAR).ok().as_deref());
    }
    #[allow(unreachable_code)]
    None
}

#[cfg(test)]
mod qa_cdp_tests {
    use super::*;

    #[test]
    fn a_release_build_ignores_the_qa_cdp_port() {
        assert_eq!(qa_cdp_args(false, Some("9222")), None);
        #[cfg(not(feature = "test-update"))]
        {
            // SAFETY: test-only; no other test reads this variable.
            unsafe { std::env::set_var(QA_CDP_PORT_VAR, "9222") };
            assert_eq!(qa_browser_args(), None, "a release build never reads BOS_QA_CDP_PORT");
            unsafe { std::env::remove_var(QA_CDP_PORT_VAR) };
        }
    }

    #[test]
    fn a_test_build_adds_the_port_and_keeps_the_default_arguments() {
        let a = qa_cdp_args(true, Some(" 9222 ")).unwrap();
        assert!(a.starts_with(WRY_DEFAULT_ARGS), "{a}");
        assert!(a.ends_with(" --remote-debugging-port=9222"), "{a}");
        for bad in [None, Some(""), Some("0"), Some("70000"), Some("92x2")] {
            assert_eq!(qa_cdp_args(true, bad), None, "{bad:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime(root: &Path, ver: &str) {
        std::fs::create_dir_all(root.join(ver)).unwrap();
        std::fs::write(root.join(ver).join(RUNTIME_EXE), b"x").unwrap();
    }

    #[test]
    fn picks_the_newest_version_by_number_not_by_text() {
        let d = tempfile::tempdir().unwrap();
        runtime(d.path(), "99.0.1.1");
        runtime(d.path(), "158.0.4370.33");
        runtime(d.path(), "157.0.4341.60");
        std::fs::create_dir_all(d.path().join("SetupMetrics")).unwrap();
        std::fs::create_dir_all(d.path().join("159.0.1.1")).unwrap(); // no runtime inside: ignored
        assert_eq!(newest_runtime(d.path()).unwrap(), d.path().join("158.0.4370.33"));
    }

    #[test]
    fn a_stale_registration_falls_back_and_a_good_one_is_left_alone() {
        let d = tempfile::tempdir().unwrap();
        runtime(d.path(), "157.0.4341.60");
        runtime(d.path(), "158.0.4370.33");
        // The Sandbox case: pv names a folder that is gone.
        assert_eq!(fallback_folder(Some((d.path(), "157.0.4341.46"))), Some(d.path().join("158.0.4370.33")));
        // Registered folder exists: nothing to force.
        assert_eq!(fallback_folder(Some((d.path(), "157.0.4341.60"))), None);
        // No registration, or nothing installed: nothing to force.
        assert_eq!(fallback_folder(None), None);
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(fallback_folder(Some((empty.path(), "1.2.3.4"))), None);
    }

    #[test]
    fn reads_reg_query_output() {
        let out = "\r\nHKEY_LOCAL_MACHINE\\SOFTWARE\\X\r\n    name    REG_SZ    Microsoft EdgeWebView\r\n    pv    REG_SZ    157.0.4341.46\r\n    location    REG_SZ    C:\\Program Files (x86)\\Microsoft\\EdgeWebView\\Application\r\n";
        assert_eq!(reg_value(out, "pv").as_deref(), Some("157.0.4341.46"));
        assert_eq!(reg_value(out, "location").as_deref(), Some(r"C:\Program Files (x86)\Microsoft\EdgeWebView\Application"));
        assert_eq!(reg_value(out, "missing"), None);
    }
}
