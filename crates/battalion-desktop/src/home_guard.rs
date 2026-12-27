// SPDX-License-Identifier: MPL-2.0
//! QA-SANDBOX-HOME-1: a sandbox or test build never opens the person's own BattalionOS home.
//!
//! At 2026-12-10 01:13Z a QA build (`org.battalionos.desktop.qai13`, run from `...\Dev\sandboxes\qa-integ-13\inst-up\app`) was
//! started from the Start menu shortcut its test MSI left behind. A shortcut carries no `BATTALION_HOME`, so the build opened the
//! default home (`%LOCALAPPDATA%\SuperiorSoft\BattalionOS`): it stopped the person's running apps as "leftovers of an older run",
//! rewrote their Start menu shortcuts and restarted their OS. Its own identifier kept it off the person's single-instance lock, so
//! nothing stopped it.
//!
//! The rule, checked before the home is created or any log is written in it:
//! a build whose identifier is not exactly [`OFFICIAL_ID`], or a build run from a sandbox folder ([`is_sandbox_exe`]), must be
//! given its own home in `BATTALION_HOME`. No `BATTALION_HOME`, or one that names the default home, refuses the start with a
//! clear message. Because the refusal comes before `instance::guard`, a sandbox start is never handed to (or takes over) the
//! person's running BattalionOS either.

use std::path::Path;

/// The identifier of the person's own BattalionOS (tauri.conf.json). Every other identifier is a test, QA or developer build.
pub const OFFICIAL_ID: &str = "org.battalionos.desktop";

/// A folder name that marks a sandbox anywhere in the program's path (`BattalionOS Files\Dev\sandboxes\<name>\...`).
pub const SANDBOX_DIR: &str = "sandboxes";

/// The program file runs from inside a sandbox folder (a path component equal to [`SANDBOX_DIR`], case folded).
pub fn is_sandbox_exe(exe: &Path) -> bool {
    exe.components().any(|c| c.as_os_str().to_string_lossy().eq_ignore_ascii_case(SANDBOX_DIR))
}

/// A home folder, compared with case and slashes folded on Windows (as `instance::instance_id` does).
pub fn norm_home(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let s = s.trim_end_matches('/').to_string();
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s
    }
}

/// May this build open the home it resolved? `built_id` is the identifier the build was made with (before any per-home suffix),
/// `exe` the running program file, `env_home` the non-empty `BATTALION_HOME` (None when unset or empty), `default_home` the home a
/// start without it uses. `Err` is the message to show; the start must end without touching any home.
pub fn check(built_id: &str, exe: &Path, env_home: Option<&Path>, default_home: Option<&Path>) -> Result<(), String> {
    let official_id = built_id == OFFICIAL_ID;
    let sandbox_exe = is_sandbox_exe(exe);
    if official_id && !sandbox_exe {
        return Ok(());
    }
    let why = match (official_id, sandbox_exe) {
        (false, true) => format!("it is a test build ({built_id}) run from a sandbox folder"),
        (false, false) => format!("it is a test build ({built_id})"),
        _ => "it runs from a sandbox folder".to_string(),
    };
    let opens_default = match env_home {
        None => true,
        Some(h) => default_home.is_some_and(|d| norm_home(d) == norm_home(h)),
    };
    if !opens_default {
        return Ok(());
    }
    let default = default_home.map(|d| d.display().to_string()).unwrap_or_else(|| "the default home".to_string());
    Err(format!(
        "This BattalionOS was not started: {why} ({}), and it would open your own BattalionOS home ({default}).\n\n\
         A test or sandbox build needs its own home: start it with BATTALION_HOME set to a folder of that sandbox.",
        exe.display()
    ))
}

/// `BATTALION_HOME` when set and non-empty (what `Paths::from_env` uses).
pub fn env_home() -> Option<std::path::PathBuf> {
    std::env::var_os(battalion_app_api::env::HOME).filter(|v| !v.is_empty()).map(std::path::PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn default() -> PathBuf {
        PathBuf::from(if cfg!(windows) { r"D:\data\SuperiorSoft\BattalionOS" } else { "/data/share/BattalionOS" })
    }
    fn installed() -> PathBuf {
        PathBuf::from(if cfg!(windows) { r"D:\programs\BattalionOS\battalion-desktop.exe" } else { "/opt/BattalionOS/battalion-desktop" })
    }
    fn sandbox_exe() -> PathBuf {
        PathBuf::from(if cfg!(windows) {
            r"D:\work\Dev\Sandboxes\qa-integ-13\inst-up\app\battalion-desktop.exe"
        } else {
            "/work/Dev/sandboxes/qa-integ-13/inst-up/app/battalion-desktop"
        })
    }
    fn own_home() -> PathBuf {
        PathBuf::from(if cfg!(windows) { r"D:\bos-sandbox\qa\home" } else { "/tmp/bos-sandbox/qa/home" })
    }

    #[test]
    fn the_persons_own_build_opens_the_default_home() {
        assert_eq!(check(OFFICIAL_ID, &installed(), None, Some(&default())), Ok(()));
        assert_eq!(check(OFFICIAL_ID, &installed(), Some(&own_home()), Some(&default())), Ok(()));
    }

    #[test]
    fn the_qai13_start_of_2026_12_10_is_refused() {
        // The start os.log recorded: org.battalionos.desktop.qai13 from the sandbox, no BATTALION_HOME, the default home.
        let e = check("org.battalionos.desktop.qai13", &sandbox_exe(), None, Some(&default())).unwrap_err();
        assert!(e.contains("org.battalionos.desktop.qai13") && e.contains("BATTALION_HOME"), "{e}");
    }

    #[test]
    fn a_test_identifier_without_its_own_home_is_refused_anywhere() {
        assert!(check(&["org.battalionos.desktop", "localtest"].join("."), &installed(), None, Some(&default())).is_err());
        assert!(check("org.battalionos.desktop.p0test", &installed(), None, None).is_err(), "no default home known: still refused");
    }

    #[test]
    fn a_home_that_names_the_default_one_is_refused_whatever_its_spelling() {
        let d = default();
        let spelled = if cfg!(windows) { PathBuf::from(d.to_string_lossy().to_uppercase().replace('\\', "/") + "/") } else { PathBuf::from(format!("{}/", d.display())) };
        assert!(check("org.battalionos.desktop.qai13", &sandbox_exe(), Some(&spelled), Some(&d)).is_err());
        assert!(check(OFFICIAL_ID, &sandbox_exe(), Some(&d), Some(&d)).is_err(), "the official id from a sandbox folder too");
    }

    #[test]
    fn the_official_id_run_from_a_sandbox_folder_needs_its_own_home() {
        assert!(check(OFFICIAL_ID, &sandbox_exe(), None, Some(&default())).is_err());
        assert_eq!(check(OFFICIAL_ID, &sandbox_exe(), Some(&own_home()), Some(&default())), Ok(()));
    }

    #[test]
    fn a_sandbox_build_with_its_own_home_starts() {
        assert_eq!(check("org.battalionos.desktop.qai13", &sandbox_exe(), Some(&own_home()), Some(&default())), Ok(()));
    }

    #[test]
    fn sandbox_folder_is_a_whole_path_component() {
        assert!(is_sandbox_exe(&sandbox_exe()));
        assert!(!is_sandbox_exe(&installed()));
        let near = PathBuf::from(if cfg!(windows) { r"C:\x\my-sandboxes-old\battalion-desktop.exe" } else { "/x/my-sandboxes-old/battalion-desktop" });
        assert!(!is_sandbox_exe(&near));
    }
}
