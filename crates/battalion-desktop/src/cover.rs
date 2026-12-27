// SPDX-License-Identifier: MPL-2.0
//! FAR-LOCK-1: what a lock does to BattalionOS's own windows. While the session is locked every one of them is hidden, on every
//! screen: the desktop (with a paired computer's desktop in it, opened through the link or at that computer's own address), each app's
//! window, the popped-out ones, the terminals, the file dialogs, and what a page opened in a window of its own. Hidden, a window shows
//! nothing, takes no click, and has no title or picture on the taskbar. What runs in it goes on.
//!
//! The cover does not depend on the sign-in window (`commands::open_login_window`), which is an ordinary one: that may be moved,
//! minimized or fail to open, and nothing comes into view. It is made out of view, marked ([`mark_sign_in`]) and only then shown, so
//! the cover never takes it for a stray; and when a locked OS has none in view for [`SIGN_IN_GONE_MS`], it is brought up again
//! ([`SignInWatch`], SIGNIN-COVER-1): a person is never left with nothing. The PC's screen and other programs' windows are left alone.
//!
//! - **While covered** a window that would open or come forward is remembered instead ([`Model::want`]), and a look every [`SWEEP_MS`]
//!   hides one that got into view some other way.
//! - **The same person's unlock** brings back what was in view.
//! - **Another person's sign-in** (LOCK-PERSON-1) leaves the windows of the person before as the lock does: hidden, with what runs in
//!   them going on, until they sign in again. A window says whose it is by its label (`access::person_label`), so one that is made, or
//!   wants to come forward, while its person is away waits too. The new person gets a desktop window of their own.

use crate::access::{person_of_label, LOGIN, MAIN};

/// How often a locked OS looks for a window of its own in view.
pub const SWEEP_MS: u64 = 250;

/// What the cover keeps in mind. Pure: the windows are named by their labels.
pub struct Model {
    on: bool,
    /// Who is at the screen (while locked: who was). Empty before the first lock or sign-in: everything there is one person's.
    here: String,
    /// The OS started locked: nobody was there yet.
    start: bool,
    /// The windows to show once their person is there and the session is unlocked.
    back: Vec<String>,
}

/// What comes into view when the lock ends.
#[derive(Debug, PartialEq, Eq)]
pub struct Reveal {
    /// Another person signed in than the one who was there at the lock.
    pub switched: bool,
    /// The windows of who signed in to show, the desktop first (the others are shown over it).
    pub back: Vec<String>,
    /// A desktop window made at the start for someone who did not sign in: nobody's work is in it, so it goes.
    pub unused: Option<String>,
}

fn is_main(label: &str) -> bool {
    person_of_label(label).is_some_and(|(base, _)| base == MAIN)
}

/// Is window `label` person `uid`'s?
pub fn is_of(label: &str, uid: &str) -> bool {
    person_of_label(label).is_some_and(|(_, who)| who.as_str() == uid)
}

