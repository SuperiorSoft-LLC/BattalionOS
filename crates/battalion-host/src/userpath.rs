// SPDX-License-Identifier: MPL-2.0
//! OS-BIN-1: "Also make these available in outside terminals" (os.json `path.outsideTerminals`, off by default). When on, the
//! OS adds ONE entry, the OS tools folder, to the person's user PATH; turning it off (or uninstalling the OS:
//! `--remove-user-path`, run by the MSI) takes that entry out again. Nothing else of the person's PATH is ever touched.
//!
//! ```text
//! Linux     ONE snippet, battalionos-path.sh: /etc/profile.d (a system install, run as root) or ~/.profile.d (a user install;
//!           ~/.profile gets a marked block that sources ~/.profile.d/*.sh when it does not already)
//! macOS     the same, with ~/.zprofile as the user profile (zsh)
//! Windows   HKCU\Environment Path (REG_EXPAND_SZ), then WM_SETTINGCHANGE "Environment" so new terminals see it
//! Android   none: apps reach the tools through the capability only
//! ```
//!
//! Every store is behind [`UserPath`], and the list logic behind [`EnvValue`], so tests run on a fake value and temp folders:
//! no test ever reads or writes the real PATH or registry.

use crate::tools::{PathSettings, ToolError};
use crate::Paths;
use std::io;
use std::path::{Path, PathBuf};

/// Where the person's user PATH lives on this device.
pub trait UserPath: Send + Sync {
    /// `dir` is on it.
    fn has(&self, dir: &Path) -> io::Result<bool>;
    /// Add `dir` once (nothing when it is there already).
    fn add(&self, dir: &Path) -> io::Result<()>;
    /// Take `dir` out (nothing when it is not there).
    fn remove(&self, dir: &Path) -> io::Result<()>;
    /// Where this is, in words (Settings shows it).
    fn describe(&self) -> String;
}

/// One stored PATH-like value (the Windows registry value; a fake in tests).
pub trait EnvValue: Send + Sync {
    fn read(&self) -> io::Result<Option<String>>;
    fn write(&self, value: &str) -> io::Result<()>;
    /// Tell running programs the value changed (Windows: WM_SETTINGCHANGE). Nothing by default.
    fn announce(&self) {}
    fn describe(&self) -> String;
}

fn same(a: &str, b: &Path) -> bool {
    let n = |s: &str| {
        let s = s.trim().trim_matches('"').replace('\\', "/");
        let s = s.trim_end_matches('/').to_string();
        if cfg!(windows) { s.to_ascii_lowercase() } else { s }
    };
    n(a) == n(&b.to_string_lossy())
}

/// A `;`-separated PATH value (Windows' own form, whatever the host): the entries are kept exactly as written, ours is appended at
/// the end so the person's own tools keep winning.
pub struct PathList<V: EnvValue> {
    pub value: V,
}

impl<V: EnvValue> PathList<V> {
    fn entries(&self) -> io::Result<Vec<String>> {
        Ok(self.value.read()?.unwrap_or_default().split(';').filter(|e| !e.trim().is_empty()).map(str::to_string).collect())
    }
}

impl<V: EnvValue> UserPath for PathList<V> {
    fn has(&self, dir: &Path) -> io::Result<bool> {
        Ok(self.entries()?.iter().any(|e| same(e, dir)))
    }
    fn add(&self, dir: &Path) -> io::Result<()> {
        let mut e = self.entries()?;
        if e.iter().any(|x| same(x, dir)) {
            return Ok(());
        }
        e.push(dir.display().to_string());
        self.value.write(&e.join(";"))?;
        self.value.announce();
        Ok(())
    }
    fn remove(&self, dir: &Path) -> io::Result<()> {
        let e = self.entries()?;
        let kept: Vec<String> = e.iter().filter(|x| !same(x, dir)).cloned().collect();
        if kept.len() == e.len() {
            return Ok(());
        }
        self.value.write(&kept.join(";"))?;
        self.value.announce();
        Ok(())
    }
    fn describe(&self) -> String {
        self.value.describe()
    }
}

/// The snippet's file name in a `profile.d` folder.
pub const SNIPPET: &str = "battalionos-path.sh";
const BEGIN: &str = "# >>> BattalionOS profile.d >>>";
const END: &str = "# <<< BattalionOS profile.d <<<";

