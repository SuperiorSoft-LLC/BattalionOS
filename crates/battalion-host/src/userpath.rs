// SPDX-License-Identifier: MPL-2.0
//! OS-BIN-1: "Also make these available in outside terminals" (os.json `path.outsideTerminals`, off by default). When on, the
//! OS adds ONE entry, the OS tools folder, to the person's user PATH; turning it off (or uninstalling the OS:
//! `--remove-user-path`, run by the MSI) takes that entry out again. Nothing else of the person's PATH is ever touched.
//!
//! ```text
//! Windows   HKCU\Environment Path (REG_EXPAND_SZ), then WM_SETTINGCHANGE "Environment" so new terminals see it
//! Unix      a marked block in ~/.profile:  # >>> BattalionOS Path >>>  export PATH="<bin>:$PATH"  # <<< BattalionOS Path <<<
//! Android   none: apps reach the tools through the capability only
//! ```
//!
//! Every store is behind [`UserPath`], and the list logic behind [`EnvValue`], so tests run on a fake value and a temp profile:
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

const BEGIN: &str = "# >>> BattalionOS Path >>>";
const END: &str = "# <<< BattalionOS Path <<<";

/// The Unix store: a marked block in a shell profile. Only the block is ever written; the rest of the file is the person's.
pub struct ProfileSnippet {
    pub file: PathBuf,
}

impl ProfileSnippet {
    fn text(&self) -> io::Result<String> {
        match std::fs::read_to_string(&self.file) {
            Ok(t) => Ok(t),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) => Err(e),
        }
    }
    /// The file without our block.
    fn without_block(text: &str) -> String {
        let mut out = String::new();
        let mut inside = false;
        for line in text.lines() {
            if line.trim() == BEGIN {
                inside = true;
                continue;
            }
            if line.trim() == END {
                inside = false;
                continue;
            }
            if !inside {
                out.push_str(line);
                out.push('\n');
            }
        }
        out
    }
}

impl UserPath for ProfileSnippet {
    fn has(&self, dir: &Path) -> io::Result<bool> {
        let t = self.text()?;
        Ok(t.contains(BEGIN) && t.contains(&dir.display().to_string()))
    }
    fn add(&self, dir: &Path) -> io::Result<()> {
        if self.has(dir)? {
            return Ok(());
        }
        let mut t = Self::without_block(&self.text()?);
        if !t.is_empty() && !t.ends_with('\n') {
            t.push('\n');
        }
        let d = dir.display().to_string().replace('"', "\\\"");
        t.push_str(&format!("{BEGIN}\nexport PATH=\"{d}:$PATH\"\n{END}\n"));
        crate::store::write_atomic(&self.file, t.as_bytes())
    }
    fn remove(&self, _dir: &Path) -> io::Result<()> {
        let t = self.text()?;
        if !t.contains(BEGIN) {
            return Ok(());
        }
        crate::store::write_atomic(&self.file, Self::without_block(&t).as_bytes())
    }
    fn describe(&self) -> String {
        self.file.display().to_string()
    }
}

/// The person's real user PATH on this device; `None` where there is none to change (Android).
pub fn system() -> Option<Box<dyn UserPath>> {
    #[cfg(windows)]
    {
        Some(Box::new(PathList { value: registry::UserEnvironment }))
    }
    #[cfg(all(unix, not(target_os = "android")))]
    {
        let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
        Some(Box::new(ProfileSnippet { file: PathBuf::from(home).join(".profile") }))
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
    fn the_profile_block_is_added_once_and_removed_leaving_the_rest() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join(".profile");
        std::fs::write(&f, "alias ll='ls -l'\n").unwrap();
        let s = ProfileSnippet { file: f.clone() };
        s.add(Path::new("/h/bin")).unwrap();
        s.add(Path::new("/h/bin")).unwrap();
        let t = std::fs::read_to_string(&f).unwrap();
        assert_eq!(t.matches(BEGIN).count(), 1);
        assert!(t.contains("export PATH=\"/h/bin:$PATH\"") && t.starts_with("alias ll"));
        s.remove(Path::new("/h/bin")).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "alias ll='ls -l'\n");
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
