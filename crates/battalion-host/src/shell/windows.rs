// SPDX-License-Identifier: MPL-2.0
//! OS-WINDOW-1 (WM-1): the window model. UNIFY-1: moved from `battalion-desktop` into the transport-neutral shell, so the desktop
//! and a server (`bos-server`) keep window state by one set of rules. A [`Windows`] desk (one person's window table and saved
//! geometry) is a cheap handle over a mutex; the [`WindowManager`] holds the desks: one shared desk for a host whose screen is one
//! person's at a time (the desktop: UR-FIX-2 moves it to the signed-in user with [`Windows::set_paths`]), or one desk per person
//! (a server: every browser session's person has a table and files of their own). No async runtime and no native window here:
//! what opens an OS window is the host's (`ShellHooks::win_native`).
//!
//! Persistence: `(app, key) -> {kind, bounds, state, monitor?}` in `<root>/state/windows/<app>.json` (the person's `windows`
//! row). Writes are debounced (`windows.saveDebounceMs` in os.json, the setting `bos.windows.saveDebounceMs`, default 500) by a
//! short-lived writer thread. Removing the app deletes the file; an update keeps it. On restore the bounds are clamped to the
//! surface the caller gives (its view, the work area or the monitor).

use crate::paths::Paths;
use crate::store;
use battalion_app_api::geometry::{dock_box, fit_box, grip_box, Rect, MIN_H, MIN_W, Snap, Surface};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Inline,
    Float,
    Native,
    /// WINDOW-MODEL-1: fills the desktop area above the taskbar; only an app's main window is opened as `fill`.
    Fill,
}

/// WINDOW-MODEL-1: the key of an app's main window. Keys starting `bos:` are the OS's; `os_win_open` refuses them.
pub const MAIN_KEY: &str = "bos:main";
pub const OS_KEY_PREFIX: &str = "bos:";

/// BOS-EXIT-TASKBAR-2: closing an app's MAIN window is Exit for that app (it stops; its taskbar button goes). Closing any other
/// window of it, and minimizing, leave the app running. `before` is the window as it was before `cmd`.
pub fn closing_exits_app(cmd: &str, before: Option<&Window>) -> bool {
    cmd == super::win_calls::CLOSE && before.is_some_and(|w| w.main)
}

pub use battalion_app_api::presentation::{Presentation, SheetEdge};
pub use battalion_app_api::windows::{Size, WindowChrome as Chrome};

fn is_window(p: &Presentation) -> bool {
    *p == Presentation::Window
}

/// WINDOW-MODEL-1: every control of `c` resolved against a default (`on`): what the chrome draws.
pub fn chrome_resolved(c: Option<Chrome>, on: bool) -> Chrome {
    let c = c.unwrap_or_default();
    Chrome { minimize: Some(c.minimize.unwrap_or(on)), maximize: Some(c.maximize.unwrap_or(on)), close: Some(c.close.unwrap_or(on)), pop_out: Some(c.pop_out.unwrap_or(on)) }
}
fn yes() -> bool {
    true
}
fn is_true(b: &bool) -> bool {
    *b
}

/// `"normal" | "minimized" | "maximized" | {"snap": "left"|"right"|"tl"|"tr"|"bl"|"br"}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WinState {
    Normal,
    Minimized,
    Maximized,
    Snap(Snap),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Badge {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// One row of the window table (design 2.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Window {
    /// `w-<app>-<n>`: given by the OS, scoped to its app.
    pub wid: String,
    pub app: String,
    pub key: String,
    pub kind: Kind,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<Badge>,
    #[serde(default)]
    pub attention: bool,
    pub state: WinState,
    pub bounds: Rect,
    /// OS-owned stack order within the surface (higher is on top).
    pub z: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    /// WINDOW-MODEL-1: the app's main window (key `bos:main`), opened by the OS from the app's `ui.window`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub main: bool,
    /// WINDOW-MODEL-1: the title-bar controls it shows, every one resolved.
    pub chrome: Chrome,
    #[serde(default = "yes")]
    pub resizable: bool,
    #[serde(default, rename = "minSize", skip_serializing_if = "Option::is_none")]
    pub min_size: Option<Size>,
    /// WINDOW-MODEL-1: it has a taskbar entry (default true).
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub taskbar: bool,
    /// OS-WINMODE-1: how the shell draws it (docs/apps/windows.md). Not saved: each open takes it from the call or the manifest again.
    #[serde(default, skip_serializing_if = "is_window")]
    pub presentation: Presentation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge: Option<SheetEdge>,
    /// OS-WINMODE-1: the wid of the same app's window a modal or sheet blocks (absent: the desktop).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// OS-WINMODE-1: what it may switch to (the app's `ui.window.presentations`); empty = window only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub presentations: Vec<Presentation>,
}