/// The Linux store (and the Unix one in general): ONE snippet, `<dir>/battalionos-path.sh`, that a login shell sources. A system
/// install writes it to `/etc/profile.d` (`loader: None`: the system profile sources that folder). A user install writes it to
/// `~/.profile.d`, and when the person's profile (`loader`: `~/.profile`, `~/.zprofile` on macOS) does not source that folder yet,
/// adds a marked block that does, taken out again with the snippet when nothing else is in the folder.
pub struct ProfileD {
    pub dir: PathBuf,
    pub loader: Option<PathBuf>,
}

impl ProfileD {
    fn snippet(&self) -> PathBuf {
        self.dir.join(SNIPPET)
    }
    fn read(p: &Path) -> io::Result<String> {
        match std::fs::read_to_string(p) {
            Ok(t) => Ok(t),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) => Err(e),
        }
    }
    /// The text without our marked block.
    fn without_block(text: &str) -> String {
        let mut out = String::new();
        let mut inside = false;
        for line in text.lines() {
            match line.trim() {
                l if l == BEGIN => inside = true,
                l if l == END => inside = false,
                _ if !inside => {
                    out.push_str(line);
                    out.push('\n');
                }
                _ => {}
            }
        }
        out
    }
    fn sh_quote(p: &Path) -> String {
        format!("'{}'", p.display().to_string().replace('\'', "'\\''"))
    }
}

/// The snippet: `dir` in front of PATH once, as `BOS_PATH` too. POSIX sh, so every login shell reads it.
pub fn snippet_text(dir: &Path) -> String {
    let d = ProfileD::sh_quote(dir);
    format!("# BattalionOS Path: the OS tools folder for terminals BattalionOS did not open. Written by BattalionOS\n# (Settings > Path > Also make these available in outside terminals); turning that off removes this file.\nBOS_PATH={d}\ncase \":$PATH:\" in\n  *\":$BOS_PATH:\"*) ;;\n  *) PATH=\"$BOS_PATH:$PATH\" ;;\nesac\nexport BOS_PATH PATH\n")
}

impl UserPath for ProfileD {
    fn has(&self, dir: &Path) -> io::Result<bool> {
        Ok(Self::read(&self.snippet())?.contains(&Self::sh_quote(dir)))
    }
    fn add(&self, dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        crate::store::write_atomic(&self.snippet(), snippet_text(dir).as_bytes())?;
        if let Some(l) = &self.loader {
            let t = Self::read(l)?;
            if !t.contains(".profile.d") {
                let mut t = t;
                if !t.is_empty() && !t.ends_with('\n') {
                    t.push('\n');
                }
                let d = Self::sh_quote(&self.dir);
                t.push_str(&format!("{BEGIN}\nfor f in {d}/*.sh; do [ -r \"$f\" ] && . \"$f\"; done; unset f\n{END}\n"));
                crate::store::write_atomic(l, t.as_bytes())?;
            }
        }
        Ok(())
    }
    fn remove(&self, _dir: &Path) -> io::Result<()> {
        match std::fs::remove_file(self.snippet()) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        if let Some(l) = &self.loader {
            let others = std::fs::read_dir(&self.dir).map(|rd| rd.flatten().any(|e| e.path().extension().is_some_and(|x| x == "sh"))).unwrap_or(false);
            let t = Self::read(l)?;
            if !others && t.contains(BEGIN) {
                crate::store::write_atomic(l, Self::without_block(&t).as_bytes())?;
            }
            let _ = std::fs::remove_dir(&self.dir); // only when empty
        }
        Ok(())
    }
    fn describe(&self) -> String {
        self.snippet().display().to_string()
    }
}

/// Linux: whether this process runs as root (the `Uid:` line of `/proc/self/status`), so the OS is a system install.
#[cfg(all(unix, not(target_os = "android")))]
fn is_root() -> bool {
    std::fs::read_to_string("/proc/self/status").ok().and_then(|t| t.lines().find(|l| l.starts_with("Uid:")).and_then(|l| l.split_whitespace().nth(1)).map(|u| u == "0")).unwrap_or(false)
}

