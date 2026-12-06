// SPDX-License-Identifier: MPL-2.0
//! BOS-P0-1: a start of BattalionOS never leaves the person without a window.
//!
//! Tauri's single-instance plugin ends every second start with exit code 0 as soon as the first instance's named mutex exists,
//! whether or not that instance can still show anything: one whose event loop is stuck, whose window cannot be built again, or
//! that is half way through ending keeps the mutex, and from then on every click on BattalionOS does nothing until the person
//! kills processes or restarts Windows ("I need a complete reinstall"). So a second start now hands over itself, before the
//! single-instance plugin, and checks the answer:
//!
//! 1. No first instance (no mutex): this start is the first; the single-instance plugin takes the mutex as before.
//! 2. Else it sends its command line to the first instance (the single-instance plugin's own message, plus `--bos-handoff <nonce>`) and waits
//!    `launch.handoffTimeoutMs` for the first instance to say, through a named event, that its window is shown AND its page
//!    answered a script (the renderer is alive). A first instance that is alive but building its window again says "busy"
//!    first, which adds `launch.handoffRebuildMs`.
//! 3. No answer: the first instance is stale. Its tree (every process of THIS program file, and what they started) is ended,
//!    never by image name: another install or a developer build of BattalionOS in another folder is not touched. Then this
//!    start goes on as the first instance. A mutex held by a program in another folder is reported in a message, not killed.
//!
//! The nonce, the event names and the decision are pure and tested; the Windows calls are below them.

use std::time::Duration;

/// The argument a hand-off adds to the command line it sends.
pub const HANDOFF_ARG: &str = "--bos-handoff";

/// What the first instance tells a waiting second start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// Alive: its event loop ran the hand-off (it may still be building its window).
    Busy,
    /// Its window is shown and its page answered.
    Ack,
}

/// How a start goes on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The first instance (nothing ran, or the guard is off): start normally.
    Primary,
    /// The first instance showed a working window: end this start (exit 0).
    HandedOff,
    /// The first instance did not answer and its tree was ended: start normally.
    TookOver { killed: Vec<u32> },
    /// The first instance did not answer and could not be ended (another program file holds the lock, or it did not go).
    Refused(String),
}

