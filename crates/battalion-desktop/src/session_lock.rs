// SPDX-License-Identifier: MPL-2.0
//! CM-UI3: lock the key vault when the OS session locks (CLOUD-MANAGER 4.6: "locked on OS lock").
//!
//! Windows: a message-only window on its own thread registers for session notifications (`WTSRegisterSessionNotification`,
//! this session only) and calls the handler on `WM_WTSSESSION_CHANGE` / `WTS_SESSION_LOCK` (Win+L, the screen lock, a switch of
//! user). The handler decides what to do (the host locks the vault when `services.lockOnOsLock` is on). Other systems: nothing is
//! watched yet ([`watch`] answers false); Android locks the vault with the app's own lifecycle when that host gains a vault.

/// The session change that means "the OS session locked" (the pure part, tested without a window).
pub fn is_session_lock(msg: u32, wparam: usize) -> bool {
    msg == WM_WTSSESSION_CHANGE && wparam == WTS_SESSION_LOCK
}

const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
const WTS_SESSION_LOCK: usize = 0x7;

/// Start watching; `on_lock` runs on the watcher's thread each time the session locks. Once per process (a second call is
/// refused). Answers whether the watch is running.
#[cfg(windows)]
pub fn watch(on_lock: impl Fn() + Send + Sync + 'static) -> bool {
    use std::sync::OnceLock;
    static HANDLER: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
    if HANDLER.set(Box::new(on_lock)).is_err() {
        return false;
    }
    let (tx, rx) = std::sync::mpsc::channel::<bool>();
    std::thread::Builder::new()
        .name("bos-session-lock".into())
        .spawn(move || win::run(tx, |msg, wparam| {
            if is_session_lock(msg, wparam) {
                if let Some(h) = HANDLER.get() {
                    h();
                }
            }
        }))
        .is_ok()
        && rx.recv().unwrap_or(false)
}

#[cfg(not(windows))]
pub fn watch(_on_lock: impl Fn() + Send + Sync + 'static) -> bool {
    false
}

#[cfg(windows)]
mod win {
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::RemoteDesktop::{WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION};
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassW, TranslateMessage, HWND_MESSAGE, MSG, WNDCLASSW};

    static ON_MSG: OnceLock<Box<dyn Fn(u32, usize) + Send + Sync>> = OnceLock::new();

    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if let Some(f) = ON_MSG.get() {
            f(msg, wparam);
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    /// The window and its message loop; says on `ready` whether the registration worked, then loops until the process ends.
    pub fn run(ready: std::sync::mpsc::Sender<bool>, on_msg: impl Fn(u32, usize) + Send + Sync + 'static) {
        let _ = ON_MSG.set(Box::new(on_msg));
        let class: Vec<u16> = "BattalionOSSessionLock\0".encode_utf16().collect();
        // SAFETY: plain Win32 calls with valid, NUL-terminated strings that outlive them; the window lives on this thread.
        unsafe {
            let inst = GetModuleHandleW(std::ptr::null());
            let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst, lpszClassName: class.as_ptr(), ..std::mem::zeroed() };
            if RegisterClassW(&wc) == 0 {
                let _ = ready.send(false);
                return;
            }
            let hwnd = CreateWindowExW(0, class.as_ptr(), class.as_ptr(), 0, 0, 0, 0, 0, HWND_MESSAGE, std::ptr::null_mut(), inst, std::ptr::null());
            if hwnd.is_null() || WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) == 0 {
                let _ = ready.send(false);
                return;
            }
            let _ = ready.send(true);
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_session_lock_counts() {
        assert!(is_session_lock(0x02B1, 7));
        // WTS_SESSION_UNLOCK (8), a logon (5), another message with wparam 7.
        assert!(!is_session_lock(0x02B1, 8));
        assert!(!is_session_lock(0x02B1, 5));
        assert!(!is_session_lock(0x0010, 7));
    }

    #[cfg(windows)]
    #[test]
    fn the_watch_registers_on_windows() {
        // A test process has a session; the registration itself is the proof the hook can run here.
        assert!(watch(|| {}));
        assert!(!watch(|| {}), "once per process");
    }
}
