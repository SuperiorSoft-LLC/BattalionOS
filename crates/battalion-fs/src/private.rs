// SPDX-License-Identifier: MPL-2.0
//! FS-PRIVATE-1: the folders under the OS root that no app, paired computer or browser reaches (`fs.private` in `os.json`, paths
//! relative to the root). It is a setting of the whole computer: a person's own `user.json` never changes it, and a list that
//! cannot be read stops file calls instead of opening the folders.
//!
//! A private folder is known by where it REALLY is ([`Hidden::find`]): the place its name leads to, links followed, and its own
//! name on disk. So another spelling (upper case, a short 8.3 name), a link to it or a link on the way to it all end at the same
//! refusal.

use crate::{check_rel, final_path, is_link, open_any, under};
use serde_json::Value;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};

/// `fs.private` when `os.json` does not name it: our own work, and the keys of the local update source.
pub const DEFAULT: &[&str] = &["Dev/work", "Dev/local-repo/keys", "Dev/local-repo/test-keys"];

/// The most folders and links walked to find one private folder (a link that leads to itself ends here).
const MAX_STEPS: usize = 256; // not-a-limit: a loop guard, far above any real path

pub(crate) fn default_list() -> Vec<String> {
    DEFAULT.iter().map(|s| s.to_string()).collect()
}

/// One entry as it is kept: `/` between names, none at the ends, every name one the path rules allow. The root itself is none.
pub fn clean(entry: &str, max_chars: usize) -> Result<String, String> {
    let s = entry.trim().replace('\\', "/");
    let s = s.trim_matches('/');
    if s.is_empty() {
        return Err("the Files folder itself cannot be hidden".into());
    }
    check_rel(s, max_chars).map_err(|e| e.to_string())?;
    Ok(s.to_string())
}

/// The list in `os.json`: the default when the file or the key is missing, an error when it is there and cannot be read (the
/// caller then refuses file calls: the folders to hide are not known).
pub(crate) fn load(os_json: &Path, max_chars: usize) -> Result<Vec<String>, String> {
    let bytes = match std::fs::read(os_json) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(default_list()),
        Err(e) => return Err(format!("os.json cannot be read ({:?})", e.kind())),
    };
    let root: Value = serde_json::from_slice(&bytes).map_err(|_| "os.json is damaged".to_string())?;
    match root.get("fs").and_then(|f| f.get("private")) {
        None => Ok(default_list()),
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| v.as_str().ok_or_else(|| "fs.private in os.json must be a list of folder names".to_string()).and_then(|s| clean(s, max_chars).map_err(|e| format!("fs.private in os.json: '{s}': {e}"))))
            .collect(),
        Some(_) => Err("fs.private in os.json must be a list of folder names".into()),
    }
}

/// Where the private folders really are, looked up for one `Fs`.
#[derive(Debug, Clone, Default)]
pub(crate) struct Hidden {
    /// Each private folder's own name on disk and, when a link is on the way, the place it leads to. `false`: not there (yet).
    folders: Vec<(PathBuf, bool)>,
    /// The links on the way to them: one moved or removed would leave the folder behind it in the open.
    ways: Vec<PathBuf>,
}

impl Hidden {
    pub fn find(root: &Path, entries: &[String]) -> Hidden {
        let mut h = Hidden::default();
        for e in entries {
            let full = e.split('/').fold(root.to_path_buf(), |p, s| p.join(s));
            match open_any(&full).and_then(|f| final_path(&f, &full)) {
                // The usual case: no link on the way, the folder is where its name says.
                Ok(real) if same(&real, &full) => h.folders.push((real, true)),
                Ok(real) => {
                    h.folders.push((real, true));
                    h.walk(root, e);
                }
                Err(_) => h.walk(root, e),
            }
        }
        h
    }

