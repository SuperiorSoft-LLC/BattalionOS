// SPDX-License-Identifier: MPL-2.0
//! REF-WIN32-1: the Windows process-creation flags and the kernel32 calls more than one module declares, in one place.

/// No console window for a console program.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Its own process group: the OS's console signals stay off it.
pub const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
/// Outlives a kill-on-close job the parent runs in (when the job allows breakaway).
pub const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
/// No console at all.
pub const DETACHED_PROCESS: u32 = 0x0000_0008;

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    pub fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut std::ffi::c_void;
    pub fn CloseHandle(h: *mut std::ffi::c_void) -> i32;
    /// UR-2: free bytes on a volume (`usermigrate::free_space`).
    pub fn GetDiskFreeSpaceExW(dir: *const u16, avail: *mut u64, total: *mut u64, free: *mut u64) -> i32;
}