impl Model {
    pub const fn new() -> Model {
        Model { on: false, here: String::new(), start: false, back: Vec::new() }
    }
    pub fn on(&self) -> bool {
        self.on
    }
    /// Locked while `uid` is signed in (`start`: at the start of the OS, before anyone was). False when it was covered already (the
    /// person stays the first one).
    pub fn begin(&mut self, uid: &str, start: bool) -> bool {
        if self.on {
            return false;
        }
        self.on = true;
        self.here = uid.to_string();
        self.start = start;
        true
    }
    /// Window `label` is someone's who is not at the screen.
    pub fn away(&self, label: &str) -> bool {
        label != LOGIN && !self.here.is_empty() && !is_of(label, &self.here)
    }
    /// Must window `label` be out of view now: the session is locked, or its person is away? The sign-in window never.
    pub fn hidden(&self, label: &str) -> bool {
        label != LOGIN && (self.on || self.away(label))
    }
    /// Window `label` wants to be in view. True: it must not be shown, and is remembered.
    pub fn want(&mut self, label: &str) -> bool {
        if !self.hidden(label) {
            return false;
        }
        if !self.back.iter().any(|l| l == label) {
            self.back.push(label.to_string());
        }
        true
    }
    /// `uid` signed in, with a lock before it or not. None when nothing changes: no lock, and they were here already. The windows of
    /// the others stay remembered.
    pub fn end(&mut self, uid: &str) -> Option<Reveal> {
        if !self.on && self.here == uid {
            return None;
        }
        self.on = false;
        let before = std::mem::replace(&mut self.here, uid.to_string());
        let switched = before != uid;
        let (mut back, mut rest): (Vec<String>, Vec<String>) = std::mem::take(&mut self.back).into_iter().partition(|l| is_of(l, uid));
        // REVIEW-NEXT-1 A6: their desktop always: it may have been closed to the tray, and the sign-in goes now.
        back.retain(|l| !is_main(l));
        back.insert(0, crate::access::person_label(MAIN, uid));
        let unused = (switched && self.start).then(|| crate::access::person_label(MAIN, &before));
        rest.retain(|l| Some(l) != unused.as_ref());
        self.back = rest;
        Some(Reveal { switched, back, unused })
    }
    /// Person `uid` is gone from this host: nothing of theirs comes back.
    pub fn forget(&mut self, uid: &str) {
        self.back.retain(|l| !is_of(l, uid));
    }
}

impl Default for Model {
    fn default() -> Model {
        Model::new()
    }
}

/// SIGNIN-COVER-1: is window `h`, a titled one of this OS in view, one the window layer does not know? `known`: the windows the layer
/// listed; `sign_in`: the sign-in window's handle, marked before it was first shown.
pub fn is_stray(h: isize, known: &[isize], sign_in: Option<isize>) -> bool {
    Some(h) != sign_in && !known.contains(&h)
}

/// SIGNIN-COVER-1: how long a locked OS may be without a sign-in window in view before it is brought up again.
pub const SIGN_IN_GONE_MS: u64 = 1000;

/// SIGNIN-COVER-1: watches that a locked OS has a sign-in window in view, whatever took it away. Pure: told the time.
#[derive(Default)]
pub struct SignInWatch {
    gone_at: Option<u64>,
}

impl SignInWatch {
    /// One look at `now_ms`. True: bring the sign-in up now. `being_made`: it is being built this moment.
    pub fn look(&mut self, now_ms: u64, locked: bool, in_view: bool, being_made: bool) -> bool {
        if !locked || in_view || being_made {
            self.gone_at = None;
            return false;
        }
        let since = *self.gone_at.get_or_insert(now_ms);
        if now_ms.saturating_sub(since) < SIGN_IN_GONE_MS {
            return false;
        }
        self.gone_at = Some(now_ms);
        true
    }
}

#[cfg(all(feature = "gui", not(bos_mobile)))]
pub use screen::*;

/// A phone has one window, and its sign-in page fills it.
#[cfg(all(feature = "gui", bos_mobile))]
mod screen {
    pub fn covered() -> bool {
        false
    }
    pub fn want(_label: &str) -> bool {
        false
    }
    pub fn hidden(_label: &str) -> bool {
        false
    }
    pub fn cover(_app: &tauri::AppHandle, _uid: &str, _start: bool) -> bool {
        false
    }
    pub fn uncover(_app: &tauri::AppHandle, _uid: &str) {}
}
#[cfg(all(feature = "gui", bos_mobile))]
pub use screen::*;

#[cfg(all(feature = "gui", not(bos_mobile)))]
mod screen {
    use super::{is_of, Model, Reveal, SignInWatch, SWEEP_MS};
    use crate::access::{person_label, LOGIN, MAIN};
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::{Mutex, MutexGuard};
    use std::time::{Duration, Instant};
    use tauri::{AppHandle, Manager, WebviewWindow};