/// A nonce is 8 to 64 ASCII letters and digits (it goes into a kernel object name).
pub fn valid_nonce(n: &str) -> bool {
    (8..=64).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// The nonce of `--bos-handoff <nonce>` in a command line, if valid.
pub fn handoff_nonce(args: &[String]) -> Option<String> {
    let i = args.iter().position(|a| a == HANDOFF_ARG)?;
    args.get(i + 1).filter(|n| valid_nonce(n)).cloned()
}

/// The named event of a hand-off (per Windows session: `Local\`). `identifier` is the app identifier (Tauri's), which is
/// also what the single-instance plugin's mutex is named after.
pub fn event_name(identifier: &str, nonce: &str, s: Signal) -> String {
    let kind = match s {
        Signal::Busy => "busy",
        Signal::Ack => "ack",
    };
    format!("Local\\{identifier}-handoff-{nonce}-{kind}")
}

/// SVC-APP-2 (gap 1): the id the single-instance lock and the hand-off go by. The default home keeps the identifier itself (an
/// installed BattalionOS is unchanged); any other home (`BATTALION_HOME`: a sandbox, a test instance, a second folder) adds
/// `.h<8 hex>` of its folder, so two homes of the same build never hand over to, or take over, each other. The hash is FNV-1a of
/// the folder (case and slashes folded on Windows), stable across runs and builds.
pub fn instance_id(identifier: &str, home: &std::path::Path, default_home: Option<&std::path::Path>) -> String {
    let norm = |p: &std::path::Path| {
        let s = p.to_string_lossy().replace('\\', "/");
        let s = s.trim_end_matches('/').to_string();
        if cfg!(windows) {
            s.to_lowercase()
        } else {
            s
        }
    };
    let h = norm(home);
    if default_home.is_some_and(|d| norm(d) == h) {
        return identifier.to_string();
    }
    let mut x: u64 = 0xcbf2_9ce4_8422_2325;
    for b in h.bytes() {
        x ^= b as u64;
        x = x.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{identifier}.h{:08x}", (x >> 32) as u32 ^ x as u32)
}

/// The single-instance plugin's names (tauri-plugin-single-instance 2.x on Windows, without its `semver` feature).
pub fn mutex_name(identifier: &str) -> String {
    format!("{identifier}-sim")
}
pub fn window_class(identifier: &str) -> String {
    format!("{identifier}-sic")
}
pub fn window_title(identifier: &str) -> String {
    format!("{identifier}-siw")
}

/// What the wait for an answer saw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Waited {
    pub acked: bool,
    pub busy: bool,
}

/// How long to wait: the hand-off time, plus the rebuild time once the first instance said it is busy.
pub fn deadline(timeout_ms: u64, rebuild_ms: u64, busy: bool) -> Duration {
    Duration::from_millis(timeout_ms + if busy { rebuild_ms } else { 0 })
}

/// BOS-P0-2: does the first instance tell a waiting start "busy" (which adds `handoffRebuildMs` to its wait)? Only when the
/// desktop window does not exist and must be built first. Saying it for every hand-off made a start beside an instance whose
/// window could not be shown wait the full 25 s before it took over.
pub fn busy_on_handoff(window_exists: bool) -> bool {
    !window_exists
}

/// The payload of the single-instance plugin's WM_COPYDATA (its NUL format, `dwData` 1543): the cwd, then every argument, NUL-separated.
pub fn copydata_payload(cwd: &str, args: &[String]) -> Vec<u8> {
    let mut s = cwd.to_string();
    for a in args {
        s.push('\0');
        s.push_str(a);
    }
    s.into_bytes()
}

/// The single-instance plugin's NUL payload id.
pub const COPYDATA_NUL: usize = 1543;

#[cfg(windows)]
mod win {
    use super::*;
    use battalion_host::{oslog, process};
    use std::path::Path;
    use std::time::Instant;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, WAIT_OBJECT_0};
    use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows_sys::Win32::System::Threading::{CreateEventW, OpenEventW, OpenMutexW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE, SYNCHRONIZATION_SYNCHRONIZE};
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowThreadProcessId, MessageBoxW, SendMessageTimeoutW, MB_ICONWARNING, MB_OK, SMTO_ABORTIFHUNG, WM_COPYDATA};

    pub(super) fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// The first instance's mutex exists.
    pub fn first_instance_runs(identifier: &str) -> bool {
        let name = wide(&mutex_name(identifier));
        let h = unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr()) };
        if h.is_null() {
            return false;
        }
        unsafe { CloseHandle(h) };
        true
    }

    /// A manual-reset event this start waits on; `None` when it cannot be made (or already exists: a nonce clash).
    struct Event(HANDLE);
    impl Event {
        fn create(name: &str) -> Option<Event> {
            let w = wide(name);
            let h = unsafe { CreateEventW(std::ptr::null(), 1, 0, w.as_ptr()) };
            if h.is_null() || unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
                if !h.is_null() {
                    unsafe { CloseHandle(h) };
                }
                return None;
            }
            Some(Event(h))
        }
        fn is_set(&self) -> bool {
            unsafe { WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0 }
        }
    }
    impl Drop for Event {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    /// The first instance's side: tell the waiting second start `s`. Nothing when nobody waits (the event is gone).
    pub fn signal(identifier: &str, nonce: &str, s: Signal) -> bool {
        if !valid_nonce(nonce) {
            return false;
        }
        let w = wide(&event_name(identifier, nonce, s));
        let h = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, w.as_ptr()) };
        if h.is_null() {
            return false;
        }
        let ok = unsafe { SetEvent(h) } != 0;
        unsafe { CloseHandle(h) };
        ok
    }

    fn find_event_window(identifier: &str) -> windows_sys::Win32::Foundation::HWND {
        let (class, title) = (wide(&window_class(identifier)), wide(&window_title(identifier)));
        for _ in 0..40 {
            let h = unsafe { FindWindowW(class.as_ptr(), title.as_ptr()) };
            if !h.is_null() {
                return h;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        std::ptr::null_mut()
    }

    /// Hand over to the first instance, or take over from a stale one. `exe` is this program file; `args` the full command
    /// line (program first), as the single-instance plugin would send it.
    pub fn guard(identifier: &str, s: &battalion_host::boot::LaunchSettings, exe: &Path, args: &[String]) -> Outcome {
        if s.handoff_timeout_ms == 0 || !first_instance_runs(identifier) {
            return Outcome::Primary;
        }
        let Ok(nonce) = process::random_token() else {
            oslog::line("start: another BattalionOS runs; no OS random source for the hand-off nonce, leaving it to the single-instance plugin");
            return Outcome::Primary;
        };
        let (Some(ack), Some(busy)) = (Event::create(&event_name(identifier, &nonce, Signal::Ack)), Event::create(&event_name(identifier, &nonce, Signal::Busy))) else {
            oslog::line("start: another BattalionOS runs; could not make the hand-off events, leaving it to the single-instance plugin");
            return Outcome::Primary;
        };
        let t0 = Instant::now();
        let hwnd = find_event_window(identifier);
        let owner = if hwnd.is_null() {
            None
        } else {
            let mut pid = 0u32;
            unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
            (pid != 0).then_some(pid)
        };
        oslog::line(format!("start: BattalionOS already runs (pid {}); handing this start over and waiting for its window", owner.map_or("unknown".into(), |p| p.to_string())));
        if !hwnd.is_null() {
            // Windows gives the foreground right to this new start; hand it on so the first instance may come to the front.
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(owner.unwrap_or(windows_sys::Win32::UI::WindowsAndMessaging::ASFW_ANY)) };
            let mut line: Vec<String> = args.to_vec();
            line.push(HANDOFF_ARG.into());
            line.push(nonce.clone());
            let cwd = std::env::current_dir().unwrap_or_default().to_string_lossy().into_owned();
            let bytes = copydata_payload(&cwd, &line);
            let cds = COPYDATASTRUCT { dwData: COPYDATA_NUL, cbData: bytes.len() as u32, lpData: bytes.as_ptr() as *mut _ };
            let sent = unsafe { SendMessageTimeoutW(hwnd, WM_COPYDATA, 0, &cds as *const _ as isize, SMTO_ABORTIFHUNG, s.handoff_timeout_ms.min(u32::MAX as u64) as u32, std::ptr::null_mut()) };
            if sent == 0 {
                oslog::line("start: the running BattalionOS did not take the hand-off (its window does not answer)");
            }
        } else {
            oslog::line("start: the running BattalionOS has no hand-off window (it is starting, stuck, or ending)");
        }
        let mut was_busy = false;
        loop {
            if ack.is_set() {
                oslog::line(format!("start: handed over in {} ms; the running BattalionOS shows its window", t0.elapsed().as_millis()));
                return Outcome::HandedOff;
            }
            if !was_busy && busy.is_set() {
                was_busy = true;
            }
            if t0.elapsed() >= deadline(s.handoff_timeout_ms, s.handoff_rebuild_ms, was_busy) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        oslog::line(format!("start: no working window after {} ms (alive: {was_busy}); ending the stale BattalionOS", t0.elapsed().as_millis()));
        take_over(identifier, s, exe, owner)
    }

    fn take_over(identifier: &str, s: &battalion_host::boot::LaunchSettings, exe: &Path, owner: Option<u32>) -> Outcome {
        let me = std::process::id();
        // The owner of the hand-off window runs another program file: not ours to end.
        if let Some(p) = owner {
            match process::exe_of(p) {
                Some(other) if !process::same_exe(&other, exe) => {
                    return Outcome::Refused(format!("BattalionOS from {} is running and does not answer. It is another copy of BattalionOS, so it was not closed. End it in Task Manager (or restart Windows), then open BattalionOS again.", other.display()));
                }
                _ => {}
            }
        }
        let killed: Vec<u32> = process::tree_of_exe(&process::processes(), exe).into_iter().filter(|p| *p != me).collect();
        for &pid in &killed {
            if let Some(start) = process::start_token_of(pid) {
                process::kill_tree(&process::ProcId { pid, start });
            }
        }
        let end = Instant::now() + Duration::from_millis(s.takeover_wait_ms);
        while first_instance_runs(identifier) {
            if Instant::now() >= end {
                return Outcome::Refused(format!("BattalionOS is still running after it was asked to close (processes {killed:?}). Restart Windows, then open BattalionOS again."));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        oslog::line(format!("start: ended the stale BattalionOS tree {killed:?}; starting fresh"));
        Outcome::TookOver { killed }
    }

    /// Tell the person why this start ends without a window (only when it could not take over).
    pub fn refuse_box(text: &str) {
        let (t, c) = (wide(text), wide("BattalionOS"));
        unsafe { MessageBoxW(std::ptr::null_mut(), t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONWARNING) };
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_signal_reaches_the_waiting_start_and_nothing_else() {
            let id = format!("org.battalionos.test.{}", std::process::id());
            let nonce = "abcDEF123456";
            assert!(!signal(&id, nonce, Signal::Ack), "nobody waits: nothing to set");
            let ack = Event::create(&event_name(&id, nonce, Signal::Ack)).unwrap();
            let busy = Event::create(&event_name(&id, nonce, Signal::Busy)).unwrap();
            assert!(Event::create(&event_name(&id, nonce, Signal::Ack)).is_none(), "a nonce clash is refused");
            assert!(!ack.is_set() && !busy.is_set());
            assert!(signal(&id, nonce, Signal::Busy));
            assert!(busy.is_set() && !ack.is_set());
            assert!(signal(&id, nonce, Signal::Ack));
            assert!(ack.is_set());
            assert!(!signal(&id, "bad nonce!", Signal::Ack));
        }

        #[test]
        fn no_first_instance_means_this_start_is_the_first() {
            let id = format!("org.battalionos.test.none.{}", std::process::id());
            assert!(!first_instance_runs(&id));
            let s = battalion_host::boot::LaunchSettings::default();
            assert_eq!(guard(&id, &s, &std::env::current_exe().unwrap(), &[]), Outcome::Primary);
        }
    }
}

#[cfg(windows)]
pub use win::{first_instance_runs, guard, refuse_box, signal};

/// Not Windows: the single-instance plugin's own behaviour (no hand-off check yet).
#[cfg(not(windows))]
pub fn guard(_identifier: &str, _s: &battalion_host::boot::LaunchSettings, _exe: &std::path::Path, _args: &[String]) -> Outcome {
    Outcome::Primary
}
#[cfg(not(windows))]
pub fn signal(_identifier: &str, _nonce: &str, _s: Signal) -> bool {
    false
}
#[cfg(not(windows))]
pub fn refuse_box(text: &str) {
    eprintln!("{text}");
}

/// The first instance's side, GUI: once the desktop window is shown, ask its page to run a script; when the answer comes back
/// the renderer is alive and the waiting start is told `Ack`. No answer within `probe_ms`: the window is destroyed and built
/// again once (a dead or blank page), then asked again.
#[cfg(all(feature = "gui", windows))]
pub fn ack_when_alive(app: &tauri::AppHandle, identifier: String, nonce: String, probe_ms: u64, retry: bool) {
    use tauri::Manager;
    let Some(w) = app.get_webview_window(crate::access::MAIN) else { return };
    if !w.is_visible().unwrap_or(false) {
        // BOS-P0-2: not visible after show is unhealthy at once: build the window again now (no "busy": the waiting start keeps
        // its `handoffTimeoutMs` budget and takes over if this does not answer in time).
        if !retry {
            battalion_host::oslog::line("hand-off: the desktop window is still not visible after it was built again");
            return;
        }
        battalion_host::oslog::line("hand-off: the desktop window is not visible after show; building it again");
        let app = app.clone();
        std::thread::spawn(move || {
            crate::front::run_in_background(&app);
            crate::front::ensure_main(&app, move |a| {
                crate::front::show_main_now(a);
                ack_when_alive(a, identifier, nonce, probe_ms, false);
            });
        });
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let probe = w.with_webview(move |wv| {
        let tx2 = tx.clone();
        // SAFETY: COM calls on the webview's own (main) thread, where `with_webview` runs us; the handler runs there too.
        let r = unsafe {
            use windows_core::PCWSTR;
            let js: Vec<u16> = "1".encode_utf16().chain(std::iter::once(0)).collect();
            let handler = webview2_com::ExecuteScriptCompletedHandler::create(Box::new(move |hr, _result| {
                if hr.is_ok() {
                    let _ = tx2.send(());
                }
                Ok(())
            }));
            wv.controller().CoreWebView2().and_then(|c| c.ExecuteScript(PCWSTR::from_raw(js.as_ptr()), &handler))
        };
        if let Err(e) = r {
            battalion_host::oslog::line(format!("hand-off: the page probe could not be sent: {e}"));
        }
    });
    let app = app.clone();
    std::thread::spawn(move || {
        if probe.is_ok() && rx.recv_timeout(Duration::from_millis(probe_ms)).is_ok() {
            signal(&identifier, &nonce, Signal::Ack);
            return;
        }
        if !retry {
            battalion_host::oslog::line("hand-off: the desktop page still does not answer after it was built again");
            return;
        }
        battalion_host::oslog::line(format!("hand-off: the desktop page did not answer within {probe_ms} ms; building the window again"));
        signal(&identifier, &nonce, Signal::Busy);
        crate::front::run_in_background(&app);
        crate::front::ensure_main(&app, move |a| {
            crate::front::show_main_now(a);
            ack_when_alive(a, identifier, nonce, probe_ms, false);
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn the_nonce_is_read_only_when_valid() {
        assert_eq!(handoff_nonce(&s(&["x.exe", "--open", "a", HANDOFF_ARG, "Abc12345"])), Some("Abc12345".into()));
        for bad in ["short", "has space 1234", "../../x12345", "\\\\evil12345", &"a".repeat(65)] {
            assert_eq!(handoff_nonce(&s(&["x.exe", HANDOFF_ARG, bad])), None, "{bad}");
        }
        assert_eq!(handoff_nonce(&s(&["x.exe", HANDOFF_ARG])), None);
        assert_eq!(handoff_nonce(&s(&["x.exe"])), None);
    }

    #[test]
    fn the_hand_off_does_not_disturb_open() {
        // `--open <id>` of the same line still wins (BOS-19): the hand-off argument comes after it.
        assert_eq!(crate::launch::open_request(&s(&["--open", "demo-app", HANDOFF_ARG, "Abc12345"])), Some("demo-app".into()));
    }

    #[test]
    fn names_match_the_single_instance_lock_and_stay_per_session() {
        assert_eq!(mutex_name("org.battalionos.desktop"), "org.battalionos.desktop-sim");
        assert_eq!(window_class("org.battalionos.desktop"), "org.battalionos.desktop-sic");
        assert_eq!(window_title("org.battalionos.desktop"), "org.battalionos.desktop-siw");
        assert_eq!(event_name("org.battalionos.desktop", "Abc12345", Signal::Ack), "Local\\org.battalionos.desktop-handoff-Abc12345-ack");
    }

    #[test]
    fn the_instance_is_keyed_by_the_home_folder_too() {
        use std::path::Path;
        let def = Path::new("C:\\Users\\user\\AppData\\Local\\SuperiorSoft\\BattalionOS");
        assert_eq!(instance_id("org.battalionos.desktop", def, Some(def)), "org.battalionos.desktop", "the default home keeps the identifier");
        let sand = instance_id("org.battalionos.desktop", Path::new("D:\\sandbox\\os"), Some(def));
        assert!(sand.starts_with("org.battalionos.desktop.h") && sand.len() == "org.battalionos.desktop.h".len() + 8, "{sand}");
        assert_eq!(sand, instance_id("org.battalionos.desktop", Path::new("D:\\sandbox\\os\\"), Some(def)), "a trailing slash is the same folder");
        assert_ne!(sand, instance_id("org.battalionos.desktop", Path::new("D:\\sandbox2\\os"), Some(def)), "two homes, two instances");
        assert_eq!(instance_id("x.y", Path::new("D:\\h"), None), instance_id("x.y", Path::new("D:\\h"), None), "stable");
        if cfg!(windows) {
            assert_eq!(sand, instance_id("org.battalionos.desktop", Path::new("d:/SANDBOX/os"), Some(def)), "case and slashes fold on Windows");
            assert_eq!(instance_id("org.battalionos.desktop", Path::new("c:/users/user/appdata/local/superiorsoft/battalionos/"), Some(def)), "org.battalionos.desktop");
        }
    }

    #[test]
    fn busy_is_said_only_when_the_window_must_be_built() {
        assert!(busy_on_handoff(false), "destroyed by Run OS in background: building it takes longer");
        assert!(!busy_on_handoff(true), "an existing window answers within the hand-off time or is taken over (BOS-P0-2)");
    }

    #[test]
    fn busy_extends_the_wait_and_the_payload_is_the_single_instance_one() {
        assert_eq!(deadline(5_000, 20_000, false), Duration::from_millis(5_000));
        assert_eq!(deadline(5_000, 20_000, true), Duration::from_millis(25_000));
        assert_eq!(copydata_payload("C:\\w", &s(&["a.exe", "--open", "x"])), b"C:\\w\0a.exe\0--open\0x".to_vec());
    }
}