/// The person's real user PATH on this device; `None` where there is none to change (Android).
pub fn system() -> Option<Box<dyn UserPath>> {
    #[cfg(windows)]
    {
        Some(Box::new(PathList { value: registry::UserEnvironment }))
    }
    #[cfg(all(unix, not(target_os = "android")))]
    {
        let etc = PathBuf::from("/etc/profile.d");
        if is_root() && etc.is_dir() {
            return Some(Box::new(ProfileD { dir: etc, loader: None }));
        }
        let home = PathBuf::from(std::env::var_os("HOME").filter(|h| !h.is_empty())?);
        // macOS maps onto the same design: zsh, its login shell, reads ~/.zprofile instead of ~/.profile.
        let loader = home.join(if cfg!(target_os = "macos") { ".zprofile" } else { ".profile" });
        Some(Box::new(ProfileD { dir: home.join(".profile.d"), loader: Some(loader) }))
    }
    #[cfg(not(any(windows, all(unix, not(target_os = "android")))))]
    {
        None
    }
}

/// The argument the installer's uninstall passes ([`run_if_remove_arg`]).
pub const REMOVE_ARG: &str = "--remove-user-path";

/// OS-BIN-1: started as `BattalionOS --remove-user-path` (the MSI's uninstall): take the OS tools folder of this OS home out of the
/// user PATH and end, before any window code. `None` = not that start.
pub fn run_if_remove_arg() -> Option<i32> {
    if !std::env::args().skip(1).any(|a| a == REMOVE_ARG) {
        return None;
    }
    let Some(paths) = Paths::from_env() else { return Some(0) };
    Some(match system().map(|s| s.remove(&paths.bin())) {
        Some(Err(_)) => 1,
        _ => 0,
    })
}

/// Settings' switch: remember `on` in os.json and add or take out the OS tools folder on `store`. The setting is saved only when
/// the store took the change.
pub fn set_outside_terminals(paths: &Paths, store: &dyn UserPath, on: bool) -> Result<bool, ToolError> {
    let bin = paths.bin();
    if on {
        std::fs::create_dir_all(&bin).map_err(|e| ToolError::Io(e.to_string()))?;
        store.add(&bin)
    } else {
        store.remove(&bin)
    }
    .map_err(|e| ToolError::Io(format!("could not change the user PATH ({}): {e}", store.describe())))?;
    let mut st = PathSettings::load(paths);
    st.outside_terminals = on;
    st.save(paths)?;
    Ok(on)
}

/// At start: the store agrees with the setting (the person may have edited their PATH by hand, or the OS home moved).
pub fn reconcile(paths: &Paths, store: &dyn UserPath) -> io::Result<()> {
    let bin = paths.bin();
    let on = PathSettings::load(paths).outside_terminals;
    match (on, store.has(&bin)?) {
        (true, false) => store.add(&bin),
        _ => Ok(()), // off: an entry the person added themselves is theirs, never taken away at start
    }
}

#[cfg(windows)]
mod registry {
    //! HKCU\Environment `Path`. Read as REG_SZ or REG_EXPAND_SZ, written as REG_EXPAND_SZ (Windows' own type for it, so `%VAR%`
    //! entries the person has keep working).
    use std::ffi::c_void;
    use std::io;