    static MODEL: Mutex<Model> = Mutex::new(Model::new());
    type Later = Box<dyn FnOnce() + Send>;
    /// What waits until a window may be in view again: the window's label and the step.
    static LATER: Mutex<Vec<(String, Later)>> = Mutex::new(Vec::new());
    /// One hides or shows at a time. Never taken on the event loop's thread once the windows run: what it does waits for that thread.
    static TURN: Mutex<()> = Mutex::new(());
    static LOOKING: AtomicBool = AtomicBool::new(false);
    /// How long a window that was being built at the unlock is waited for.
    const WINDOW_WAIT_MS: u64 = 5000;
    const WINDOW_POLL_MS: u64 = 50;
    /// The sign-in window's handle (0: none).
    static SIGN_IN: AtomicIsize = AtomicIsize::new(0);
    /// Held while a sign-in window is looked for, made and shown.
    static OPENING: Mutex<()> = Mutex::new(());
    static EVENT_LOOP: std::sync::OnceLock<std::thread::ThreadId> = std::sync::OnceLock::new();
    /// What was last said about a sign-in that would not open (said once, not at every try).
    static SAID: Mutex<String> = Mutex::new(String::new());

    fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn covered() -> bool {
        lock(&MODEL).on()
    }

    /// Ask before showing window `label`: true = the session is locked or its person is away; it comes into view after that and not now.
    pub fn want(label: &str) -> bool {
        lock(&MODEL).want(label)
    }

    /// [`want`] without remembering the window: may it not be in view now?
    pub fn hidden(label: &str) -> bool {
        lock(&MODEL).hidden(label)
    }

    /// Do `f` once window `label` may be in view (its new state would bring it there now).
    pub fn later(label: &str, f: impl FnOnce() + Send + 'static) {
        lock(&LATER).push((label.to_string(), Box::new(f)));
        // The unlock came in between.
        if !hidden(label) {
            run_later();
        }
    }

    fn run_later() {
        let (now, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut *lock(&LATER)).into_iter().partition(|(l, _)| !hidden(l));
        lock(&LATER).extend(rest);
        for (_, f) in now {
            f();
        }
    }

    /// The session of `uid` is locked (`start`: the OS starts locked): hide every window of this OS but the sign-in. False: it was covered
    /// already.
    pub fn cover(app: &AppHandle, uid: &str, start: bool) -> bool {
        let first = lock(&MODEL).begin(uid, start);
        sweep(app);
        if !first {
            return false;
        }
        // The tray names no app while locked.
        crate::front::refresh_tray_apps(app);
        look(app);
        true
    }

    /// Look for windows that got into view some other way, for as long as there are any that may not.
    fn look(app: &AppHandle) {
        if LOOKING.swap(true, Ordering::SeqCst) {
            return;
        }
        let app = app.clone();
        std::thread::spawn(move || {
            let someone_waits = || covered() || app.webview_windows().keys().any(|l| hidden(l));
            let (began, mut watch) = (Instant::now(), SignInWatch::default());
            loop {
                std::thread::sleep(Duration::from_millis(SWEEP_MS));
                if someone_waits() {
                    sweep(&app);
                    // Only a locked OS needs a sign-in; the look also goes on for the windows of someone who is away.
                    if !covered() {
                        watch = SignInWatch::default();
                    } else if watch.look(began.elapsed().as_millis() as u64, true, sign_in_in_view(&app), one_sign_in(false).is_none()) {
                        battalion_host::oslog::line("login: no sign-in window was in view; bringing it up");
                        bring_sign_in(&app);
                    }
                    continue;
                }
                LOOKING.store(false, Ordering::SeqCst);
                // One came in between: go on, unless another look has begun.
                if !someone_waits() || LOOKING.swap(true, Ordering::SeqCst) {
                    return;
                }
            }
        });
    }

    /// The thread that calls this runs the event loop (setup, once).
    pub fn this_is_the_event_loop() {
        let _ = EVENT_LOOP.set(std::thread::current().id());
    }

