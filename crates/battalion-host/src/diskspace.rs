// SPDX-License-Identifier: MPL-2.0
//! UNIFY-5: the size of the volume that holds a folder, one call for every system (`GetDiskFreeSpaceExW` on Windows, `statvfs`
//! on unix). The UR-2 free-space check and the telemetry probes both read it.

use std::path::Path;

/// Bytes of a volume as this process sees it: the total, and what is free for it (a quota counts).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskSpace {
    pub total: u64,
    pub free: u64,
}

/// The volume of `dir`; `None` when the system cannot say (the folder is gone, or the platform has no call).
pub fn disk_space(dir: &Path) -> Option<DiskSpace> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
        // SAFETY: a NUL-terminated wide string and three valid out pointers.
        let ok = unsafe { crate::win32::GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) };
        (ok != 0).then_some(DiskSpace { total, free: avail })
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
        // SAFETY: a NUL-terminated path and a zeroed out struct that statvfs fills.
        let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
            return None;
        }
        let frag = s.f_frsize as u64;
        Some(DiskSpace { total: (s.f_blocks as u64).saturating_mul(frag), free: (s.f_bavail as u64).saturating_mul(frag) })
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = dir;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_temp_folder_has_a_volume_with_free_bytes() {
        let dir = crate::test_dir::TestDir::new("bos-diskspace");
        let d = disk_space(&dir).expect("the temp dir has a volume");
        assert!(d.total > 0 && d.free <= d.total);
    }

    #[test]
    fn a_missing_folder_has_no_answer() {
        assert_eq!(disk_space(Path::new("/no/such/folder/for/unify5-xyz")), None);
    }
}