    /// Follow `entry` name by name from `root`, noting its own name on disk and every link on the way.
    fn walk(&mut self, root: &Path, entry: &str) {
        let mut cur = root.to_path_buf();
        let mut todo: VecDeque<OsString> = entry.split('/').map(OsString::from).collect();
        // The plain place always counts, whatever is there now.
        self.folders.push((entry.split('/').fold(root.to_path_buf(), |p, s| p.join(s)), false));
        for _ in 0..MAX_STEPS {
            let Some(name) = todo.pop_front() else { return };
            if name == ".." {
                cur.pop();
                continue;
            }
            let p = cur.join(&name);
            let (Ok(place), Ok(meta)) = (on_disk(&p), std::fs::symlink_metadata(&p)) else {
                // Not there: what would be made under this name is private too.
                self.folders.push((todo.iter().fold(p, |p, s| p.join(s)), false));
                return;
            };
            if todo.is_empty() {
                self.folders.push((place.clone(), true));
            }
            match std::fs::read_link(&p) {
                Ok(target) if is_link(&meta) => {
                    self.ways.push(place);
                    let mut names = VecDeque::new();
                    for c in target.components() {
                        match c {
                            Component::Prefix(_) => cur = PathBuf::from(c.as_os_str()),
                            Component::RootDir => cur.push(c.as_os_str()),
                            Component::CurDir => {}
                            Component::ParentDir | Component::Normal(_) => names.push_back(c.as_os_str().to_os_string()),
                        }
                    }
                    names.append(&mut todo);
                    todo = names;
                }
                _ => cur = place,
            }
        }
    }

    /// Is `real` a private folder or anything in one?
    pub fn covers(&self, real: &Path) -> bool {
        self.folders.iter().any(|(f, _)| under(real, f))
    }

    /// Would moving or removing `place` take a private folder along, or leave one in the open?
    pub fn held_by(&self, place: &Path) -> bool {
        self.folders.iter().any(|(f, there)| *there && under(f, place)) || self.ways.iter().any(|w| under(w, place))
    }
}

fn same(a: &Path, b: &Path) -> bool {
    under(a, b) && under(b, a)
}

/// The place of `p` itself as the disk writes it (a link is NOT followed; a short 8.3 name or another case gives the real name).
#[cfg(windows)]
pub(crate) fn on_disk(p: &Path) -> io::Result<PathBuf> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000; // not-a-limit: a Windows flag
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000; // not-a-limit: a Windows flag
    // No access is asked for (the name only), so a file another program holds open answers too.
    let f = std::fs::OpenOptions::new().access_mode(0).share_mode(7).custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).open(p)?;
    final_path(&f, p)
}

#[cfg(any(target_os = "linux", all(bos_mobile, not(target_os = "ios"))))]
pub(crate) fn on_disk(p: &Path) -> io::Result<PathBuf> {
    opened_itself(p, libc::O_PATH | libc::O_NOFOLLOW)
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) fn on_disk(p: &Path) -> io::Result<PathBuf> {
    opened_itself(p, libc::O_SYMLINK)
}

#[cfg(all(unix, any(target_os = "linux", target_os = "macos", bos_mobile)))]
fn opened_itself(p: &Path, flags: i32) -> io::Result<PathBuf> {
    use std::os::unix::fs::OpenOptionsExt;
    let f = std::fs::OpenOptions::new().read(true).custom_flags(flags).open(p)?;
    final_path(&f, p)
}

/// Anything else (no handle query known): the name as it was given.
#[cfg(not(any(windows, target_os = "linux", bos_mobile, target_os = "macos")))]
pub(crate) fn on_disk(p: &Path) -> io::Result<PathBuf> {
    std::fs::symlink_metadata(p).map(|_| p.to_path_buf())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// A short 8.3 name is the folder it stands for. Looked at only: the system's own `PROGRA~1`, since a disk made today often gives
    /// new folders none.
    #[test]
    fn a_short_name_is_known_by_its_real_name() {
        let drive = PathBuf::from(std::env::var("SystemDrive").unwrap() + "\\");
        let root = final_path(&open_any(&drive).unwrap(), &drive).unwrap();
        let short = root.join("PROGRA~1");
        if !short.exists() {
            eprintln!("SKIPPED a_short_name_is_known_by_its_real_name: no short names on this disk");
            return;
        }
        assert_eq!(on_disk(&short).unwrap(), root.join("Program Files"));
        for named in ["Program Files", "PROGRA~1"] {
            let h = Hidden::find(&root, &[named.to_string()]);
            for p in [root.join("Program Files"), root.join("Program Files").join("x"), on_disk(&short).unwrap()] {
                assert!(h.covers(&p), "{named}: {}", p.display());
            }
            assert!(h.held_by(&on_disk(&short).unwrap()) && !h.covers(&root.join("Windows")));
        }
    }
}