/// What an app asks for when it opens a window. The app id comes from the caller's identity, never from here.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenSpec {
    pub key: String,
    pub kind: Option<Kind>,
    #[serde(default)]
    pub title: String,
    pub icon: Option<String>,
    pub route: Option<String>,
    /// Used when nothing is saved for `(app, key)`.
    pub bounds: Option<Rect>,
    /// Used when nothing is saved for `(app, key)` (WM-2: `os_win_open`'s `state?`).
    pub state: Option<WinState>,
    pub monitor: Option<String>,
    /// WINDOW-MODEL-1 (all absent = today's window): the main flag (set by the OS only), chrome, resize, minimum size, taskbar.
    #[serde(skip)]
    pub main: bool,
    pub chrome: Option<Chrome>,
    pub resizable: Option<bool>,
    pub min_size: Option<Size>,
    pub taskbar: Option<bool>,
    /// OS-WINMODE-1: decided by `win_calls` (the call, else the manifest, else window), never taken from the wire as is.
    #[serde(skip)]
    pub presentation: Presentation,
    #[serde(skip)]
    pub edge: Option<SheetEdge>,
    #[serde(skip)]
    pub parent: Option<String>,
    #[serde(skip)]
    pub presentations: Vec<Presentation>,
}

/// A change to an open window. Absent fields stay as they are.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Patch {
    pub title: Option<String>,
    pub icon: Option<String>,
    pub badge: Option<Option<Badge>>,
    pub attention: Option<bool>,
    pub state: Option<WinState>,
    pub bounds: Option<Rect>,
    pub monitor: Option<String>,
    /// OS-WINMODE-1: a new presentation (checked by `win_calls` first) and its sheet edge.
    #[serde(skip)]
    pub presentation: Option<(Presentation, Option<SheetEdge>)>,
}

/// What is kept per `(app, key)` across runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    pub kind: Kind,
    pub bounds: Rect,
    pub state: WinState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor: Option<String>,
    /// WM-6: what a `float`/`native` window showed, so `bos.windows.restoreOnStart` can reopen it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WinError {
    /// The wid names another app's window (or is not a wid at all). Refused by name.
    NotYours(String),
    NoSuchWindow(String),
    BadApp(String),
    /// The actor is gone (the OS is shutting down).
    Stopped,
}

impl std::fmt::Display for WinError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WinError::NotYours(w) => write!(f, "window {w} belongs to another app"),
            WinError::NoSuchWindow(w) => write!(f, "no window {w}"),
            WinError::BadApp(a) => write!(f, "not a valid app id: {a}"),
            WinError::Stopped => write!(f, "the window manager has stopped"),
        }
    }
}
impl std::error::Error for WinError {}

/// WM-3: `bos.taskbar.groupWindows` (os.json `{"taskbar": {"groupWindows": false}}`, default true): an app's windows group under its
/// taskbar button; false gives one button per window.
pub fn taskbar_group_windows(paths: &Paths) -> bool {
    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "camelCase")]
    struct Taskbar {
        group_windows: Option<bool>,
    }
    battalion_app_api::settings::section::<Taskbar>(&paths.os_json(), "taskbar").group_windows.unwrap_or(true)
}

/// The window settings (os.json `windows` section).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WindowSettings {
    /// `bos.windows.saveDebounceMs`: how long geometry changes gather before one write.
    pub save_debounce_ms: u64,
    /// WM-6 `bos.windows.restoreOnStart` (default false, the cheapest): reopen an app's native windows when the app starts.
    pub restore_on_start: bool,
    /// WM-7 `bos.windows.lowMemoryAfterSec` (default 30; 0 = off): a native window minimized or hidden this long is set to
    /// WebView2's LOW memory target, NORMAL again on restore or focus.
    pub low_memory_after_sec: u64,
}

impl Default for WindowSettings {
    fn default() -> Self {
        WindowSettings { save_debounce_ms: 500, restore_on_start: false, low_memory_after_sec: 30 }
    }
}

impl WindowSettings {
    pub fn load(paths: &Paths) -> WindowSettings {
        battalion_app_api::settings::section_for(&paths.os_json(), Some(&paths.user_json()), "windows")
    }
}

/// `<root>/state/windows/<app>.json`.
pub fn windows_file(paths: &Paths, app: &str) -> Result<PathBuf, WinError> {
    if !battalion_app_api::manifest::valid_id(app) {
        return Err(WinError::BadApp(app.to_string()));
    }
    Ok(paths.windows_file(app))
}

/// The app a wid belongs to: `w-<app>-<n>` (app ids are `[a-z0-9-]`, so the number is after the last dash).
pub use super::access::wid_app;

/// One side of a window's saved box after it changed from `shown` to `now`: `now`, unless the side stayed as shown (an engine
/// rounds to whole pixels, so to within half of one) while the saved value is another, which the surface had cut down.
fn chosen(saved: f64, shown: f64, now: f64) -> f64 {
    const ROUNDING_PX: f64 = 0.51;
    if (now - shown).abs() <= ROUNDING_PX && (saved - shown).abs() > ROUNDING_PX { saved } else { now }
}

/// The access rule: an app may only name its own wids (`access::authorize_wid`, here as a `WinError`).
pub fn authorize_wid(app: &str, wid: &str) -> Result<(), WinError> {
    super::access::authorize_wid(app, wid).map_err(|_| WinError::NotYours(wid.to_string()))
}


