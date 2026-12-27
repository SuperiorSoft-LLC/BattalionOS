// SPDX-License-Identifier: MPL-2.0
//! The OS session locking and unlocking (CM-UI3; SVC-APP-2: told to apps). The host decides what follows: the OS keystore locks
//! when `keystore.lockOnOsLock` is on, and every app hears it (the `session` event at the OS capabilities, `os_session` in its
//! page's frame).
//!
//! Windows: a message-only window on its own thread registers for session notifications (`WTSRegisterSessionNotification`,
//! this session only) and calls the handler on `WM_WTSSESSION_CHANGE` with `WTS_SESSION_LOCK` (Win+L, the screen lock, a switch
//! of user) or `WTS_SESSION_UNLOCK`. Other systems: nothing is watched yet ([`watch`] answers false).

/// What a window message says about the session: `Some(true)` locked, `Some(false)` unlocked, `None` anything else (the pure part,
/// tested without a window).
pub fn session_change(msg: u32, wparam: usize) -> Option<bool> {
    match (msg, wparam) {
        (WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK) => Some(true),
        (WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK) => Some(false),
        _ => None,
    }
}

const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
const WTS_SESSION_LOCK: usize = 0x7;
const WTS_SESSION_UNLOCK: usize = 0x8;

/// Start watching; `on_change(locked)` runs on the watcher's thread each time the session locks (`true`) or unlocks (`false`).
/// Once per process (a second call is refused). Answers whether the watch is running.
#[cfg(windows)]
pub fn watch(on_change: impl Fn(bool) + Send + Sync + 'static) -> bool {
    use std::sync::OnceLock;
    static HANDLER: OnceLock<Box<dyn Fn(bool) + Send + Sync>> = OnceLock::new();
    if HANDLER.set(Box::new(on_change)).is_err() {
        return false;
    }
    let (tx, rx) = std::sync::mpsc::channel::<bool>();
    std::thread::Builder::new()
        .name("bos-session-lock".into())
        .spawn(move || {
            win::run(tx, |msg, wparam| {
                if let (Some(locked), Some(h)) = (session_change(msg, wparam), HANDLER.get()) {
                    h(locked);
                }
            })
        })
        .is_ok()
        && rx.recv().unwrap_or(false)
}

#[cfg(not(windows))]
pub fn watch(_on_change: impl Fn(bool) + Send + Sync + 'static) -> bool {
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
    fn a_lock_and_an_unlock_count_and_nothing_else() {
        assert_eq!(session_change(0x02B1, 7), Some(true));
        assert_eq!(session_change(0x02B1, 8), Some(false));
        // A logon (5), a remote connect (3), another message with wparam 7.
        assert_eq!(session_change(0x02B1, 5), None);
        assert_eq!(session_change(0x02B1, 3), None);
        assert_eq!(session_change(0x0010, 7), None);
    }

    #[cfg(windows)]
    #[test]
    fn the_watch_registers_on_windows() {
        // A test process has a session; the registration itself is the proof the hook can run here.
        assert!(watch(|_| {}));
        assert!(!watch(|_| {}), "once per process");
    }
}