    /// REVIEW-NEXT-1 A8: one sign-in window is made at a time (the start, Win+L, the tray and the watch each ask on a thread of their own).
    /// None: another one makes it now. `wait` for that one first; never on the event loop's thread, which the making needs.
    pub fn one_sign_in(wait: bool) -> Option<MutexGuard<'static, ()>> {
        if wait && EVENT_LOOP.get() != Some(&std::thread::current().id()) {
            return Some(lock(&OPENING));
        }
        match OPENING.try_lock() {
            Ok(g) => Some(g),
            Err(std::sync::TryLockError::Poisoned(p)) => Some(p.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    /// The sign-in window `w` was made and has not been in view yet: from here on the cover knows it. The window layer lists a window
    /// only after it is in view, so the list alone cannot tell it from a stray.
    pub fn mark_sign_in(w: &WebviewWindow) {
        #[cfg(windows)]
        if let Ok(h) = w.hwnd() {
            let h = h.0 as isize;
            SIGN_IN.store(h, Ordering::SeqCst);
            // Windows may give the number to another window later.
            w.on_window_event(move |e| {
                if matches!(e, tauri::WindowEvent::Destroyed) {
                    let _ = SIGN_IN.compare_exchange(h, 0, Ordering::SeqCst, Ordering::SeqCst);
                }
            });
        }
        #[cfg(not(windows))]
        let _ = w;
    }

    #[cfg(windows)]
    fn marked() -> Option<isize> {
        Some(SIGN_IN.load(Ordering::SeqCst)).filter(|h| *h != 0)
    }

    /// Is there a sign-in window in view (a minimized one is: it is on the taskbar)? Asked of Windows, not of the window layer's flag.
    pub fn sign_in_in_view(app: &AppHandle) -> bool {
        #[cfg(windows)]
        {
            // SAFETY: a call on a window handle; one that is gone answers 0.
            app.get_webview_window(LOGIN).is_some() && marked().is_some_and(|h| unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(h as _) } != 0)
        }
        #[cfg(not(windows))]
        app.get_webview_window(LOGIN).is_some_and(|w| w.is_visible().unwrap_or(false))
    }

    /// Show `w`, also when it was hidden behind the window layer's back: its show() does nothing while its own flag says "in view".
    pub fn show_for_certain(w: &WebviewWindow) {
        let _ = w.show();
        if !w.is_visible().unwrap_or(true) {
            let _ = w.hide();
            let _ = w.show();
        }
    }

    /// Open the sign-in, or bring it into view, on a thread of its own (a window built there can block).
    fn bring_sign_in(app: &AppHandle) {
        let app = app.clone();
        std::thread::spawn(move || {
            let said = crate::commands::open_login_window(&app, true).err().unwrap_or_default();
            let mut last = lock(&SAID);
            if !said.is_empty() && *last != said {
                battalion_host::oslog::line(format!("login: the login window could not open: {said}"));
            }
            *last = said;
        });
    }

    /// Take the sign-in window away and make a new one (one whose page does not answer, or that does not come into view).
    pub fn make_sign_in_again(app: &AppHandle) -> Result<(), String> {
        if let Some(w) = app.get_webview_window(LOGIN) {
            let _ = w.destroy();
            if wait_for(|| app.get_webview_window(LOGIN).is_none().then_some(())).is_none() {
                return Err("the old login window did not close".into());
            }
        }
        crate::commands::open_login_window(app, true)
    }

    fn sweep(app: &AppHandle) {
        let _turn = lock(&TURN);
        let windows = app.webview_windows();
        for (label, w) in &windows {
            if hidden(label) && w.is_visible().unwrap_or(true) && want(label) {
                hide(w);
            }
        }
        #[cfg(windows)]
        {
            let handle = |w: &WebviewWindow| w.hwnd().ok().map(|h| h.0 as isize);
            let locked = {
                let m = lock(&MODEL);
                m.on().then(|| m.here.clone())
            };
            match locked {
                Some(uid) => strays::hide(&uid, &windows.values().filter_map(handle).collect::<Vec<_>>()),
                None => {
                    for (label, w) in windows.iter().filter(|(l, _)| hidden(l)) {
                        if let (Some(h), Some((_, who))) = (handle(w), crate::access::person_of_label(label)) {
                            strays::hide_owned(who.as_str(), h);
                        }
                    }
                }
            }
        }
    }

    fn hide(w: &WebviewWindow) {
        let _ = w.hide();
        // The window layer hides only what it knows to be in view; Windows itself may have brought it there (a maximize).
        #[cfg(windows)]
        if w.is_visible().unwrap_or(true) {
            if let Ok(h) = w.hwnd() {
                // SAFETY: a call on this process's own window.
                unsafe { windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(h.0 as _, windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE) };
            }
        }
    }

    /// `uid` signed in: their windows come back as they were. Those of the person before stay out of view.
    pub fn uncover(app: &AppHandle, uid: &str) {
        let was_covered = covered();
        let Some(Reveal { back, unused, .. }) = lock(&MODEL).end(uid) else { return };
        // No lock put the windows of the person before out of view.
        if !was_covered {
            sweep(app);
        }
        let turn = lock(&TURN);
        crate::front::refresh_tray_apps(app);
        if let Some(w) = unused.and_then(|l| app.get_webview_window(&l)) {
            let _ = w.destroy();
        }
        // Whoever comes gets their desktop: the one they left, or a new one.
        if app.get_webview_window(&person_label(MAIN, uid)).is_none() {
            build_main(app);
        }
        // Nothing else comes: a desktop that was minimized would leave the screen empty.
        let alone = back.len() == 1;
        #[cfg(windows)]
        strays::back(uid);
        let mut missing = Vec::new();
        for label in back {
            match app.get_webview_window(&label) {
                Some(w) => {
                    show(&w);
                    if alone && w.is_minimized().unwrap_or(false) {
                        let _ = w.unminimize();
                    }
                }
                None => missing.push(label),
            }
        }
        run_later();
        drop(turn);
        look(app);
        // One that was being built when the lock ended was made hidden.
        if !missing.is_empty() {
            let app = app.clone();
            std::thread::spawn(move || {
                for label in missing {
                    if let Some(w) = wait_for(|| app.get_webview_window(&label)) {
                        if !want(&label) {
                            show(&w);
                        }
                    }
                }
            });
        }
    }

    /// Person `uid` is gone from this host (a guest who signed out, a removed user): every window of theirs closes.
    pub fn close_all_of(app: &AppHandle, uid: &str) {
        lock(&MODEL).forget(uid);
        lock(&LATER).retain(|(l, _)| !is_of(l, uid));
        #[cfg(windows)]
        strays::close(uid);
        for (label, w) in app.webview_windows() {
            if label != LOGIN && is_of(&label, uid) {
                let _ = w.destroy();
            }
        }
    }

    fn show(w: &WebviewWindow) {
        show_for_certain(w);
        let _ = w.set_focus();
    }

    fn build_main(app: &AppHandle) {
        if let Err(e) = crate::front::build_main(app) {
            battalion_host::oslog::line(format!("login: the desktop window could not be built: {e}"));
        }
    }

    fn wait_for<T>(f: impl Fn() -> Option<T>) -> Option<T> {
        let end = Instant::now() + Duration::from_millis(WINDOW_WAIT_MS);
        loop {
            match f() {
                Some(t) => return Some(t),
                None if Instant::now() >= end => return None,
                None => std::thread::sleep(Duration::from_millis(WINDOW_POLL_MS)),
            }
        }
    }

    /// The windows of this OS that the window layer does not know: a file dialog (this process's), and one a page opened (its browser
    /// engine's, a process this one started).
    #[cfg(windows)]
    mod strays {
        use super::{lock, marked};
        use crate::cover::is_stray;
        use std::collections::HashMap;
        use std::sync::Mutex;
        use windows_sys::Win32::Foundation::{HWND, LPARAM};
        use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetAncestor, GetWindowLongW, GetWindowThreadProcessId, IsWindow, IsWindowVisible, PostMessageW, ShowWindowAsync, GA_ROOTOWNER, GWL_STYLE, SW_HIDE, SW_SHOWNA, WM_CLOSE, WS_CAPTION};

        /// What was hidden, and whose it is.
        static HIDDEN: Mutex<Vec<(isize, String)>> = Mutex::new(Vec::new());
        const ENGINE: &str = "msedgewebview2.exe";

        unsafe extern "system" fn each(h: HWND, out: LPARAM) -> i32 {
            // SAFETY: `out` is the vector `in_view` passes, alive for the whole enumeration.
            unsafe { (*(out as *mut Vec<isize>)).push(h as isize) };
            1
        }

        /// The top-level windows in view.
        fn in_view() -> Vec<isize> {
            let mut v: Vec<isize> = Vec::new();
            // SAFETY: the callback runs inside this call only.
            unsafe {
                EnumWindows(Some(each), &mut v as *mut Vec<isize> as LPARAM);
                v.retain(|h| IsWindowVisible(*h as HWND) != 0);
            }
            v
        }

        fn ours(pid: u32) -> bool {
            let me = std::process::id();
            let engine = || battalion_host::process::exe_of(pid).and_then(|p| p.file_name().map(|n| n.eq_ignore_ascii_case(ENGINE))).unwrap_or(false);
            pid == me || (engine() && battalion_host::process::processes().iter().any(|r| r.pid == pid && r.ppid == me))
        }

        /// A menu or a list that drops down has no title bar: the sign-in page's too.
        fn has_title(h: isize) -> bool {
            // SAFETY: a call on a window handle; one that is gone answers 0.
            unsafe { GetWindowLongW(h as HWND, GWL_STYLE) as u32 & WS_CAPTION == WS_CAPTION }
        }

        fn pid_of(h: isize) -> u32 {
            let mut pid = 0u32;
            // SAFETY: as above.
            unsafe { GetWindowThreadProcessId(h as HWND, &mut pid) };
            pid
        }

        fn put_away(h: isize, uid: &str) {
            let mut g = lock(&HIDDEN);
            if !g.iter().any(|(x, _)| *x == h) {
                g.push((h, uid.to_string()));
            }
            // SAFETY: as above. Never waits for the window's own program: one that hangs must not hold the lock or the unlock.
            unsafe { ShowWindowAsync(h as HWND, SW_HIDE) };
        }

        /// What a window of someone who is away shows over itself: a page's message box, a dialog, a menu.
        pub fn hide_owned(uid: &str, owner: isize) {
            let (all, sign_in) = (in_view(), marked());
            // SAFETY: as above.
            for h in all.into_iter().filter(|h| *h != owner && Some(*h) != sign_in && unsafe { GetAncestor(*h as HWND, GA_ROOTOWNER) } as isize == owner) {
                put_away(h, uid);
            }
        }

        /// Locked while `uid` was there: every one of them.
        pub fn hide(uid: &str, known: &[isize]) {
            let mut seen: HashMap<u32, bool> = HashMap::new();
            let all = in_view();
            // Read after the look: a sign-in seen in view was marked before it.
            let sign_in = marked();
            for h in all.into_iter().filter(|h| is_stray(*h, known, sign_in) && has_title(*h)) {
                let pid = pid_of(h);
                if pid != 0 && *seen.entry(pid).or_insert_with(|| ours(pid)) {
                    put_away(h, uid);
                }
            }
        }

        /// Those of `uid`, taken out of the list: still windows of this OS (Windows gives a number again to another program's).
        fn take(uid: &str) -> Vec<isize> {
            let (theirs, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut *lock(&HIDDEN)).into_iter().partition(|(_, u)| u == uid);
            lock(&HIDDEN).extend(rest);
            // SAFETY: as above.
            theirs.into_iter().map(|(h, _)| h).filter(|h| unsafe { IsWindow(*h as HWND) } != 0 && ours(pid_of(*h))).collect()
        }

        /// `uid` is there again: theirs are in view again. Another person's stay away.
        pub fn back(uid: &str) {
            for h in take(uid) {
                // SAFETY: as above.
                unsafe { ShowWindowAsync(h as HWND, SW_SHOWNA) };
            }
        }

        pub fn close(uid: &str) {
            for h in take(uid) {
                // SAFETY: as above.
                unsafe { PostMessageW(h as HWND, WM_CLOSE, 0, 0) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn locked_every_window_but_the_sign_in_waits_for_the_unlock() {
        let mut m = Model::new();
        assert!(!m.want("win-notes-1") && !m.want(MAIN), "unlocked: shown as ever");
        assert!(m.begin("owner", false));
        // Every kind: popped out, an app's own, a terminal, an app's sign-in page, the desktop.
        for l in ["win-notes-1", "app-cal", "term-3", "frame-login-cal", MAIN, "win-notes-1"] {
            assert!(m.want(l), "{l}");
        }
        assert!(!m.want(LOGIN), "the sign-in is in view");
        assert_eq!(m.end("owner"), Some(Reveal { switched: false, back: labels(&[MAIN, "win-notes-1", "app-cal", "term-3", "frame-login-cal"]), unused: None }));
        assert!(!m.on() && !m.want(MAIN));
        assert_eq!(m.end("owner"), None, "once");
    }

    /// LOCK-PERSON-1: the owner locks, Sam signs in: none of the owner's windows comes into view, whatever it does, until they are back.
    #[test]
    fn another_persons_sign_in_leaves_the_windows_of_the_one_before_out_of_view() {
        let mut m = Model::new();
        m.begin("owner", false);
        for l in ["win-notes-1", "app-cal", "term-3", "frame-login-cal", MAIN] {
            m.want(l);
        }
        assert!(!m.begin("sam", false), "a second lock changes nothing");
        assert_eq!(m.end("sam"), Some(Reveal { switched: true, back: labels(&["main:sam"]), unused: None }), "their own desktop (REVIEW-NEXT-1 A6), nothing of the owner's");
        for l in ["win-notes-1", "app-cal", "term-3", "term-4", "frame-login-cal", MAIN] {
            assert!(m.hidden(l) && m.want(l), "{l}: also one that is made now");
        }
        // A label that names no one is no one's.
        assert!(m.hidden("win-notes-1:"));
        for l in ["win-notes-1:sam", "main:sam", "term-5:sam", LOGIN] {
            assert!(!m.want(l), "{l} is Sam's, in view");
        }
        // Sam's own lock and unlock brings back Sam's only.
        m.begin("sam", false);
        m.want("win-notes-1:sam");
        m.want("main:sam");
        assert_eq!(m.end("sam"), Some(Reveal { switched: false, back: labels(&["main:sam", "win-notes-1:sam"]), unused: None }));
        // The owner again: all that was there, and what was opened meanwhile. Sam's wait in turn.
        m.begin("sam", false);
        m.want("term-5:sam");
        assert_eq!(m.end("owner"), Some(Reveal { switched: true, back: labels(&[MAIN, "win-notes-1", "app-cal", "term-3", "frame-login-cal", "term-4"]), unused: None }));
        assert!(m.hidden("term-5:sam") && !m.hidden("term-3"));
        // Sam is removed: nothing of theirs is kept.
        m.forget("sam");
        m.begin("owner", false);
        assert_eq!(m.end("sam"), Some(Reveal { switched: true, back: labels(&["main:sam"]), unused: None }));
    }

    /// NEXT-BASE-1: a sign-in with no lock before it (the sign-in window was open on an unlocked screen) changes who is here too.
    #[test]
    fn a_sign_in_without_a_lock_changes_who_is_here() {
        // Nobody signed in or locked yet: what is in view is the owner's.
        let mut m = Model::new();
        assert!(!m.want(MAIN));
        assert_eq!(m.end("sam"), Some(Reveal { switched: true, back: labels(&["main:sam"]), unused: None }));
        assert!(!m.hidden("main:sam") && !m.hidden("win-notes-1:sam"), "Sam's desktop may be in view");
        assert!(m.hidden(MAIN) && m.want(MAIN) && m.want("app-cal"), "the owner's may not");
        assert_eq!(m.end("sam"), None, "Sam again: nothing changes");
        // The owner the same way: theirs come back, Sam's go.
        assert_eq!(m.end("owner"), Some(Reveal { switched: true, back: labels(&[MAIN, "app-cal"]), unused: None }));
        assert!(!m.hidden(MAIN) && m.hidden("main:sam"));
    }

    /// REVIEW-NEXT-1 A6: the desktop was closed to the tray (nothing asked for it while locked): after a sign-in it is in view.
    #[test]
    fn after_a_sign_in_the_desktop_is_always_in_view() {
        let mut m = Model::new();
        m.begin("owner", false);
        assert_eq!(m.end("owner"), Some(Reveal { switched: false, back: labels(&[MAIN]), unused: None }));
    }

    #[test]
    fn a_desktop_made_at_the_start_for_someone_who_did_not_come_is_not_kept() {
        let mut m = Model::new();
        m.begin("owner", true);
        m.want(MAIN);
        assert_eq!(m.end("sam"), Some(Reveal { switched: true, back: labels(&["main:sam"]), unused: Some(MAIN.into()) }));
        m.begin("sam", false);
        assert_eq!(m.end("owner"), Some(Reveal { switched: true, back: labels(&[MAIN]), unused: None }), "Sam's is kept: they were here");
    }

    /// SIGNIN-COVER-1: a window is in view before the window layer lists it, so the list alone cannot tell the sign-in from a stray.
    #[test]
    fn the_sign_in_is_never_taken_for_a_stray() {
        let (desktop, sign_in, dialog) = (1, 2, 3);
        assert!(!is_stray(sign_in, &[desktop], Some(sign_in)), "not in the list yet");
        assert!(!is_stray(sign_in, &[], Some(sign_in)));
        assert!(!is_stray(sign_in, &[desktop, sign_in], Some(sign_in)));
        assert!(is_stray(dialog, &[desktop, sign_in], Some(sign_in)), "a file dialog still is");
        assert!(is_stray(dialog, &[desktop], None));
        assert!(!is_stray(desktop, &[desktop], None));
    }

    #[test]
    fn a_locked_screen_without_a_sign_in_gets_one_after_a_second() {
        let mut w = SignInWatch::default();
        assert!(!w.look(0, true, false, false), "it may be about to open");
        assert!(!w.look(SIGN_IN_GONE_MS - 1, true, false, false));
        assert!(w.look(SIGN_IN_GONE_MS, true, false, false));
        // It did not help: again a second later, not at every look.
        assert!(!w.look(SIGN_IN_GONE_MS + 250, true, false, false));
        assert!(w.look(2 * SIGN_IN_GONE_MS, true, false, false), "and for as long as it is gone");
    }

    #[test]
    fn a_sign_in_in_view_or_being_made_or_an_unlocked_screen_needs_nothing() {
        for (locked, in_view, being_made) in [(true, true, false), (true, false, true), (false, false, false)] {
            let mut w = SignInWatch::default();
            w.look(0, true, false, false);
            assert!(!w.look(SIGN_IN_GONE_MS, locked, in_view, being_made), "{locked} {in_view} {being_made}");
            // The second starts anew when it goes after that.
            assert!(!w.look(SIGN_IN_GONE_MS + 10, true, false, false));
            assert!(!w.look(2 * SIGN_IN_GONE_MS, true, false, false));
            assert!(w.look(2 * SIGN_IN_GONE_MS + 10, true, false, false));
        }
    }
}