/// One person's windows: the table and the saved geometry. Clone it freely (a handle). Every call is short: a lock, the rule, and
/// at most one small file read (the app's saved geometry, on first use); writes are debounced onto a writer thread.
#[derive(Clone)]
pub struct Windows {
    inner: Arc<Desk>,
}

struct Desk {
    state: Mutex<WindowTable>,
    debounce: Duration,
}

impl Windows {
    /// A desk whose geometry lives in `paths` (a person's home rows).
    pub fn start(paths: Paths, settings: WindowSettings) -> Windows {
        let wm = WindowTable { paths: Some(paths), ..Default::default() };
        Windows { inner: Arc::new(Desk { state: Mutex::new(wm), debounce: Duration::from_millis(settings.save_debounce_ms) }) }
    }

    fn lock(&self) -> MutexGuard<'_, WindowTable> {
        self.inner.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Arm the debounced write when a change was recorded and none is armed: a thread waits the debounce, then writes.
    fn arm(&self, wm: &mut WindowTable) {
        if wm.dirty.is_empty() || wm.due.is_some() {
            return;
        }
        let due = Instant::now() + self.inner.debounce;
        wm.due = Some(due);
        let weak: Weak<Desk> = Arc::downgrade(&self.inner);
        let spawned = std::thread::Builder::new().name("bos-windows-save".into()).spawn(move || {
            let wait = due.saturating_duration_since(Instant::now());
            std::thread::sleep(wait);
            if let Some(d) = weak.upgrade() {
                let mut wm = d.state.lock().unwrap_or_else(|p| p.into_inner());
                if wm.due == Some(due) {
                    wm.write_dirty();
                }
            }
        });
        if spawned.is_err() {
            wm.write_dirty(); // no thread to spare: write now rather than lose it
        }
    }

    /// Open (or, for an existing `(app, key)`, focus) a window. Saved geometry wins over `spec.bounds`, clamped to `surface`.
    pub fn open(&self, app: &str, spec: OpenSpec, surface: Surface) -> Result<Window, WinError> {
        self.open_restored(app, spec, surface).map(|(w, _)| w)
    }
    /// `open`, and whether saved state for `(app, key)` was used (`restored`; false for a focus of an open window).
    pub fn open_restored(&self, app: &str, spec: OpenSpec, surface: Surface) -> Result<(Window, bool), WinError> {
        let mut wm = self.lock();
        let r = wm.open(app.to_string(), spec, surface);
        self.arm(&mut wm);
        r
    }
    pub fn update(&self, app: &str, wid: &str, patch: Patch) -> Result<Window, WinError> {
        let mut wm = self.lock();
        let r = wm.update(app, wid, patch);
        self.arm(&mut wm);
        r
    }
    pub fn focus(&self, app: &str, wid: &str) -> Result<Window, WinError> {
        let mut wm = self.lock();
        wm.own(app, wid)?;
        wm.z += 1;
        let z = wm.z;
        let w = wm.table.get_mut(wid).expect("owned");
        w.z = z;
        Ok(w.clone())
    }
    pub fn close(&self, app: &str, wid: &str) -> Result<(), WinError> {
        let mut wm = self.lock();
        wm.own(app, wid)?;
        wm.table.remove(wid);
        Ok(())
    }
    /// One app's windows, or every window (`None`, the shell), in z order.
    pub fn list(&self, app: Option<&str>) -> Result<Vec<Window>, WinError> {
        let wm = self.lock();
        let mut v: Vec<Window> = wm.table.values().filter(|w| app.is_none_or(|a| w.app == a)).cloned().collect();
        v.sort_by_key(|w| w.z);
        Ok(v)
    }
    /// The app was removed: its windows go and its file is deleted. (An update does not call this.)
    pub fn app_removed(&self, app: &str) -> Result<(), WinError> {
        let mut wm = self.lock();
        wm.table.retain(|_, w| w.app != app);
        wm.saved.remove(app);
        wm.dirty.remove(app);
        if let Ok(p) = windows_file(wm.paths(), app) {
            if let Err(e) = std::fs::remove_file(&p) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("remove {}: {e}", p.display());
                }
            }
        }
        Ok(())
    }
    /// WM-6/WM-8: the app stopped. Its native and float windows leave the table (their geometry stays saved) and are returned, so the caller
    /// closes them (a float is dropped by the shell on `closed`). Inline windows live in the app's view and go with it.
    pub fn app_stopped(&self, app: &str) -> Result<Vec<Window>, WinError> {
        let mut wm = self.lock();
        // WINDOW-MODEL-1: a main window drawn by the shell (fill, float) stays: it shows "stopped" with Retry, as the view did.
        let gone: Vec<String> = wm.table.values().filter(|w| w.app == app && w.kind != Kind::Inline && !(w.main && w.kind != Kind::Native)).map(|w| w.wid.clone()).collect();
        Ok(gone.iter().filter_map(|wid| wm.table.remove(wid)).collect())
    }
    /// What is saved for each key of `app` (the native step reads the monitor before it opens; restore-on-start reads routes).
    pub fn saved(&self, app: &str) -> Result<BTreeMap<String, Saved>, WinError> {
        let mut wm = self.lock();
        wm.saved_for(app).map(|m| m.clone())
    }
    /// Write every pending change now (shutdown, tests).
    pub fn flush(&self) -> Result<(), WinError> {
        self.lock().write_dirty();
        Ok(())
    }
    /// Where this desk's geometry is kept (its person's home rows).
    pub fn paths(&self) -> Paths {
        self.lock().paths().clone()
    }
}