    type Hkey = *mut c_void;
    const HKEY_CURRENT_USER: Hkey = 0x8000_0001u32 as usize as Hkey;
    const KEY_READ: u32 = 0x20019;
    const KEY_WRITE: u32 = 0x20006;
    const REG_SZ: u32 = 1;
    const REG_EXPAND_SZ: u32 = 2;
    const ERROR_FILE_NOT_FOUND: i32 = 2;
    const HWND_BROADCAST: isize = 0xffff;
    const WM_SETTINGCHANGE: u32 = 0x001A;
    const SMTO_ABORTIFHUNG: u32 = 0x0002;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(key: Hkey, sub: *const u16, opts: u32, sam: u32, out: *mut Hkey) -> i32;
        fn RegQueryValueExW(key: Hkey, name: *const u16, reserved: *mut u32, ty: *mut u32, data: *mut u8, len: *mut u32) -> i32;
        fn RegSetValueExW(key: Hkey, name: *const u16, reserved: u32, ty: u32, data: *const u8, len: u32) -> i32;
        fn RegCloseKey(key: Hkey) -> i32;
    }
    #[link(name = "user32")]
    extern "system" {
        fn SendMessageTimeoutW(hwnd: isize, msg: u32, w: usize, l: isize, flags: u32, timeout: u32, result: *mut usize) -> isize;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct Key(Hkey);
    impl Drop for Key {
        fn drop(&mut self) {
            unsafe { RegCloseKey(self.0) };
        }
    }
    fn open(sam: u32) -> io::Result<Key> {
        let mut h: Hkey = std::ptr::null_mut();
        let r = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide("Environment").as_ptr(), 0, sam, &mut h) };
        if r != 0 {
            return Err(io::Error::from_raw_os_error(r));
        }
        Ok(Key(h))
    }

    pub struct UserEnvironment;

    impl super::EnvValue for UserEnvironment {
        fn read(&self) -> io::Result<Option<String>> {
            let k = open(KEY_READ)?;
            let name = wide("Path");
            let (mut ty, mut len) = (0u32, 0u32);
            let r = unsafe { RegQueryValueExW(k.0, name.as_ptr(), std::ptr::null_mut(), &mut ty, std::ptr::null_mut(), &mut len) };
            if r == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            if r != 0 {
                return Err(io::Error::from_raw_os_error(r));
            }
            if ty != REG_SZ && ty != REG_EXPAND_SZ {
                return Err(io::Error::other("the user Path is not a text value; left as it is"));
            }
            let mut buf = vec![0u16; (len as usize).div_ceil(2) + 1];
            let mut blen = (buf.len() * 2) as u32;
            let r = unsafe { RegQueryValueExW(k.0, name.as_ptr(), std::ptr::null_mut(), &mut ty, buf.as_mut_ptr() as *mut u8, &mut blen) };
            if r != 0 {
                return Err(io::Error::from_raw_os_error(r));
            }
            let n = (blen as usize / 2).min(buf.len());
            let s = String::from_utf16_lossy(&buf[..n]);
            Ok(Some(s.trim_end_matches('\0').to_string()))
        }
        fn write(&self, value: &str) -> io::Result<()> {
            let k = open(KEY_WRITE)?;
            let data = wide(value);
            let r = unsafe { RegSetValueExW(k.0, wide("Path").as_ptr(), 0, REG_EXPAND_SZ, data.as_ptr() as *const u8, (data.len() * 2) as u32) };
            if r != 0 {
                return Err(io::Error::from_raw_os_error(r));
            }
            Ok(())
        }
        fn announce(&self) {
            let env = wide("Environment");
            let mut out = 0usize;
            unsafe { SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, env.as_ptr() as isize, SMTO_ABORTIFHUNG, 5000, &mut out) };
        }
        fn describe(&self) -> String {
            r"HKCU\Environment\Path".into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake {
        v: Mutex<Option<String>>,
        announced: Mutex<u32>,
    }
    impl EnvValue for Fake {
        fn read(&self) -> io::Result<Option<String>> {
            Ok(self.v.lock().unwrap().clone())
        }
        fn write(&self, value: &str) -> io::Result<()> {
            *self.v.lock().unwrap() = Some(value.into());
            Ok(())
        }
        fn announce(&self) {
            *self.announced.lock().unwrap() += 1;
        }
        fn describe(&self) -> String {
            "fake".into()
        }
    }

    #[test]
    fn the_list_gets_one_entry_at_the_end_and_loses_only_that_one() {
        let s = PathList { value: Fake { v: Mutex::new(Some(r"C:\a;%USERPROFILE%\b".into())), ..Default::default() } };
        let bin = Path::new(r"C:\home\bin");
        s.add(bin).unwrap();
        s.add(bin).unwrap();
        assert_eq!(s.value.read().unwrap().unwrap(), r"C:\a;%USERPROFILE%\b;C:\home\bin");
        assert!(s.has(Path::new(r"c:\HOME\bin\")).unwrap() || !cfg!(windows));
        s.remove(bin).unwrap();
        assert_eq!(s.value.read().unwrap().unwrap(), r"C:\a;%USERPROFILE%\b");
        assert_eq!(*s.value.announced.lock().unwrap(), 2);
        s.remove(bin).unwrap();
        assert_eq!(*s.value.announced.lock().unwrap(), 2, "no change, no broadcast");
    }

    #[test]
    fn an_empty_user_path_gets_just_the_one_entry() {
        let s = PathList { value: Fake::default() };
        s.add(Path::new("/h/bin")).unwrap();
        assert_eq!(s.value.read().unwrap().unwrap(), "/h/bin");
    }

    #[test]
    fn a_user_install_writes_one_snippet_and_a_loader_only_when_the_profile_has_none() {
        let d = tempfile::tempdir().unwrap();
        let profile = d.path().join(".profile");
        std::fs::write(&profile, "alias ll='ls -l'\n").unwrap();
        let s = ProfileD { dir: d.path().join(".profile.d"), loader: Some(profile.clone()) };
        let bin = Path::new("/home/me/.local/share/BattalionOS/bin");
        s.add(bin).unwrap();
        s.add(bin).unwrap();
        assert!(s.has(bin).unwrap());
        let snip = std::fs::read_to_string(d.path().join(".profile.d").join(SNIPPET)).unwrap();
        assert!(snip.contains("BOS_PATH='/home/me/.local/share/BattalionOS/bin'") && snip.contains("export BOS_PATH PATH"));
        let t = std::fs::read_to_string(&profile).unwrap();
        assert_eq!(t.matches(BEGIN).count(), 1);
        assert!(t.starts_with("alias ll"));
        s.remove(bin).unwrap();
        assert!(!d.path().join(".profile.d").exists());
        assert_eq!(std::fs::read_to_string(&profile).unwrap(), "alias ll='ls -l'\n");
    }

    #[test]
    fn a_profile_that_already_sources_profile_d_is_left_alone_and_a_system_install_has_no_loader() {
        let d = tempfile::tempdir().unwrap();
        let profile = d.path().join(".profile");
        let own = "for f in ~/.profile.d/*.sh; do . \"$f\"; done\n";
        std::fs::write(&profile, own).unwrap();
        let s = ProfileD { dir: d.path().join(".profile.d"), loader: Some(profile.clone()) };
        s.add(Path::new("/x/bin")).unwrap();
        assert_eq!(std::fs::read_to_string(&profile).unwrap(), own);
        let sys = ProfileD { dir: d.path().join("etc-profile.d"), loader: None };
        sys.add(Path::new("/opt/battalionos/bin")).unwrap();
        assert!(d.path().join("etc-profile.d").join(SNIPPET).is_file());
        sys.remove(Path::new("/opt/battalionos/bin")).unwrap();
        assert!(!d.path().join("etc-profile.d").join(SNIPPET).exists());
    }

    /// The snippet does what it says in a real POSIX shell: BOS_PATH in front of PATH, once, even when sourced twice.
    #[cfg(all(unix, not(target_os = "android")))]
    #[test]
    fn the_snippet_runs_in_sh() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join(SNIPPET);
        std::fs::write(&f, snippet_text(Path::new("/opt/bos dir/bin"))).unwrap();
        let out = std::process::Command::new("sh").arg("-c").arg(format!(". '{0}'; . '{0}'; printf %s \"$PATH\"", f.display())).env("PATH", "/usr/bin:/bin").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "/opt/bos dir/bin:/usr/bin:/bin");
    }

    #[test]
    fn the_switch_saves_the_setting_and_changes_only_the_store_it_is_given() {
        let d = tempfile::tempdir().unwrap();
        let p = Paths::new(d.path());
        let s = PathList { value: Fake { v: Mutex::new(Some("X".into())), ..Default::default() } };
        set_outside_terminals(&p, &s, true).unwrap();
        assert!(PathSettings::load(&p).outside_terminals);
        assert!(s.has(&p.bin()).unwrap());
        set_outside_terminals(&p, &s, false).unwrap();
        assert!(!PathSettings::load(&p).outside_terminals);
        assert_eq!(s.value.read().unwrap().unwrap(), "X");
        // reconcile puts it back only when the setting is on
        s.add(&p.bin()).unwrap();
        reconcile(&p, &s).unwrap();
        assert!(s.has(&p.bin()).unwrap(), "off never takes away an entry at start");
    }
}