impl Drop for Desk {
    /// Every handle dropped: keep what was pending.
    fn drop(&mut self) {
        self.state.get_mut().unwrap_or_else(|p| p.into_inner()).write_dirty();
    }
}

/// UNIFY-1: the desks of one home, each one person's, with their geometry in their own `windows` row. A person has a desk for their
/// browsers ([`person`](Self::person)) and, on a host with a screen of its own (the desktop), one for that screen
/// ([`screen`](Self::screen)). LOCK-PERSON-1: the windows of whoever is not at the screen wait on their own desk, out of reach.
pub struct WindowManager {
    paths: Paths,
    screens: Mutex<HashMap<String, Windows>>,
    people: Mutex<HashMap<String, Windows>>,
}

impl WindowManager {
    /// The desks of home `paths` (the system paths).
    pub fn new(paths: Paths) -> WindowManager {
        WindowManager { paths, screens: Mutex::new(HashMap::new()), people: Mutex::new(HashMap::new()) }
    }

    fn desk(&self, of: &Mutex<HashMap<String, Windows>>, uid: &str) -> Result<Windows, WinError> {
        let user = crate::UserId::new(uid).map_err(|_| WinError::BadApp(format!("user {uid}")))?;
        let mut desks = of.lock().unwrap_or_else(|p| p.into_inner());
        Ok(desks
            .entry(uid.to_string())
            .or_insert_with(|| {
                let p = self.paths.as_user(&user);
                let settings = WindowSettings::load(&p);
                Windows::start(p, settings)
            })
            .clone())
    }

    /// Person `uid`'s desk at the host's own screen (made on first use, on their `windows` row and their settings).
    pub fn screen(&self, uid: &str) -> Result<Windows, WinError> {
        self.desk(&self.screens, uid)
    }

    /// The desk of person `uid`'s browsers (made as [`Self::screen`]).
    pub fn person(&self, uid: &str) -> Result<Windows, WinError> {
        self.desk(&self.people, uid)
    }

    /// Person `uid` is gone from this host: their desks go, and nothing more is written to their files.
    pub fn person_gone(&self, uid: &str) {
        for of in [&self.screens, &self.people] {
            if let Some(d) = of.lock().unwrap_or_else(|p| p.into_inner()).remove(uid) {
                let mut wm = d.lock();
                wm.table.clear();
                wm.dirty.clear();
                wm.due = None;
            }
        }
    }

    /// UNIFY-WEB-2: person `uid`'s own desk when one was made (never makes it).
    pub fn person_made(&self, uid: &str) -> Option<Windows> {
        self.people.lock().unwrap_or_else(|p| p.into_inner()).get(uid).cloned()
    }

    /// Every desk made so far.
    pub fn all(&self) -> Vec<Windows> {
        [&self.screens, &self.people].iter().flat_map(|d| d.lock().unwrap_or_else(|p| p.into_inner()).values().cloned().collect::<Vec<_>>()).collect()
    }

    /// Write every desk's pending changes now (shutdown, tests).
    pub fn flush(&self) {
        for d in self.all() {
            let _ = d.flush();
        }
    }
}

#[derive(Default)]
struct WindowTable {
    paths: Option<Paths>,
    table: BTreeMap<String, Window>,
    next_n: HashMap<String, u64>,
    z: u64,
    /// Saved geometry per app, loaded on first use.
    saved: HashMap<String, BTreeMap<String, Saved>>,
    dirty: HashSet<String>,
    /// When the armed debounced write is due (its writer thread checks it is still the one armed).
    due: Option<Instant>,
}

// `Paths` has no Default; the Option keeps `..Default::default()` usable above.
impl WindowTable {
    fn paths(&self) -> &Paths {
        self.paths.as_ref().expect("paths")
    }

    /// The caller's own, existing window.
    fn own(&self, app: &str, wid: &str) -> Result<(), WinError> {
        authorize_wid(app, wid)?;
        match self.table.get(wid) {
            Some(w) if w.app == app => Ok(()),
            Some(_) => Err(WinError::NotYours(wid.into())),
            None => Err(WinError::NoSuchWindow(wid.into())),
        }
    }

    fn saved_for(&mut self, app: &str) -> Result<&mut BTreeMap<String, Saved>, WinError> {
        if !self.saved.contains_key(app) {
            let p = windows_file(self.paths(), app)?;
            // No file yet, or an unreadable one: start empty (it is only geometry).
            let m = store::read_json::<BTreeMap<String, Saved>>(&p).ok().flatten().unwrap_or_default();
            self.saved.insert(app.to_string(), m);
        }
        Ok(self.saved.get_mut(app).expect("loaded"))
    }
    fn open(&mut self, app: String, spec: OpenSpec, surface: Surface) -> Result<(Window, bool), WinError> {
        if !battalion_app_api::manifest::valid_id(&app) {
            return Err(WinError::BadApp(app));
        }
        // Focus instead of a duplicate.
        if let Some(w) = self.table.values_mut().find(|w| w.app == app && w.key == spec.key) {
            self.z += 1;
            w.z = self.z;
            return Ok((w.clone(), false));
        }
        let key = spec.key.clone();
        // INF-WINDOW-CHROME-1: a fill window's box is the placeholder below, never a size the person chose, so it is not restored
        // when the same key opens as another kind (a fill main window popped out opens at the native default, not 480x360).
        let saved = self.saved_for(&app)?.get(&key).cloned().filter(|s| s.kind != Kind::Fill || spec.kind.is_none_or(|k| k == Kind::Fill));
        let default = Rect { x: 40.0, y: 40.0, w: 480.0, h: 360.0 };
        let restored = saved.is_some();
        let (kind, bounds, state) = match saved {
            Some(s) => (spec.kind.unwrap_or(s.kind), s.bounds, s.state),
            None => (spec.kind.unwrap_or(Kind::Inline), dock_box(spec.bounds.unwrap_or(default), surface), spec.state.unwrap_or(WinState::Normal)),
        };
        // WINDOW-FITS-2: the window's own size and place, saved as they are; what `surface` makes of them is never saved.
        let own = Rect { w: bounds.w.max(MIN_W), h: bounds.h.max(MIN_H), ..bounds };
        let n = self.next_n.entry(app.clone()).or_insert(0);
        *n += 1;
        self.z += 1;
        let w = Window {
            wid: format!("w-{app}-{n}"),
            app: app.clone(),
            key,
            kind,
            title: spec.title,
            icon: spec.icon,
            badge: None,
            attention: false,
            state,
            bounds: match kind {
                // The shell fits a float to its desk each time it draws it, so it has its size back on a larger one.
                Kind::Float => own,
                // A native window stands on a monitor and nothing fits it later.
                Kind::Native => fit_box(own, surface, spec.min_size.map(|m| (m.w, m.h))),
                Kind::Inline | Kind::Fill => grip_box(own, surface),
            },
            z: self.z,
            route: if kind == Kind::Inline { None } else { spec.route },
            main: spec.main,
            // A fill main window shows no controls unless the app asks (owner, WINDOW-MODEL); every other window shows them all unless it
            // says no. Wherever a main window's close shows, it is Exit for the app (closing_exits_app).
            chrome: chrome_resolved(spec.chrome, kind != Kind::Fill),
            resizable: spec.resizable.unwrap_or(true),
            min_size: spec.min_size,
            taskbar: spec.taskbar.unwrap_or(true),
            presentation: spec.presentation,
            edge: if spec.presentation == Presentation::Sheet { Some(spec.edge.unwrap_or_default()) } else { None },
            parent: spec.parent,
            presentations: if spec.presentations.len() > 1 { spec.presentations } else { Vec::new() },
        };
        self.table.insert(w.wid.clone(), w.clone());
        self.remember(&w, spec.monitor, Some(own));
        Ok((w, restored))
    }

    fn update(&mut self, app: &str, wid: &str, p: Patch) -> Result<Window, WinError> {
        self.own(app, wid)?;
        let w = self.table.get_mut(wid).expect("owned");
        let geometry = p.bounds.is_some() || p.state.is_some();
        if let Some(t) = p.title { w.title = t }
        if let Some(i) = p.icon { w.icon = Some(i) }
        if let Some(b) = p.badge { w.badge = b }
        if let Some(a) = p.attention { w.attention = a }
        if let Some(s) = p.state { w.state = s }
        let shown = w.bounds;
        if let Some(b) = p.bounds { w.bounds = b }
        if let Some((pr, edge)) = p.presentation {
            w.presentation = pr;
            w.edge = if pr == Presentation::Sheet { Some(edge.or(w.edge).unwrap_or_default()) } else { None };
        }
        let w = w.clone();
        if geometry || p.monitor.is_some() {
            // A side the person did not change keeps its own saved value: the shown one may be cut down to a small surface.
            let own = p.bounds.map(|b| match self.saved.get(app).and_then(|m| m.get(&w.key)) {
                Some(s) => Rect { x: chosen(s.bounds.x, shown.x, b.x), y: chosen(s.bounds.y, shown.y, b.y), w: chosen(s.bounds.w, shown.w, b.w), h: chosen(s.bounds.h, shown.h, b.h) },
                None => b,
            });
            self.remember(&w, p.monitor, own);
        }
        Ok(w)
    }

    /// Record `(app, key)` geometry and arm the debounced write. A minimized window keeps its last open state. `own`: the size and
    /// place that were chosen; absent, the saved ones stay (`w.bounds` may be fitted to a small surface, and that is never saved).
    fn remember(&mut self, w: &Window, monitor: Option<String>, own: Option<Rect>) {
        let Some(m) = self.saved.get_mut(&w.app) else { return };
        let prev = m.get(&w.key).cloned();
        let state = match (w.state, &prev) {
            (WinState::Minimized, Some(p)) => p.state,
            (WinState::Minimized, None) => WinState::Normal,
            (s, _) => s,
        };
        let bounds = own.or(prev.as_ref().map(|p| p.bounds)).unwrap_or(w.bounds);
        let s = Saved { kind: w.kind, bounds, state, monitor: monitor.or(prev.and_then(|p| p.monitor)), route: w.route.clone(), title: w.title.clone() };
        if m.get(&w.key) != Some(&s) {
            m.insert(w.key.clone(), s);
            self.dirty.insert(w.app.clone());
        }
    }

    /// Write every changed app's file now (under the desk's lock, so a later delete never races this write).
    fn write_dirty(&mut self) {
        self.due = None;
        let Some(paths) = self.paths.clone() else { return };
        for app in std::mem::take(&mut self.dirty) {
            let (Ok(p), Some(m)) = (windows_file(&paths, &app), self.saved.get(&app)) else { continue };
            let r = p.parent().map_or(Ok(()), std::fs::create_dir_all).map_err(|e| e.to_string()).and_then(|_| store::write_json(&p, m).map_err(|e| e.to_string()));
            if let Err(e) = r {
                eprintln!("save windows of {app}: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> (tempfile::TempDir, Paths) {
        let d = tempfile::tempdir().unwrap();
        let p = Paths::new(d.path());
        (d, p)
    }
    fn start(p: &Paths, ms: u64) -> Windows {
        Windows::start(p.clone(), WindowSettings { save_debounce_ms: ms, ..Default::default() })
    }
    fn spec(key: &str) -> OpenSpec {
        OpenSpec { key: key.into(), title: "Chat".into(), bounds: Some(Rect { x: 600.0, y: 400.0, w: 800.0, h: 600.0 }), ..Default::default() }
    }
    const BIG: Surface = Surface { x: 0.0, y: 0.0, w: 2000.0, h: 1200.0 };

    #[test]
    fn persistence_round_trips_through_the_app_file() {
        let (_d, p) = home();
        let wm = start(&p, 10_000);
        let w = wm.open("demo-app", spec("session.e7"), BIG).unwrap();
        assert_eq!(w.wid, "w-demo-app-1");
        let r = Rect { x: 100.0, y: 120.0, w: 700.0, h: 500.0 };
        wm.update("demo-app", &w.wid, Patch { bounds: Some(r), state: Some(WinState::Snap(Snap::Left)), monitor: Some("DISPLAY2".into()), ..Default::default() }).unwrap();
        let file = windows_file(&p, "demo-app").unwrap();
        assert!(!file.exists(), "debounced: nothing written yet");
        wm.flush().unwrap();
        let on_disk: BTreeMap<String, Saved> = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(on_disk["session.e7"], Saved { kind: Kind::Inline, bounds: r, state: WinState::Snap(Snap::Left), monitor: Some("DISPLAY2".into()), route: None, title: "Chat".into() });

        // A fresh OS run restores the geometry.
        let wm2 = start(&p, 10_000);
        let w2 = wm2.open("demo-app", OpenSpec { key: "session.e7".into(), ..Default::default() }, BIG).unwrap();
        assert_eq!((w2.bounds, w2.state), (r, WinState::Snap(Snap::Left)));
    }

    // UR-FIX-2, LOCK-PERSON-1: each person at the screen has their own desk: alice's geometry is read from and written to hers, the
    // owner's file is never touched by her, and the owner's windows are still open when they are back.
    #[test]
    fn the_window_state_follows_the_signed_in_user() {
        let (_d, p) = home();
        let desks = WindowManager::new(p.clone());
        let wm = desks.screen("owner").unwrap();
        let w = wm.open("demo-app", spec("k"), BIG).unwrap();
        let owner_r = Rect { x: 10.0, y: 10.0, w: 600.0, h: 400.0 };
        wm.update("demo-app", &w.wid, Patch { bounds: Some(owner_r), ..Default::default() }).unwrap();
        let alice = p.system().as_user(&crate::UserId::new("alice").unwrap());
        wm.flush().unwrap();
        let hers = desks.screen("alice").unwrap();
        assert!(hers.list(None).unwrap().is_empty());
        let owner_file = windows_file(&p, "demo-app").unwrap();
        let alice_file = windows_file(&alice, "demo-app").unwrap();
        assert_ne!(owner_file, alice_file);
        assert!(owner_file.exists(), "the owner's change was written to the owner's file");
        let owner_bytes = std::fs::read(&owner_file).unwrap();
        // Alice has nothing saved: the same key opens at its spec, not the owner's geometry.
        let w2 = hers.open("demo-app", spec("k"), BIG).unwrap();
        assert_ne!(w2.bounds, owner_r);
        let alice_r = Rect { x: 50.0, y: 60.0, w: 500.0, h: 300.0 };
        hers.update("demo-app", &w2.wid, Patch { bounds: Some(alice_r), ..Default::default() }).unwrap();
        hers.flush().unwrap();
        let on_disk: BTreeMap<String, Saved> = serde_json::from_slice(&std::fs::read(&alice_file).unwrap()).unwrap();
        assert_eq!(on_disk["k"].bounds, alice_r);
        assert_eq!(wm.list(None).unwrap()[0].bounds, owner_r);
        assert_eq!(std::fs::read(&owner_file).unwrap(), owner_bytes, "the owner's file is untouched by alice");
    }

    // BOS-EXIT-TASKBAR-2: closing the main window is Exit for the app; closing another window or minimizing the main one is not.
    #[test]
    fn only_closing_the_main_window_exits_the_app() {
        let (_d, p) = home();
        let wm = start(&p, 10_000);
        let main = wm.open("sample-app", OpenSpec { key: MAIN_KEY.into(), main: true, ..spec(MAIN_KEY) }, BIG).unwrap();
        let other = wm.open("sample-app", spec("popout.1"), BIG).unwrap();
        assert!(closing_exits_app(crate::shell::win_calls::CLOSE, Some(&main)));
        assert!(!closing_exits_app(crate::shell::win_calls::CLOSE, Some(&other)));
        assert!(!closing_exits_app(crate::shell::win_calls::MINIMIZE, Some(&main)));
        assert!(!closing_exits_app(crate::shell::win_calls::CLOSE, None), "a window already gone (the app stopped) exits nothing again");
    }

    #[test]
    fn the_debounced_write_happens_by_itself() {
        let (_d, p) = home();
        let wm = start(&p, 20);
        wm.open("demo-app", spec("k"), BIG).unwrap();
        let file = windows_file(&p, "demo-app").unwrap();
        for _ in 0..200 {
            if file.exists() { return; }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no write after the debounce");
    }

    #[test]
    fn restore_clamps_onto_a_smaller_surface() {
        let (_d, p) = home();
        let wm = start(&p, 10_000);
        let w = wm.open("demo-app", spec("k"), BIG).unwrap();
        wm.update("demo-app", &w.wid, Patch { bounds: Some(Rect { x: 1700.0, y: 1000.0, w: 1200.0, h: 900.0 }), ..Default::default() }).unwrap();
        wm.flush().unwrap();
        let small = Surface::sized(800.0, 600.0);
        let b = start(&p, 10_000).open("demo-app", OpenSpec { key: "k".into(), ..Default::default() }, small).unwrap().bounds;
        assert!(b.w <= 800.0 && b.h <= 600.0 && b.x <= 800.0 - 80.0 && b.y <= 600.0 - 36.0, "{b:?}");
    }

    // WINDOW-FITS-2: a window opened on a small screen keeps its own size in the file, whatever kind it is.
    #[test]
    fn a_size_fitted_to_a_small_surface_is_never_saved() {
        let small = Surface::sized(800.0, 600.0);
        let own = Rect { x: 40.0, y: 50.0, w: 1200.0, h: 900.0 };
        for kind in [Kind::Float, Kind::Native, Kind::Inline] {
            let (_d, p) = home();
            let open = |surface| start(&p, 10_000).open("demo-app", OpenSpec { kind: Some(kind), bounds: Some(own), ..spec("k") }, surface).unwrap().bounds;
            let wm = start(&p, 10_000);
            let w = wm.open("demo-app", OpenSpec { kind: Some(kind), bounds: Some(own), ..spec("k") }, small).unwrap();
            assert_eq!(w.bounds.w, if kind == Kind::Float { 1200.0 } else { 800.0 }, "{kind:?}: the shell fits a float, the table the others");
            // A state change saves no fitted size either; nor does an engine that reports the box it was given.
            wm.update("demo-app", &w.wid, Patch { state: Some(WinState::Minimized), ..Default::default() }).unwrap();
            wm.update("demo-app", &w.wid, Patch { state: Some(WinState::Normal), bounds: Some(w.bounds), ..Default::default() }).unwrap();
            wm.flush().unwrap();
            assert_eq!(open(BIG), own, "{kind:?}");
            // Moved and made narrower there: the place and the width are chosen, the height is not.
            let b = Rect { x: 90.0, y: 60.0, w: 500.0, h: w.bounds.h };
            wm.update("demo-app", &w.wid, Patch { bounds: Some(b), ..Default::default() }).unwrap();
            wm.flush().unwrap();
            assert_eq!(open(BIG), Rect { x: 90.0, y: 60.0, w: 500.0, h: 900.0 }, "{kind:?}");
        }
    }

    // WINDOW-FITS-2: "dock right" is for a box an app asks for, never for a window the person left past the left edge.
    #[test]
    fn a_window_left_past_the_left_edge_comes_back_at_the_left() {
        for (kind, x) in [(Kind::Float, -300.0), (Kind::Inline, -300.0), (Kind::Native, 0.0)] {
            let (_d, p) = home();
            let wm = start(&p, 10_000);
            let asked = OpenSpec { kind: Some(kind), bounds: Some(Rect { x: -1.0, y: 0.0, w: 600.0, h: 400.0 }), ..spec("k") };
            let w = wm.open("demo-app", asked.clone(), BIG).unwrap();
            assert_eq!(w.bounds.x, 2000.0 - 600.0 - 12.0, "{kind:?}: asked to dock right");
            wm.update("demo-app", &w.wid, Patch { bounds: Some(Rect { x: -300.0, ..w.bounds }), ..Default::default() }).unwrap();
            wm.flush().unwrap();
            assert_eq!(start(&p, 10_000).open("demo-app", asked, BIG).unwrap().bounds.x, x, "{kind:?}");
        }
    }

    #[test]
    fn same_key_focuses_instead_of_a_duplicate() {
        let (_d, p) = home();
        let wm = start(&p, 10_000);
        let a = wm.open("demo-app", spec("k"), BIG).unwrap();
        wm.open("demo-app", spec("other"), BIG).unwrap();
        let again = wm.open("demo-app", spec("k"), BIG).unwrap();
        assert_eq!(a.wid, again.wid);
        assert!(again.z > a.z);
        assert_eq!(wm.list(Some("demo-app")).unwrap().len(), 2);
    }

    #[test]
    fn a_wid_that_names_another_app_is_refused() {
        let (_d, p) = home();
        let wm = start(&p, 10_000);
        let theirs = wm.open("other-app", spec("k"), BIG).unwrap();
        for r in [
            wm.update("demo-app", &theirs.wid, Patch::default()).map(|_| ()),
            wm.focus("demo-app", &theirs.wid).map(|_| ()),
            wm.close("demo-app", &theirs.wid),
        ] {
            assert_eq!(r, Err(WinError::NotYours(theirs.wid.clone())));
        }
        assert_eq!(wm.close("demo-app", "not-a-wid"), Err(WinError::NotYours("not-a-wid".into())));
        assert_eq!(wm.list(None).unwrap().len(), 1, "their window is untouched");
        assert_eq!(wid_app("w-my-app-12"), Some("my-app"));
        assert!(authorize_wid("my", "w-my-app-12").is_err());
    }

    #[test]
    fn removing_the_app_deletes_its_file_an_update_keeps_it() {
        let (_d, p) = home();
        let wm = start(&p, 10_000);
        wm.open("demo-app", spec("k"), BIG).unwrap();
        wm.open("keeper", spec("k"), BIG).unwrap();
        wm.flush().unwrap();
        let (gone, kept) = (windows_file(&p, "demo-app").unwrap(), windows_file(&p, "keeper").unwrap());
        assert!(gone.exists() && kept.exists());
        wm.app_removed("demo-app").unwrap();
        wm.flush().unwrap();
        assert!(!gone.exists() && kept.exists());
        assert!(wm.list(Some("demo-app")).unwrap().is_empty());
    }

    #[test]
    fn settings_come_from_os_json() {
        let (_d, p) = home();
        assert_eq!(WindowSettings::load(&p).save_debounce_ms, 500);
        std::fs::write(p.os_json(), r#"{"windows":{"saveDebounceMs":42}}"#).unwrap();
        assert_eq!(WindowSettings::load(&p).save_debounce_ms, 42);
    }

    #[test]
    fn taskbar_groups_windows_unless_os_json_says_false() {
        let (_d, p) = home();
        assert!(taskbar_group_windows(&p));
        std::fs::write(p.os_json(), r#"{"taskbar":{"groupWindows":false}}"#).unwrap();
        assert!(!taskbar_group_windows(&p));
        std::fs::write(p.os_json(), r#"{"windows":{"saveDebounceMs":42}}"#).unwrap();
        assert!(taskbar_group_windows(&p));
    }

    /// UNIFY-1: a server's desks are per person: alice and bob open the same app key, each moves it, and each one's geometry is
    /// kept in their own `windows` row; neither sees the other's window.
    #[test]
    fn each_person_has_a_desk_of_their_own() {
        let (_d, p) = home();
        let wm = WindowManager::new(p.clone());
        let (alice, bob) = (wm.person("alice").unwrap(), wm.person("bob").unwrap());
        let a = alice.open("demo-app", spec("k"), BIG).unwrap();
        let b = bob.open("demo-app", spec("k"), BIG).unwrap();
        assert_eq!(a.wid, b.wid, "wids are per desk");
        let ra = Rect { x: 11.0, y: 12.0, w: 500.0, h: 400.0 };
        alice.update("demo-app", &a.wid, Patch { bounds: Some(ra), ..Default::default() }).unwrap();
        assert_eq!(bob.list(None).unwrap()[0].bounds, spec("k").bounds.unwrap(), "bob's window did not move");
        wm.flush();
        let af = windows_file(&p.as_user(&crate::UserId::new("alice").unwrap()), "demo-app").unwrap();
        let bf = windows_file(&p.as_user(&crate::UserId::new("bob").unwrap()), "demo-app").unwrap();
        let read = |f: &PathBuf| serde_json::from_slice::<BTreeMap<String, Saved>>(&std::fs::read(f).unwrap()).unwrap();
        assert_eq!(read(&af)["k"].bounds, ra);
        assert_eq!(read(&bf)["k"].bounds, spec("k").bounds.unwrap());
        assert!(wm.person("alice").unwrap().list(None).unwrap().len() == 1, "the same desk comes back");
        assert!(wm.person("../x").is_err());
    }
}
