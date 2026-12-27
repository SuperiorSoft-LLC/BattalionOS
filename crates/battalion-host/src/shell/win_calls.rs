// SPDX-License-Identifier: MPL-2.0
//! OS-WINDOW-1 (WM-2): the `os_win_*` calls, as pure rules over a [`Windows`] desk (no window, tested without one). UNIFY-1:
//! moved from `battalion-desktop`, so the desktop's Tauri commands and a server's gateway run these same rules (the shell table's
//! window bodies, `win_cmds`).
//! The caller has already been named from its window label or its frame (never from the arguments); here each call checks the
//! `window` permission of the app's installed manifest (read by the caller at every call), the wid rule (an app names only its own
//! wids, `access::authorize_wid`) and the arguments, then sends to the actor. It returns the result and the `os_win` event the
//! owning app's frames get (`{bos:1, event:"os_win", wid, change, ...}`; the host adds the envelope).
//! There is no cap on the number of windows (`bos.windows.max` stays unset).

use super::windows::{Badge, Chrome, Kind, OpenSpec, Patch, Presentation, SheetEdge, Size, WinState, Window, Windows, MAIN_KEY, OS_KEY_PREFIX};
use battalion_app_api::presentation::{resolve, AppPresentations};
use battalion_app_api::geometry::{snap_box, Rect, Snap, Surface};
use serde::Deserialize;
use serde_json::{json, Value};

/// The page-facing window call names and `COMMANDS` (frozen in docs/commands.md). WEB-1B: named in `super::frame_calls`
/// beside the permission rule that reads them.
pub use super::frame_calls::win_calls::{CLOSE, COMMANDS, FOCUS, LIST, MAXIMIZE, MINIMIZE, OPEN, RESTORE, SET, SNAP};

/// BOS-WINCHROME-1: the calls the OS-drawn bar of a window makes on that window (Minimize, Maximize / Restore, Close, a press that
/// focuses it). Every window has them by default; an app only turns a button off (`ui.window.chrome`), it never has to ask for them.
pub const CHROME: &[&str] = &[MINIMIZE, MAXIMIZE, RESTORE, CLOSE, FOCUS];

/// BOS-WINCHROME-1: may the OS host page of native window `label` (`win-<app>-<n>`) make chrome call `cmd` on app `id`'s window
/// `args.wid`? Yes for its OWN window only, and only the [CHROME] calls. It then acts as the OS (no `window` permission of the
/// app), as the float and fill bars drawn by the shell do, so one window is one window wherever it is drawn.
pub fn own_chrome(label: &str, id: &str, cmd: &str, args: &Value) -> Result<(), String> {
    let (app, wid) = wid_of_label(label).ok_or_else(|| format!("'{label}' is not a native window"))?;
    if app != id || args.get("wid").and_then(Value::as_str) != Some(wid.as_str()) {
        return Err(format!("the bar of {label} acts on its own window only"));
    }
    if !CHROME.contains(&cmd) {
        return Err(format!("'{cmd}' is not a call of a window's bar"));
    }
    Ok(())
}

/// `w-<app>-<n>` → `win-<app>-<n>`: the label of native window `wid` (the desktop's engine names its OS window so).
pub fn label_of(wid: &str) -> Option<String> {
    let app = super::access::wid_app(wid)?;
    let n = &wid[2 + app.len() + 1..];
    Some(format!("{}{app}-{n}", super::access::WIN_PREFIX))
}

/// `win-<app>-<n>` → (`app`, `w-<app>-<n>`): the wid a native window's frame speaks for is known from its label.
pub fn wid_of_label(label: &str) -> Option<(String, String)> {
    let rest = label.strip_prefix(super::access::WIN_PREFIX)?;
    let wid = format!("w-{rest}");
    let app = super::access::wid_app(&wid)?.to_string();
    Some((app, wid))
}

/// UNIFY-1: which windows a host draws. `floats`: the shell draws windows of its own in its page (a desktop's main window, a
/// browser tab); `native`: the host opens OS windows (the desktop). A phone draws neither (every window is a view of the app).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Device {
    pub floats: bool,
    pub native: bool,
}

impl Device {
    /// A desktop: floats in the main window and native OS windows.
    pub const DESKTOP: Device = Device { floats: true, native: true };
    /// A browser shell: floats drawn in the page, no OS windows.
    pub const IN_PAGE: Device = Device { floats: true, native: false };
    /// A phone: neither.
    pub const NONE: Device = Device { floats: false, native: false };
    /// The device of the older `os_windows` switch (true: a desktop, false: a phone).
    pub fn of(os_windows: bool) -> Device {
        if os_windows { Device::DESKTOP } else { Device::NONE }
    }
}

/// OS-WINMODE-1: what the app's `ui.window` allows and prefers (read with its permissions at every call). The developer decides
/// the mode; no device type does (owner, 12-08). Default: an app that declares nothing, so every window is a `window`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Policy {
    pub app: AppPresentations,
}

impl Policy {
    /// The presentations of app manifest `m`.
    pub fn of(m: &battalion_app_api::Manifest) -> Policy {
        Policy { app: m.ui.as_ref().and_then(|u| u.window.as_ref()).map(|w| w.app_presentations()).unwrap_or_default() }
    }
}

/// OS-WINMODE-1: why this device cannot draw presentation `p` on a window of `kind`, or None when it can. Only the OS shell draws a
/// presentation other than `window`, on the windows it draws itself (`float`). The only refusal is a physical one, with its reason.
fn cannot_draw(p: Presentation, kind: Option<Kind>, os_windows: bool) -> Option<String> {
    if p == Presentation::Window {
        return None;
    }
    if !os_windows {
        return Some(format!("presentation '{}' cannot be shown on this device: it draws no OS windows (a window opens as one of its views)", p.name()));
    }
    if !presents(kind) {
        return Some(format!("presentation '{}' needs a float window (kind \"float\"): only a window the OS draws itself can be shown that way", p.name()));
    }
    None
}

/// OS-WINMODE-1: only a window the shell draws (`float`, a windowed main window) takes a presentation other than `window`.
fn presents(kind: Option<Kind>) -> bool {
    kind == Some(Kind::Float)
}

/// OS-WINMODE-1: the one `os_win_set` the shell may make as the OS (the window's menu): a presentation change and nothing else.
pub fn shell_set_ok(args: &Value) -> bool {
    args.as_object().is_some_and(|o| o.contains_key("presentation") && o.keys().all(|k| matches!(k.as_str(), "wid" | "presentation" | "edge")))
}

/// The answer of one call and the event it causes (to the owning app's frames only).
#[derive(Debug, Clone, PartialEq)]
pub struct Done {
    pub result: Value,
    pub event: Option<Value>,
}

/// A route a `float`/`native` window may load: a path on the app's own origin (`/...`), no scheme, host, backslash, space or
/// control character, at most 2048 bytes.
pub fn route(r: &str) -> Result<String, String> {
    let ok = r.starts_with('/') && !r.starts_with("//") && r.len() <= 2048 && !r.contains('\\') && !r.chars().any(|c| c.is_control() || c.is_whitespace());
    if ok {
        Ok(r.to_string())
    } else {
        Err(format!("route '{r}' is not a path on the app's own origin"))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenArgs {
    key: String,
    kind: Option<Kind>,
    #[serde(default)]
    title: String,
    icon: Option<String>,
    route: Option<String>,
    bounds: Option<Rect>,
    state: Option<WinState>,
    /// WINDOW-MODEL-1: title-bar controls, resize, minimum size, taskbar entry.
    chrome: Option<Chrome>,
    resizable: Option<bool>,
    min_size: Option<Size>,
    taskbar: Option<bool>,
    /// The main window flag: honoured only on an OS-owned open (`call_os`), refused from an app.
    #[serde(default)]
    main: bool,
    /// OS-WINMODE-1 (bos.window 1.1).
    presentation: Option<Presentation>,
    edge: Option<SheetEdge>,
    parent: Option<String>,
}

#[derive(Deserialize)]
struct SetArgs {
    title: Option<String>,
    icon: Option<String>,
    /// `badge: null` clears the badge; an absent badge leaves it.
    #[serde(default, deserialize_with = "present")]
    badge: Option<Option<Badge>>,
    attention: Option<bool>,
    bounds: Option<Rect>,
    /// OS-WINMODE-1 (bos.window 1.1).
    presentation: Option<Presentation>,
    edge: Option<SheetEdge>,
}
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<Badge>>, D::Error> {
    Option::<Badge>::deserialize(d).map(Some)
}

fn arg<T: for<'de> Deserialize<'de>>(cmd: &str, args: &Value) -> Result<T, String> {
    serde_json::from_value(args.clone()).map_err(|e| format!("{cmd}: {e}"))
}

fn wid_of(cmd: &str, app: &str, args: &Value) -> Result<String, String> {
    let wid = args.get("wid").and_then(|w| w.as_str()).ok_or_else(|| format!("{cmd} needs a wid"))?;
    super::access::authorize_wid(app, wid).map_err(|e| e.to_string())?;
    Ok(wid.to_string())
}

fn state_event(w: &Window) -> Value {
    json!({"wid": w.wid, "change": "state", "state": w.state, "bounds": w.bounds})
}

fn find(wm: &Windows, app: &str, wid: &str) -> Result<Option<Window>, String> {
    Ok(wm.list(Some(app)).map_err(|e| e.to_string())?.into_iter().find(|w| w.wid == wid))
}

/// Run window call `cmd` for app `app` (whose manifest `permissions` the caller read just now). `surface` is the area the window
/// lives in (it clamps a restore and gives a snap its halves and quarters).
pub fn call(wm: &Windows, app: &str, permissions: &[String], cmd: &str, args: &Value, surface: Surface) -> Result<Done, String> {
    call_on(wm, app, permissions, cmd, args, surface, true)
}

/// The kind a window is opened as: an OS without its own windows (a phone, `os_windows` false) opens `float` and `native` as a
/// slot view, `inline`. `open` answers this kind (design 2.2).
pub fn kind_used(asked: Option<Kind>, os_windows: bool) -> Option<Kind> {
    kind_on(asked, Device::of(os_windows))
}

/// [`kind_used`] on `device`. UNIFY-1: a host that draws floats but opens no OS windows (a browser) opens `native` as a float.
pub fn kind_on(asked: Option<Kind>, device: Device) -> Option<Kind> {
    match asked {
        Some(Kind::Native) if !device.native && device.floats => Some(Kind::Float),
        Some(Kind::Float | Kind::Native) if !device.floats => Some(Kind::Inline),
        k => k,
    }
}

/// `call` on an OS that has (`os_windows`) or has not (a phone) windows of its own.
pub fn call_on(wm: &Windows, app: &str, permissions: &[String], cmd: &str, args: &Value, surface: Surface, os_windows: bool) -> Result<Done, String> {
    call_with(wm, app, permissions, cmd, args, surface, os_windows, &Policy::default())
}

/// `call_on` under presentation policy `policy` (OS-WINMODE-1).
#[allow(clippy::too_many_arguments)]
pub fn call_with(wm: &Windows, app: &str, permissions: &[String], cmd: &str, args: &Value, surface: Surface, os_windows: bool, policy: &Policy) -> Result<Done, String> {
    call_device(wm, app, permissions, cmd, args, surface, Device::of(os_windows), policy)
}

/// [`call_with`] on `device` (UNIFY-1: the shell table's window bodies pass the host's).
#[allow(clippy::too_many_arguments)]
pub fn call_device(wm: &Windows, app: &str, permissions: &[String], cmd: &str, args: &Value, surface: Surface, device: Device, policy: &Policy) -> Result<Done, String> {
    if !COMMANDS.contains(&cmd) {
        return Err(format!("'{cmd}' is not a window call"));
    }
    super::frame_calls::require(app, permissions, cmd)?;
    call_inner(wm, app, cmd, args, surface, device, false, policy)
}

/// WINDOW-MODEL-1: a window call the OS makes for app `app` (its main window: open, focus, minimize, close, pop out). Every app
/// has a main window, so no `window` permission is asked; `bos:` keys and `main` are allowed here only.
pub fn call_os(wm: &Windows, app: &str, cmd: &str, args: &Value, surface: Surface, os_windows: bool) -> Result<Done, String> {
    call_os_with(wm, app, cmd, args, surface, os_windows, &Policy::default())
}

/// `call_os` under presentation policy `policy` (OS-WINMODE-1): the OS too stays inside what the app and the device allow.
pub fn call_os_with(wm: &Windows, app: &str, cmd: &str, args: &Value, surface: Surface, os_windows: bool, policy: &Policy) -> Result<Done, String> {
    call_os_device(wm, app, cmd, args, surface, Device::of(os_windows), policy)
}

/// [`call_os_with`] on `device`.
pub fn call_os_device(wm: &Windows, app: &str, cmd: &str, args: &Value, surface: Surface, device: Device, policy: &Policy) -> Result<Done, String> {
    if !COMMANDS.contains(&cmd) {
        return Err(format!("'{cmd}' is not a window call"));
    }
    call_inner(wm, app, cmd, args, surface, device, true, policy)
}

/// The size of a windowed or external main window whose app names none (the `app-<id>` window's default).
pub const MAIN_DEFAULT_W: u32 = 1100;
pub const MAIN_DEFAULT_H: u32 = 720;
pub const MAIN_DEFAULT_XY: i64 = 40;

/// WINDOW-MODEL-1: the `os_win_open` arguments of app `app`'s main window from its `ui.window` (`name`: the app's name, the title).
/// FILL-1 (owner 12-12, option a): on every device that draws windows (a desktop and a browser) the main window is its own framed
/// window: `fill` (default) and `windowed` open a float with the full bar (minimize, maximize/restore, close, drag, resize, taskbar
/// entry); `external` is its own OS window where the device has them (a desktop), else a float. A phone keeps its rule (`fill`).
/// Saved geometry for `bos:main` still wins over the size here, as for every window.
pub fn main_open_args(ui: &battalion_app_api::manifest::UiSpec, name: &str) -> Value {
    main_open_args_on(ui, name, Device::DESKTOP)
}

/// [`main_open_args`] on `device`. FILL-1: the window kind no longer depends on desktop vs browser: a `fill` main window is a float
/// on both (`Device::DESKTOP` and `Device::IN_PAGE`), at the manifest's `width`/`height` (else [`MAIN_DEFAULT_W`] x
/// [`MAIN_DEFAULT_H`], kept on the work area by the shell) and `minWidth`/`minHeight`, and it can be maximized. The only device
/// difference left is `external`: an OS window of its own is what a desktop can do and a browser tab cannot, so there it is a float
/// (WEB-PARITY-1). A phone (no floats) keeps `fill`.
pub fn main_open_args_on(ui: &battalion_app_api::manifest::UiSpec, name: &str, device: Device) -> Value {
    use battalion_app_api::manifest::LaunchMode;
    let w = ui.window.clone().unwrap_or_default();
    let kind = match w.launch_mode() {
        LaunchMode::Fill | LaunchMode::Windowed | LaunchMode::External if device.floats && !device.native => Kind::Float,
        LaunchMode::Fill if !device.floats => Kind::Fill,
        LaunchMode::Fill | LaunchMode::Windowed => Kind::Float,
        LaunchMode::External => Kind::Native,
    };
    let mut a = json!({"key": MAIN_KEY, "main": true, "kind": kind, "title": name, "route": format!("/{}", ui.entry.trim_start_matches('/'))});
    // A native window with no position asked is placed on its monitor by the host (`native::default_bounds`).
    let placed = kind == Kind::Float || w.x.is_some() || w.y.is_some();
    if placed {
        let (bw, bh) = (w.width.unwrap_or(MAIN_DEFAULT_W) as f64, w.height.unwrap_or(MAIN_DEFAULT_H) as f64);
        a["bounds"] = json!({"x": w.x.unwrap_or(MAIN_DEFAULT_XY) as f64, "y": w.y.unwrap_or(MAIN_DEFAULT_XY) as f64, "w": bw, "h": bh});
    }
    if let Some(c) = w.chrome {
        a["chrome"] = json!(c);
    }
    if let Some(r) = w.resizable {
        a["resizable"] = json!(r);
    }
    if w.min_width.is_some() || w.min_height.is_some() {
        a["minSize"] = json!({"w": w.min_width.unwrap_or(0) as f64, "h": w.min_height.unwrap_or(0) as f64});
    }
    if let Some(t) = w.taskbar {
        a["taskbar"] = json!(t);
    }
    a
}

#[allow(clippy::too_many_arguments)]
fn call_inner(wm: &Windows, app: &str, cmd: &str, args: &Value, surface: Surface, device: Device, os: bool, policy: &Policy) -> Result<Done, String> {
    let os_windows = device.floats;
    let e = |e: super::windows::WinError| e.to_string();
    let empty = json!({});
    let args = if args.is_null() { &empty } else { args };
    match cmd {
        OPEN => {
            let a: OpenArgs = arg(cmd, args)?;
            if a.key.trim().is_empty() {
                return Err("os_win_open needs a key".into());
            }
            if !os {
                if a.key.starts_with(OS_KEY_PREFIX) {
                    return Err(format!("os_win_open: keys starting '{OS_KEY_PREFIX}' are the OS's (the main window is opened by the OS)"));
                }
                if a.main {
                    return Err("os_win_open: only the OS opens an app's main window".into());
                }
                if a.kind == Some(Kind::Fill) {
                    return Err("os_win_open: 'fill' is the main window's kind; open a float with state 'maximized'".into());
                }
            }
            let route = a.route.as_deref().map(route).transpose()?;
            let kind = kind_on(a.kind, device);
            // OS-WINMODE-1: the presentation: the call's, else the manifest's, else window. A window opened without a kind is
            // checked as the kind it asked for (inline): a presentation needs `kind: "float"`. A preferred one the device cannot
            // draw falls back to window; a requested one is refused with the reason.
            if let Some(why) = a.presentation.and_then(|p| cannot_draw(p, a.kind, os_windows)) {
                return Err(format!("os_win_open: {why}"));
            }
            let (presentation, presentations) = if presents(kind) {
                (resolve(&policy.app, a.presentation)?, policy.app.available())
            } else {
                (Presentation::Window, Vec::new())
            };
            if let Some(parent) = &a.parent {
                if !presentation.blocks() {
                    return Err(format!("os_win_open: a parent is for a modal or sheet, not a {}", presentation.name()));
                }
                super::access::authorize_wid(app, parent).map_err(|e| e.to_string())?;
                find(wm, app, parent)?.ok_or_else(|| format!("os_win_open: no parent window {parent}"))?;
            }
            let spec = OpenSpec { key: a.key, kind, title: a.title, icon: a.icon, route, bounds: a.bounds, state: a.state, monitor: None, main: os && a.main, chrome: a.chrome, resizable: a.resizable, min_size: a.min_size, taskbar: a.taskbar, presentation, edge: a.edge, parent: a.parent, presentations };
            let (w, restored) = wm.open_restored(app, spec, surface).map_err(e)?;
            Ok(Done { result: json!({"wid": w.wid, "kind": w.kind, "state": w.state, "bounds": w.bounds, "restored": restored, "presentation": w.presentation}), event: None })
        }
        CLOSE => {
            let wid = wid_of(cmd, app, args)?;
            wm.close(app, &wid).map_err(e)?;
            Ok(Done { result: Value::Null, event: Some(json!({"wid": wid, "change": "closed"})) })
        }
        MINIMIZE | RESTORE | MAXIMIZE => {
            let wid = wid_of(cmd, app, args)?;
            let state = match cmd {
                MINIMIZE => WinState::Minimized,
                MAXIMIZE => WinState::Maximized,
                _ => WinState::Normal,
            };
            let w = wm.update(app, &wid, Patch { state: Some(state), ..Default::default() }).map_err(e)?;
            Ok(Done { result: json!({"state": w.state}), event: Some(state_event(&w)) })
        }
        FOCUS => {
            let wid = wid_of(cmd, app, args)?;
            // Focus restores a minimized window, then raises it to the top of its surface.
            if find(wm, app, &wid)?.is_some_and(|w| w.state == WinState::Minimized) {
                wm.update(app, &wid, Patch { state: Some(WinState::Normal), ..Default::default() }).map_err(e)?;
            }
            let w = wm.focus(app, &wid).map_err(e)?;
            Ok(Done { result: json!({"state": w.state}), event: Some(json!({"wid": w.wid, "change": "focus", "z": w.z, "state": w.state})) })
        }
        SNAP => {
            let wid = wid_of(cmd, app, args)?;
            let zone: Snap = args
                .get("zone")
                .and_then(|z| serde_json::from_value(z.clone()).ok())
                .ok_or("os_win_snap needs a zone: left, right, tl, tr, bl or br")?;
            let b = snap_box(zone, surface);
            // The shell draws a snapped float from its zone: its own size and place stay, for when it is restored (WINDOW-FITS-2).
            let float = find(wm, app, &wid)?.is_some_and(|w| w.kind == Kind::Float);
            let mut w = wm.update(app, &wid, Patch { state: Some(WinState::Snap(zone)), bounds: (!float).then_some(b), ..Default::default() }).map_err(e)?;
            w.bounds = b;
            Ok(Done { result: json!({"state": w.state, "bounds": w.bounds}), event: Some(state_event(&w)) })
        }
        SET => {
            let wid = wid_of(cmd, app, args)?;
            let a: SetArgs = arg(cmd, args)?;
            let before = find(wm, app, &wid)?;
            if a.bounds.is_some() && before.as_ref().is_some_and(|w| w.kind != Kind::Inline) {
                return Err("os_win_set: bounds are only for an inline window (the OS moves the others)".into());
            }
            // OS-WINMODE-1: a presentation switch, inside the app's list; refused only when this device cannot draw it.
            let presentation = match a.presentation {
                Some(p) => {
                    let w = before.as_ref().ok_or_else(|| format!("no window {wid}"))?;
                    if let Some(why) = cannot_draw(p, Some(w.kind), os_windows) {
                        return Err(format!("os_win_set: {why}"));
                    }
                    Some((resolve(&policy.app, Some(p))?, a.edge))
                }
                None if a.edge.is_some() => return Err("os_win_set: edge goes with presentation 'sheet'".into()),
                None => None,
            };
            let moved = a.bounds.is_some();
            let w = wm.update(app, &wid, Patch { title: a.title, icon: a.icon, badge: a.badge, attention: a.attention, bounds: a.bounds, presentation, ..Default::default() }).map_err(e)?;
            let event = if presentation.is_some() {
                let mut ev = json!({"wid": w.wid, "change": "presentation", "presentation": w.presentation});
                if let Some(edge) = w.edge {
                    ev["edge"] = json!(edge);
                }
                Some(ev)
            } else {
                moved.then(|| state_event(&w))
            };
            Ok(Done { result: Value::Null, event })
        }
        LIST => {
            let v = wm.list(Some(app)).map_err(e)?;
            Ok(Done { result: serde_json::to_value(v).map_err(|e| e.to_string())?, event: None })
        }
        _ => unreachable!("checked above"),
    }
}

/// WM-8: the OS (the shell, never an app) moves or resizes a `float` window it draws: drag, resize edge, snap-off. A side that
/// changed is clamped to `surface` (the work area of the main window); one that did not is kept, though a small surface only shows
/// part of it (WINDOW-FITS-2). The window goes back to `normal`. Any other kind is refused.
pub fn shell_bounds(wm: &Windows, app: &str, wid: &str, bounds: Rect, surface: Surface) -> Result<Done, String> {
    super::access::authorize_wid(app, wid).map_err(|e| e.to_string())?;
    let w = find(wm, app, wid)?.ok_or_else(|| format!("no window {wid}"))?;
    if w.kind != Kind::Float {
        return Err(format!("window {wid} is not a float window (the OS moves only those here)"));
    }
    if !w.resizable && (bounds.w != w.bounds.w || bounds.h != w.bounds.h) {
        return Err(format!("window {wid} is not resizable"));
    }
    // WINDOW-MODEL-1: never under the window's own minimum size.
    let bounds = match w.min_size {
        Some(m) => Rect { w: bounds.w.max(m.w), h: bounds.h.max(m.h), ..bounds },
        None => bounds,
    };
    let on = battalion_app_api::geometry::grip_box(bounds, surface);
    let side = |own: f64, asked: f64, on: f64| if asked == own { own } else { on };
    let b = Rect { x: side(w.bounds.x, bounds.x, on.x), y: side(w.bounds.y, bounds.y, on.y), w: side(w.bounds.w, bounds.w, on.w), h: side(w.bounds.h, bounds.h, on.h) };
    let w = wm.update(app, wid, Patch { state: Some(WinState::Normal), bounds: Some(b), ..Default::default() }).map_err(|e| e.to_string())?;
    Ok(Done { result: json!({"state": w.state, "bounds": w.bounds}), event: Some(state_event(&w)) })
}

/// WM-8 (owner 11-28): "Pop out to its own window": the `os_win_open` arguments that turn float `w` into a native window with the
/// same key, route, title and icon (the size it had is kept through the saved `(app, key)` geometry). Only a float pops out.
/// WINDOW-MODEL-1: an app's main window (fill or windowed) pops out too, unless its chrome says no, and stays the main window.
pub fn pop_out_args(w: &Window) -> Result<Value, String> {
    if w.kind != Kind::Float && !(w.main && w.kind == Kind::Fill) {
        return Err(format!("window {} is not a float window", w.wid));
    }
    if w.chrome.pop_out == Some(false) {
        return Err(format!("window {} does not pop out (its chrome.popOut is off)", w.wid));
    }
    let mut a = json!({"key": w.key, "kind": "native", "title": w.title, "icon": w.icon, "route": w.route.clone().unwrap_or_else(|| "/".into())});
    if w.main {
        a["main"] = json!(true);
        a["chrome"] = json!(w.chrome);
        a["resizable"] = json!(w.resizable);
        a["taskbar"] = json!(w.taskbar);
        if let Some(m) = w.min_size {
            a["minSize"] = json!(m);
        }
    }
    Ok(a)
}

/// WM-8: close float `wid` of `app` and return what to open as its native window (see `pop_out_args`) and the `closed` event.
pub fn pop_out(wm: &Windows, app: &str, wid: &str) -> Result<(Value, Done), String> {
    super::access::authorize_wid(app, wid).map_err(|e| e.to_string())?;
    let w = find(wm, app, wid)?.ok_or_else(|| format!("no window {wid}"))?;
    let args = pop_out_args(&w)?;
    wm.close(app, wid).map_err(|e| e.to_string())?;
    Ok((args, Done { result: Value::Null, event: Some(json!({"wid": wid, "change": "closed"})) }))
}

/// WIN-POPIN-1: the mirror of `pop_out_args`: the `os_win_open` arguments that turn native window `w` back into the in-OS float with
/// the same key, route, title and icon (its size is the one saved for `(app, key)`). Only a native window that is not the app's main
/// window comes back this way; a main window reopens from its manifest (`main_open_args`), so the caller asks `w.main`.
pub fn pop_in_args(w: &Window) -> Result<Value, String> {
    if w.kind != Kind::Native {
        return Err(format!("window {} is not popped out (it is not a native window)", w.wid));
    }
    Ok(json!({"key": w.key, "kind": "float", "title": w.title, "icon": w.icon, "route": w.route.clone().unwrap_or_else(|| "/".into())}))
}

/// WIN-POPIN-1: close native window `wid` of `app` (as a table entry: the host closes the OS window) and return the window as it was,
/// what to open in its place (`pop_in_args`, or `None` for a main window, which reopens from its manifest) and the `closed` event.
/// The app is not stopped: only the window goes (closing a main window by hand is Exit; docking it back is not).
pub fn pop_in(wm: &Windows, app: &str, wid: &str) -> Result<(Window, Option<Value>, Done), String> {
    super::access::authorize_wid(app, wid).map_err(|e| e.to_string())?;
    let w = find(wm, app, wid)?.ok_or_else(|| format!("no window {wid}"))?;
    let args = pop_in_args(&w)?;
    wm.close(app, wid).map_err(|e| e.to_string())?;
    Ok((w.clone(), (!w.main).then_some(args), Done { result: Value::Null, event: Some(json!({"wid": wid, "change": "closed"})) }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::windows::WindowSettings;
    use crate::paths::Paths;

    const BIG: Surface = Surface { x: 0.0, y: 0.0, w: 2000.0, h: 1200.0 };
    fn win() -> Vec<String> {
        vec!["window".into()]
    }
    fn start(p: &Paths) -> Windows {
        Windows::start(p.clone(), WindowSettings { save_debounce_ms: 10_000, ..Default::default() })
    }
    fn open(wm: &Windows, app: &str, key: &str) -> Value {
        call(wm, app, &win(), OPEN, &json!({"key": key, "title": "Chat", "bounds": {"x": 50, "y": 60, "w": 700, "h": 500}}), BIG).unwrap().result
    }

    fn lab() -> Policy {
        use battalion_app_api::presentation::ALL;
        Policy { app: AppPresentations { allowed: ALL.to_vec(), preferred: None } }
    }
    fn open_as(wm: &Windows, policy: &Policy, args: Value) -> Result<Value, String> {
        call_with(wm, "aa", &win(), OPEN, &args, BIG, true, policy).map(|d| d.result)
    }
    fn set_as(wm: &Windows, policy: &Policy, args: Value) -> Result<Done, String> {
        call_with(wm, "aa", &win(), SET, &args, BIG, true, policy)
    }

    /// OS-WINMODE-1: an app that declares no presentations keeps today's window; asking for another is refused by name.
    #[test]
    fn winmode_an_app_without_presentations_stays_a_window() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        let r = call(&wm, "aa", &win(), OPEN, &json!({"key": "f", "kind": "float"}), BIG).unwrap().result;
        assert_eq!(r["presentation"], "window");
        let err = call(&wm, "aa", &win(), OPEN, &json!({"key": "m", "kind": "float", "presentation": "modal"}), BIG).unwrap_err();
        assert!(err.contains("does not list 'modal'"), "{err}");
        let wid = r["wid"].as_str().unwrap();
        let err = call(&wm, "aa", &win(), SET, &json!({"wid": wid, "presentation": "sheet"}), BIG).unwrap_err();
        assert!(err.contains("does not list 'sheet'"), "{err}");
        let listed = serde_json::to_value(wm.list(Some("aa")).unwrap()).unwrap();
        assert!(listed[0].get("presentation").is_none() && listed[0].get("presentations").is_none(), "nothing new on the wire: {listed}");
    }

    /// OS-WINMODE-1: switching modes: the window record follows, the app's frames get a `presentation` event.
    #[test]
    fn winmode_switching_presentation_updates_the_window_and_tells_the_app() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        let p = lab();
        let r = open_as(&wm, &p, json!({"key": "lab", "kind": "float"})).unwrap();
        assert_eq!(r["presentation"], "window", "the desktop default");
        let wid = r["wid"].as_str().unwrap();
        for (mode, edge) in [("modal", None), ("sheet", Some("left")), ("fullscreen", None), ("overlay", None), ("window", None)] {
            let mut a = json!({"wid": wid, "presentation": mode});
            if let Some(e) = edge {
                a["edge"] = json!(e);
            }
            let done = set_as(&wm, &p, a).unwrap();
            let ev = done.event.unwrap();
            assert_eq!((ev["change"].as_str(), ev["presentation"].as_str()), (Some("presentation"), Some(mode)));
            assert_eq!(ev.get("edge").and_then(Value::as_str), edge);
            let w = wm.list(Some("aa")).unwrap().into_iter().find(|w| w.wid == wid).unwrap();
            assert_eq!(w.presentation.name(), mode);
            assert_eq!(w.presentations.len(), 5);
        }
        // A sheet without an edge slides in from the bottom; an edge alone is refused.
        set_as(&wm, &p, json!({"wid": wid, "presentation": "sheet"})).unwrap();
        assert_eq!(wm.list(Some("aa")).unwrap()[0].edge, Some(SheetEdge::Bottom));
        assert!(set_as(&wm, &p, json!({"wid": wid, "edge": "top"})).unwrap_err().contains("edge goes with"));
    }

    /// OS-WINMODE-1 (owner 12-08): the developer decides: the call, else the manifest's preference, else window. No device default.
    #[test]
    fn winmode_the_developer_decides_never_the_device() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        assert_eq!(open_as(&wm, &lab(), json!({"key": "plain", "kind": "float"})).unwrap()["presentation"], "window", "nothing set: window");
        let pref = Policy { app: AppPresentations { allowed: vec![Presentation::Window, Presentation::Overlay], preferred: Some(Presentation::Overlay) } };
        assert_eq!(open_as(&wm, &pref, json!({"key": "o", "kind": "float"})).unwrap()["presentation"], "overlay", "the manifest's preference");
        assert_eq!(open_as(&wm, &pref, json!({"key": "w", "kind": "float", "presentation": "window"})).unwrap()["presentation"], "window", "the call wins");
        let w = wm.list(Some("aa")).unwrap().into_iter().find(|w| w.key == "o").unwrap();
        assert_eq!(w.presentations, vec![Presentation::Window, Presentation::Overlay]);
    }

    /// OS-WINMODE-1: the only refusal besides the app's list is physical: a device that draws no OS windows (a phone) says why.
    #[test]
    fn winmode_a_device_without_os_windows_refuses_with_the_reason() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        let err = call_with(&wm, "aa", &win(), OPEN, &json!({"key": "m", "kind": "float", "presentation": "modal"}), BIG, false, &lab()).unwrap_err();
        assert!(err.contains("cannot be shown on this device: it draws no OS windows"), "{err}");
        // Without a presentation it opens as before (a view), and a later switch is refused with the same reason.
        let r = call_with(&wm, "aa", &win(), OPEN, &json!({"key": "v", "kind": "float"}), BIG, false, &lab()).unwrap().result;
        assert_eq!((r["kind"].as_str(), r["presentation"].as_str()), (Some("inline"), Some("window")));
        let err = call_with(&wm, "aa", &win(), SET, &json!({"wid": r["wid"], "presentation": "sheet"}), BIG, false, &lab()).unwrap_err();
        assert!(err.contains("draws no OS windows"), "{err}");
        assert!(call_with(&wm, "aa", &win(), SET, &json!({"wid": r["wid"], "presentation": "window"}), BIG, false, &lab()).is_ok());
    }

    /// OS-WINMODE-1: a modal over a window of the same app; never over another app's, never for a plain window, never inline.
    #[test]
    fn winmode_a_modal_opens_over_its_parent_window() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        let p = lab();
        let parent = open_as(&wm, &p, json!({"key": "main", "kind": "float"})).unwrap()["wid"].as_str().unwrap().to_string();
        let m = open_as(&wm, &p, json!({"key": "dlg", "kind": "float", "presentation": "modal", "parent": parent})).unwrap();
        assert_eq!(m["presentation"], "modal");
        let w = wm.list(Some("aa")).unwrap().into_iter().find(|w| w.key == "dlg").unwrap();
        assert_eq!(w.parent.as_deref(), Some(parent.as_str()));
        let theirs = call(&wm, "bb", &win(), OPEN, &json!({"key": "x", "kind": "float"}), BIG).unwrap().result["wid"].as_str().unwrap().to_string();
        assert!(open_as(&wm, &p, json!({"key": "d2", "kind": "float", "presentation": "modal", "parent": theirs})).unwrap_err().contains("may not act"));
        assert!(open_as(&wm, &p, json!({"key": "d3", "kind": "float", "presentation": "overlay", "parent": parent})).unwrap_err().contains("a parent is for a modal or sheet"));
        assert!(open_as(&wm, &p, json!({"key": "d4", "kind": "float", "presentation": "modal", "parent": "w-aa-99"})).unwrap_err().contains("no parent window"));
        assert!(open_as(&wm, &p, json!({"key": "d5", "presentation": "modal"})).unwrap_err().contains("needs a float window"));
    }

    /// OS-WINMODE-1: the shell's os_win_set is a presentation change only.
    #[test]
    fn winmode_the_shell_sets_only_a_presentation() {
        assert!(shell_set_ok(&json!({"wid": "w-aa-1", "presentation": "modal"})));
        assert!(shell_set_ok(&json!({"wid": "w-aa-1", "presentation": "sheet", "edge": "left"})));
        assert!(!shell_set_ok(&json!({"wid": "w-aa-1", "presentation": "modal", "title": "x"})));
        assert!(!shell_set_ok(&json!({"wid": "w-aa-1", "badge": null})));
        assert!(!shell_set_ok(&json!(null)));
    }

    #[test]
    fn a_phone_opens_native_as_a_slot_view_and_says_so() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        let r = call_on(&wm, "aa", &win(), OPEN, &json!({"key": "n", "kind": "native", "route": "/s"}), BIG, false).unwrap().result;
        assert_eq!(r["kind"], "inline");
        let r = call_on(&wm, "aa", &win(), OPEN, &json!({"key": "m", "kind": "native", "route": "/s"}), BIG, true).unwrap().result;
        assert_eq!(r["kind"], "native");
    }

    #[test]
    fn app_a_cannot_touch_bs_wid() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        let theirs = open(&wm, "bb", "k")["wid"].as_str().unwrap().to_string();
        for cmd in [CLOSE, MINIMIZE, RESTORE, MAXIMIZE, FOCUS, SET] {
            let err = call(&wm, "aa", &win(), cmd, &json!({"wid": theirs, "title": "x"}), BIG).unwrap_err();
            assert!(err.contains("may not act"), "{cmd}: {err}");
        }
        assert!(call(&wm, "aa", &win(), SNAP, &json!({"wid": theirs, "zone": "left"}), BIG).is_err());
        // A's list shows none of B's windows; B's window is untouched.
        assert_eq!(call(&wm, "aa", &win(), LIST, &json!({}), BIG).unwrap().result, json!([]));
        let b = wm.list(Some("bb")).unwrap();
        assert_eq!((b.len(), b[0].state, b[0].title.as_str()), (1, WinState::Normal, "Chat"));
    }

    #[test]
    fn every_call_is_refused_without_the_window_permission() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        for cmd in COMMANDS {
            let err = call(&wm, "aa", &["network".to_string()], cmd, &json!({"key": "k", "wid": "w-aa-1"}), BIG).unwrap_err();
            assert!(err.contains("'window' permission"), "{cmd}: {err}");
        }
        assert!(wm.list(None).unwrap().is_empty(), "nothing was opened");
        assert!(call(&wm, "aa", &win(), "os_win_exit", &json!({}), BIG).is_err());
    }

    #[test]
    fn the_same_key_focuses_the_open_window_instead_of_a_duplicate() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        let a = open(&wm, "aa", "session.1");
        open(&wm, "aa", "session.2");
        let again = open(&wm, "aa", "session.1");
        assert_eq!(again["wid"], a["wid"]);
        assert_eq!(again["restored"], false);
        let list = call(&wm, "aa", &win(), LIST, &Value::Null, BIG).unwrap().result;
        assert_eq!(list.as_array().unwrap().len(), 2);
        assert_eq!(list[1]["wid"], a["wid"], "the focused one is on top");
    }

    #[test]
    fn saved_state_wins_over_the_given_bounds() {
        let d = tempfile::tempdir().unwrap();
        let p = Paths::new(d.path());
        let wm = start(&p);
        let w = open(&wm, "aa", "k");
        assert_eq!(w["restored"], false);
        let wid = w["wid"].as_str().unwrap();
        let moved = json!({"x": 300, "y": 200, "w": 640, "h": 480});
        let done = call(&wm, "aa", &win(), SET, &json!({"wid": wid, "bounds": moved}), BIG).unwrap();
        assert_eq!(done.event.unwrap()["change"], "state");
        call(&wm, "aa", &win(), MAXIMIZE, &json!({"wid": wid}), BIG).unwrap();
        wm.flush().unwrap();
        // A fresh OS run: the saved bounds and state come back, not the ones the call gives.
        let wm2 = start(&p);
        let r = open(&wm2, "aa", "k");
        assert_eq!(r["restored"], true);
        assert_eq!(r["bounds"], json!({"x": 300.0, "y": 200.0, "w": 640.0, "h": 480.0}));
        assert_eq!(r["state"], "maximized");
    }

    #[test]
    fn state_calls_answer_and_tell_the_owning_app() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        let wid = open(&wm, "aa", "k")["wid"].as_str().unwrap().to_string();
        let m = call(&wm, "aa", &win(), MINIMIZE, &json!({"wid": wid}), BIG).unwrap();
        assert_eq!(m.result, json!({"state": "minimized"}));
        assert_eq!(m.event.as_ref().unwrap()["change"], "state");
        // Focus restores a minimized window.
        let f = call(&wm, "aa", &win(), FOCUS, &json!({"wid": wid}), BIG).unwrap();
        assert_eq!(f.result, json!({"state": "normal"}));
        assert_eq!(f.event.as_ref().unwrap()["change"], "focus");
        let s = call(&wm, "aa", &win(), SNAP, &json!({"wid": wid, "zone": "tr"}), BIG).unwrap();
        assert_eq!(s.result, json!({"state": {"snap": "tr"}, "bounds": {"x": 1000.0, "y": 0.0, "w": 1000.0, "h": 600.0}}));
        assert!(call(&wm, "aa", &win(), SNAP, &json!({"wid": wid, "zone": "middle"}), BIG).is_err());
        let c = call(&wm, "aa", &win(), CLOSE, &json!({"wid": wid}), BIG).unwrap();
        assert_eq!(c.event, Some(json!({"wid": wid, "change": "closed"})));
        assert!(wm.list(Some("aa")).unwrap().is_empty());
    }

    #[test]
    fn routes_stay_on_the_apps_origin_and_bounds_are_only_for_inline() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        for bad in ["https://evil.example/x", "//evil.example", "session/1", "/a b", "/a\\b", "javascript:alert(1)"] {
            assert!(call(&wm, "aa", &win(), OPEN, &json!({"key": "n", "kind": "native", "route": bad}), BIG).is_err(), "{bad}");
        }
        let n = call(&wm, "aa", &win(), OPEN, &json!({"key": "n", "kind": "native", "route": "/session/1?x=2"}), BIG).unwrap().result;
        let err = call(&wm, "aa", &win(), SET, &json!({"wid": n["wid"], "bounds": {"x": 0, "y": 0, "w": 400, "h": 300}}), BIG).unwrap_err();
        assert!(err.contains("only for an inline"), "{err}");
        assert!(call(&wm, "aa", &win(), SET, &json!({"wid": n["wid"], "title": "T", "badge": {"count": 2}}), BIG).unwrap().event.is_none());
        assert!(call(&wm, "aa", &win(), OPEN, &json!({"key": " "}), BIG).is_err());
    }

    fn float(wm: &Windows, app: &str, key: &str) -> String {
        let r = call(wm, app, &win(), OPEN, &json!({"key": key, "kind": "float", "route": "/s/1", "title": "S", "bounds": {"x": 100, "y": 80, "w": 600, "h": 400}}), BIG).unwrap().result;
        assert_eq!(r["kind"], "float");
        r["wid"].as_str().unwrap().to_string()
    }

    #[test]
    fn a_float_opens_once_and_the_same_key_focuses_it() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        let a = float(&wm, "aa", "session.1");
        let again = call(&wm, "aa", &win(), OPEN, &json!({"key": "session.1", "kind": "float", "route": "/s/1"}), BIG).unwrap().result;
        assert_eq!(again["wid"].as_str(), Some(a.as_str()));
        assert_eq!(again["restored"], false);
        assert_eq!(wm.list(Some("aa")).unwrap().len(), 1);
        // A phone opens it as a slot view.
        let p = call_on(&wm, "aa", &win(), OPEN, &json!({"key": "f2", "kind": "float", "route": "/s"}), BIG, false).unwrap().result;
        assert_eq!(p["kind"], "inline");
    }

    #[test]
    fn a_minimized_float_restores_at_the_same_bounds() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        let wid = float(&wm, "aa", "k");
        let moved = shell_bounds(&wm, "aa", &wid, Rect { x: 220.0, y: 140.0, w: 700.0, h: 450.0 }, BIG).unwrap();
        assert_eq!(moved.event.unwrap()["change"], "state");
        call(&wm, "aa", &win(), MINIMIZE, &json!({"wid": wid}), BIG).unwrap();
        let w = &wm.list(Some("aa")).unwrap()[0];
        assert_eq!(w.state, WinState::Minimized, "kept alive in the table, listed for the taskbar");
        let f = call(&wm, "aa", &win(), FOCUS, &json!({"wid": wid}), BIG).unwrap();
        assert_eq!(f.result, json!({"state": "normal"}));
        let w = &wm.list(Some("aa")).unwrap()[0];
        assert_eq!(w.bounds, Rect { x: 220.0, y: 140.0, w: 700.0, h: 450.0 });
    }

    #[test]
    fn the_os_moves_only_floats_and_only_the_named_apps() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        let small = Rect { x: 0.0, y: 0.0, w: 400.0, h: 300.0 };
        let theirs = float(&wm, "bb", "k");
        assert!(shell_bounds(&wm, "aa", &theirs, small, BIG).unwrap_err().contains("may not act"));
        assert!(pop_out(&wm, "aa", &theirs).unwrap_err().contains("may not act"));
        let n = call(&wm, "aa", &win(), OPEN, &json!({"key": "n", "kind": "native", "route": "/n"}), BIG).unwrap().result;
        let nw = n["wid"].as_str().unwrap();
        assert!(shell_bounds(&wm, "aa", nw, small, BIG).is_err());
        assert!(pop_out(&wm, "aa", nw).is_err());
        // An app still may not set a float's bounds itself: the OS moves it.
        let mine = float(&wm, "aa", "f");
        assert!(call(&wm, "aa", &win(), SET, &json!({"wid": mine, "bounds": {"x": 0, "y": 0, "w": 400, "h": 300}}), BIG).is_err());
        // Off-surface bounds are clamped back onto the work area.
        let b = shell_bounds(&wm, "aa", &mine, Rect { x: 5000.0, y: 5000.0, w: 9000.0, h: 9000.0 }, BIG).unwrap().result;
        assert!(b["bounds"]["w"].as_f64().unwrap() <= 2000.0 && b["bounds"]["y"].as_f64().unwrap() < 1200.0, "{b}");
    }

    // WINDOW-FITS-2: what the shell tells the table on a small screen never cuts the window's own size.
    #[test]
    fn a_float_moved_or_snapped_on_a_small_surface_keeps_its_own_size() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        let small = Surface::sized(1024.0, 700.0);
        let a = main_open_args(&ui(json!({"width": 1100, "height": 760, "minWidth": 600, "minHeight": 400})), "Writer");
        let wid = call_os(&wm, "aa", OPEN, &a, small, true).unwrap().result["wid"].as_str().unwrap().to_string();
        let bounds = || wm.list(Some("aa")).unwrap()[0].bounds;
        assert_eq!(bounds(), Rect { x: 40.0, y: 40.0, w: 1100.0, h: 760.0 });
        shell_bounds(&wm, "aa", &wid, Rect { x: -300.0, y: 50.0, w: 1100.0, h: 760.0 }, small).unwrap();
        assert_eq!(bounds(), Rect { x: -300.0, y: 50.0, w: 1100.0, h: 760.0 }, "moved past the left edge: it stays there");
        let snapped = call_os(&wm, "aa", SNAP, &json!({"wid": wid, "zone": "left"}), small, true).unwrap().result;
        assert_eq!(snapped["bounds"]["w"], 512.0, "the answer is the box it is shown at");
        call_os(&wm, "aa", RESTORE, &json!({"wid": wid}), small, true).unwrap();
        assert_eq!(bounds(), Rect { x: -300.0, y: 50.0, w: 1100.0, h: 760.0 }, "restored after a snap");
        shell_bounds(&wm, "aa", &wid, Rect { x: 0.0, y: 50.0, w: 700.0, h: 760.0 }, small).unwrap();
        assert_eq!(bounds(), Rect { x: 0.0, y: 50.0, w: 700.0, h: 760.0 }, "a width chosen there is kept");
    }

    #[test]
    fn pop_out_closes_the_float_and_asks_for_a_native_window_with_the_same_key_and_route() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        let wid = float(&wm, "aa", "session.7");
        let (args, done) = pop_out(&wm, "aa", &wid).unwrap();
        assert_eq!(done.event, Some(json!({"wid": wid, "change": "closed"})));
        assert!(wm.list(Some("aa")).unwrap().is_empty());
        let n = call(&wm, "aa", &win(), OPEN, &args, BIG).unwrap().result;
        assert_eq!(n["kind"], "native");
        assert_eq!(n["restored"], true);
        assert_eq!(n["bounds"]["w"], 600.0, "the size the float had");
        let w = &wm.list(Some("aa")).unwrap()[0];
        assert_eq!((w.key.as_str(), w.route.as_deref()), ("session.7", Some("/s/1")));
    }

    #[test]
    fn pop_in_returns_a_popped_out_window_to_a_float_with_the_same_key_route_and_size() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        let wid = float(&wm, "aa", "session.7");
        let (args, _) = pop_out(&wm, "aa", &wid).unwrap();
        let n = call(&wm, "aa", &win(), OPEN, &args, BIG).unwrap().result;
        let nwid = n["wid"].as_str().unwrap().to_string();
        let (before, args, done) = pop_in(&wm, "aa", &nwid).unwrap();
        assert_eq!(done.event, Some(json!({"wid": nwid, "change": "closed"})));
        assert_eq!(before.kind, Kind::Native);
        assert!(wm.list(Some("aa")).unwrap().is_empty(), "the native window left the table");
        let f = call(&wm, "aa", &win(), OPEN, &args.unwrap(), BIG).unwrap().result;
        assert_eq!(f["kind"], "float");
        assert_eq!(f["bounds"]["w"], 600.0, "the size the window had");
        let w = &wm.list(Some("aa")).unwrap()[0];
        assert_eq!((w.key.as_str(), w.route.as_deref(), w.title.as_str()), ("session.7", Some("/s/1"), "S"));
    }

    #[test]
    fn pop_in_of_a_window_that_is_not_popped_out_is_a_clear_error() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        let f = float(&wm, "aa", "k");
        assert!(pop_in(&wm, "aa", &f).unwrap_err().contains("not popped out"));
        assert_eq!(wm.list(Some("aa")).unwrap().len(), 1, "the float stays");
        assert!(pop_in(&wm, "aa", "w-aa-99").unwrap_err().contains("no window"));
        let theirs = float(&wm, "bb", "k");
        assert!(pop_in(&wm, "aa", &theirs).unwrap_err().contains("may not act"));
    }

    #[test]
    fn floats_close_when_their_app_stops() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        let f = float(&wm, "aa", "k");
        float(&wm, "bb", "k");
        let gone: Vec<String> = wm.app_stopped("aa").unwrap().into_iter().map(|w| w.wid).collect();
        assert_eq!(gone, vec![f]);
        assert_eq!(wm.list(None).unwrap().len(), 1);
    }

    // ---- WINDOW-MODEL-1: one window model ----

    fn ui(window: Value) -> battalion_app_api::manifest::UiSpec {
        serde_json::from_value(json!({"entry": "ui/index.html", "window": window})).unwrap()
    }

    #[test]
    fn the_main_window_is_a_window_like_any_other() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        // Nothing set (FILL-1): its own framed window (a float with the full bar), a taskbar entry, opened by the OS without the
        // `window` permission.
        let r = call_os(&wm, "aa", OPEN, &main_open_args(&ui(json!(null)), "Aa"), BIG, true).unwrap().result;
        assert_eq!(r["kind"], "float");
        let w = wm.list(Some("aa")).unwrap().remove(0);
        assert!(w.main && w.taskbar && w.key == MAIN_KEY && w.route.as_deref() == Some("/ui/index.html"));
        assert_eq!((w.chrome.minimize, w.chrome.maximize, w.chrome.close), (Some(true), Some(true), Some(true)));
        // Minimize and restore it through the same calls as any window.
        let wid = json!({"wid": w.wid});
        assert_eq!(call_os(&wm, "aa", MINIMIZE, &wid, BIG, true).unwrap().result["state"], "minimized");
        assert_eq!(call_os(&wm, "aa", FOCUS, &wid, BIG, true).unwrap().result["state"], "normal");
        // The app stopping keeps it (its view says the app stopped, with Retry), but closes a native child.
        call(&wm, "aa", &win(), OPEN, &json!({"key": "n", "kind": "native", "route": "/s"}), BIG).unwrap();
        let gone = wm.app_stopped("aa").unwrap();
        assert_eq!(gone.iter().map(|w| w.key.as_str()).collect::<Vec<_>>(), ["n"]);
        assert_eq!(wm.list(Some("aa")).unwrap().len(), 1);
    }

    #[test]
    fn windowed_and_external_main_windows_take_the_manifest_options() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        let a = main_open_args(&ui(json!({"mode": "windowed", "width": 900, "height": 600, "minWidth": 500, "minHeight": 400, "chrome": {"maximize": false}, "taskbar": false})), "Files");
        let r = call_os(&wm, "aa", OPEN, &a, BIG, true).unwrap().result;
        assert_eq!((r["kind"].as_str(), r["bounds"]["w"].as_f64(), r["bounds"]["x"].as_f64()), (Some("float"), Some(900.0), Some(40.0)));
        let w = wm.list(Some("aa")).unwrap().remove(0);
        assert_eq!((w.chrome.minimize, w.chrome.maximize, w.chrome.close, w.taskbar), (Some(true), Some(false), Some(true), false));
        // The OS keeps it at its minimum size when the person resizes it.
        let b = shell_bounds(&wm, "aa", &w.wid, Rect { x: 0.0, y: 0.0, w: 100.0, h: 100.0 }, BIG).unwrap().result;
        assert_eq!((b["bounds"]["w"].as_f64(), b["bounds"]["h"].as_f64()), (Some(500.0), Some(400.0)));
        let e = main_open_args(&ui(json!({"mode": "external"})), "X");
        assert_eq!((e["kind"].as_str(), e.get("bounds")), (Some("native"), None), "a native main window is placed by the host");
    }

    #[test]
    fn a_fill_main_window_is_its_own_framed_window_on_desktop_and_browser() {
        // FILL-1 (owner 12-12, option a): Writer (fill, the default) is its own window on the desktop AND in the browser: a float at
        // the manifest's size with minimize, maximize/restore, close, drag and resize. A phone keeps its rule (fill).
        for device in [Device::DESKTOP, Device::IN_PAGE] {
            let d = tempfile::tempdir().unwrap();
            let wm = start(&Paths::new(d.path()));
            let writer = ui(json!({"width": 1100, "height": 760, "minWidth": 600, "minHeight": 400}));
            let a = main_open_args_on(&writer, "Writer", device);
            let r = call_os_device(&wm, "writer", OPEN, &a, BIG, device, &Policy::default()).unwrap().result;
            assert_eq!((r["kind"].as_str(), r["bounds"]["w"].as_f64(), r["bounds"]["h"].as_f64()), (Some("float"), Some(1100.0), Some(760.0)), "{device:?}");
            let w = wm.list(Some("writer")).unwrap().remove(0);
            assert!(w.main && w.taskbar && w.resizable, "{device:?}");
            assert_eq!((w.chrome.minimize, w.chrome.maximize, w.chrome.close), (Some(true), Some(true), Some(true)), "{device:?}");
            let b = shell_bounds(&wm, "writer", &w.wid, Rect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 }, BIG).unwrap().result;
            assert_eq!((b["bounds"]["w"].as_f64(), b["bounds"]["h"].as_f64()), (Some(600.0), Some(400.0)), "the manifest's minimum, {device:?}");
            let wid = json!({"wid": w.wid});
            let run = |cmd: &str| call_os_device(&wm, "writer", cmd, &wid, BIG, device, &Policy::default()).unwrap().result;
            assert_eq!(run(MAXIMIZE)["state"], "maximized");
            assert_eq!(run(RESTORE)["state"], "normal");
            assert_eq!(run(MINIMIZE)["state"], "minimized");
            assert_eq!(run(FOCUS)["state"], "normal");
            // No size in the manifest: the default box (the shell keeps it on the work area).
            let none = main_open_args_on(&ui(json!(null)), "Aa", device);
            assert_eq!((none["kind"].as_str(), none["bounds"]["w"].as_f64(), none["bounds"]["h"].as_f64()), (Some("float"), Some(MAIN_DEFAULT_W as f64), Some(MAIN_DEFAULT_H as f64)));
            assert_eq!(main_open_args_on(&ui(json!({"mode": "windowed"})), "X", device)["kind"], "float");
        }
        // External: an OS window of its own on the desktop (a browser tab has none), a float in the page.
        assert_eq!(main_open_args_on(&ui(json!({"mode": "external"})), "X", Device::DESKTOP)["kind"], "native");
        assert_eq!(main_open_args_on(&ui(json!({"mode": "external"})), "X", Device::IN_PAGE)["kind"], "float");
        assert!(main_open_args_on(&ui(json!({"mode": "external"})), "X", Device::IN_PAGE).get("bounds").is_some());
        // A phone: unchanged.
        assert_eq!(main_open_args_on(&ui(json!({"width": 1100, "height": 760})), "Writer", Device::NONE)["kind"], "fill");
        assert_eq!(main_open_args_on(&ui(json!({"mode": "windowed"})), "X", Device::NONE)["kind"], "float");
    }

    #[test]
    fn an_app_never_opens_or_fakes_a_main_or_fill_window() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        for args in [json!({"key": "bos:main"}), json!({"key": "bos:x"}), json!({"key": "k", "main": true}), json!({"key": "k", "kind": "fill"})] {
            assert!(call(&wm, "aa", &win(), OPEN, &args, BIG).is_err(), "{args}");
        }
        assert!(wm.list(Some("aa")).unwrap().is_empty());
        // A child window takes chrome, resize and taskbar options too.
        call(&wm, "aa", &win(), OPEN, &json!({"key": "k", "kind": "float", "chrome": {"close": false}, "resizable": false, "taskbar": false}), BIG).unwrap();
        let w = wm.list(Some("aa")).unwrap().remove(0);
        assert_eq!((w.main, w.chrome.close, w.chrome.minimize, w.resizable, w.taskbar), (false, Some(false), Some(true), false, false));
        assert!(shell_bounds(&wm, "aa", &w.wid, Rect { x: 0.0, y: 0.0, w: 999.0, h: 999.0 }, BIG).unwrap_err().contains("not resizable"));
    }

    #[test]
    fn a_fill_main_window_pops_out_and_stays_the_main_window() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        // "Where the app allows it": a fill main window pops out when its app turns `chrome.popOut` on.
        call_os(&wm, "aa", OPEN, &main_open_args(&ui(json!({"chrome": {"popOut": true}})), "Aa"), BIG, true).unwrap();
        let w = wm.list(Some("aa")).unwrap().remove(0);
        let (args, _) = pop_out(&wm, "aa", &w.wid).unwrap();
        assert_eq!((args["kind"].as_str(), args["key"].as_str(), args["main"].as_bool()), (Some("native"), Some(MAIN_KEY), Some(true)));
        assert!(call(&wm, "aa", &win(), OPEN, &args, BIG).is_err(), "the app cannot reopen it as its own");
        // FILL-1: the main window was a float (its own window), so the native one opens at the box the person had, as any float's.
        let mut args = args;
        args["bounds"] = json!({"x": 510.0, "y": 170.0, "w": 900.0, "h": 700.0});
        call_os(&wm, "aa", OPEN, &args, BIG, true).unwrap();
        let w = wm.list(Some("aa")).unwrap().remove(0);
        assert_eq!((w.kind, w.main), (Kind::Native, true));
        assert_eq!((w.bounds.w, w.bounds.h), (MAIN_DEFAULT_W as f64, MAIN_DEFAULT_H as f64), "the float's own box");
        // INF-WINDOW-CHROME-1: a `fill` row (the phone's rule since FILL-1) keeps a placeholder box that never wins over the native
        // default the host offers.
        call_os(&wm, "cc", OPEN, &main_open_args_on(&ui(json!({"chrome": {"popOut": true}})), "Cc", Device::NONE), BIG, true).unwrap();
        let c = wm.list(Some("cc")).unwrap().remove(0);
        assert_eq!(c.kind, Kind::Fill);
        let (mut args, _) = pop_out(&wm, "cc", &c.wid).unwrap();
        args["bounds"] = json!({"x": 510.0, "y": 170.0, "w": 900.0, "h": 700.0});
        call_os(&wm, "cc", OPEN, &args, BIG, true).unwrap();
        let c = wm.list(Some("cc")).unwrap().remove(0);
        assert_eq!((c.bounds.x, c.bounds.y, c.bounds.w, c.bounds.h), (510.0, 170.0, 900.0, 700.0), "not the fill row's placeholder box");
        // Nothing set (fill, no controls): it stays where it is. FILL-1: a `fill` row is the phone's rule now (a desktop opens it as
        // a float), so the fill row is made from the phone's arguments.
        call_os(&wm, "bb", OPEN, &main_open_args_on(&ui(json!(null)), "Bb", Device::NONE), BIG, true).unwrap();
        let b = wm.list(Some("bb")).unwrap().remove(0);
        assert!(pop_out(&wm, "bb", &b.wid).is_err());
    }

    // BOS-EXIT-TASKBAR-1/2 (PM rework 2): a fill main window shows no chrome unless its app.json declares it (owner, WINDOW-MODEL),
    // and wherever a main window's close exists (declared fill chrome, the taskbar window list, a windowed/native window's own X) it
    // is Exit for the app. Minimize and a secondary window's close are not.
    #[test]
    fn a_main_close_is_exit_and_fill_chrome_stays_opt_in() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        // FILL-1: a `fill` row is the phone's rule now (a desktop and a browser open the main window as a float with the full bar).
        let fill = |w: Value, n: &str| main_open_args_on(&ui(w), n, Device::NONE);
        call_os(&wm, "aa", OPEN, &fill(json!(null), "Aa"), BIG, true).unwrap();
        let plain = wm.list(Some("aa")).unwrap().remove(0);
        assert_eq!((plain.chrome.minimize, plain.chrome.close), (Some(false), Some(false)), "no bar by default on a fill main window");
        call_os(&wm, "bb", OPEN, &fill(json!({"chrome": {"minimize": true, "close": true}}), "Bb"), BIG, true).unwrap();
        let declared = wm.list(Some("bb")).unwrap().remove(0);
        assert_eq!((declared.kind, declared.chrome.minimize, declared.chrome.close, declared.chrome.maximize), (Kind::Fill, Some(true), Some(true), Some(false)));
        for w in [&plain, &declared] {
            assert!(super::super::windows::closing_exits_app(CLOSE, Some(w)));
            assert!(!super::super::windows::closing_exits_app(MINIMIZE, Some(w)));
        }
        call(&wm, "bb", &win(), OPEN, &json!({"key": "k", "kind": "float"}), BIG).unwrap();
        let second = wm.list(Some("bb")).unwrap().into_iter().find(|w| !w.main).unwrap();
        assert!(!super::super::windows::closing_exits_app(CLOSE, Some(&second)));
    }

    /// BOS-WINCHROME-1: the Armory (no `window` permission, as most apps) popped out to a native window. Its OS-drawn bar asked as
    /// the APP (`os_win_minimize` from the window's host page): refused, so the buttons did nothing. The bar now asks as the OS, for
    /// its own window only, and works for every app.
    #[test]
    fn the_bar_of_a_native_window_works_for_an_app_without_window_permission() {
        let d = tempfile::tempdir().unwrap();
        let wm = start(&Paths::new(d.path()));
        let armory: Vec<String> = vec!["armory.manage".into(), "files.user".into()];
        let mut a = main_open_args(&ui(json!({"mode": "external", "width": 920, "height": 680})), "Armory");
        a["bounds"] = json!({"x": 40, "y": 40, "w": 920, "h": 680});
        let wid = call_os(&wm, "armory", OPEN, &a, BIG, true).unwrap().result["wid"].as_str().unwrap().to_string();
        let label = label_of(&wid).unwrap();
        let own = json!({"wid": wid});
        // Before: as the app, refused.
        for cmd in [MINIMIZE, MAXIMIZE, CLOSE] {
            let err = call_on(&wm, "armory", &armory, cmd, &own, BIG, true).unwrap_err();
            assert!(err.contains("no 'window' permission"), "{cmd}: {err}");
        }
        // After: the bar's calls are the OS's.
        for cmd in [MINIMIZE, RESTORE, MAXIMIZE, RESTORE, FOCUS] {
            own_chrome(&label, "armory", cmd, &own).unwrap();
            call_os(&wm, "armory", cmd, &own, BIG, true).unwrap();
        }
        let before = wm.list(Some("armory")).unwrap().into_iter().find(|w| w.wid == wid).unwrap();
        own_chrome(&label, "armory", CLOSE, &own).unwrap();
        call_os(&wm, "armory", CLOSE, &own, BIG, true).unwrap();
        assert!(wm.list(Some("armory")).unwrap().is_empty());
        assert!(super::super::windows::closing_exits_app(CLOSE, Some(&before)), "closing the main window is Exit");
    }

    #[test]
    fn the_bar_of_a_native_window_acts_on_its_own_window_only() {
        let own = json!({"wid": "w-armory-1"});
        assert_eq!(own_chrome("win-armory-1", "armory", MINIMIZE, &own), Ok(()));
        assert!(own_chrome("win-armory-1", "armory", MINIMIZE, &json!({"wid": "w-armory-2"})).is_err(), "another window of the app");
        assert!(own_chrome("win-armory-1", "files", MINIMIZE, &json!({"wid": "w-files-1"})).is_err(), "another app");
        assert!(own_chrome("win-armory-1", "armory", MINIMIZE, &json!({})).is_err(), "no wid");
        for cmd in [OPEN, SET, SNAP, LIST] {
            assert!(own_chrome("win-armory-1", "armory", cmd, &own).is_err(), "{cmd} is not a bar call");
        }
        for label in ["main", "app-armory", "login", "win-armory"] {
            assert!(own_chrome(label, "armory", MINIMIZE, &own).is_err(), "{label}");
        }
    }

    /// UNIFY-1: a browser draws floats but opens no OS windows: `native` opens as a float there, a phone still opens a view.
    #[test]
    fn a_browser_opens_native_as_a_float() {
        assert_eq!(kind_on(Some(Kind::Native), Device::IN_PAGE), Some(Kind::Float));
        assert_eq!(kind_on(Some(Kind::Float), Device::IN_PAGE), Some(Kind::Float));
        assert_eq!(kind_on(Some(Kind::Native), Device::DESKTOP), Some(Kind::Native));
        assert_eq!(kind_on(Some(Kind::Native), Device::NONE), Some(Kind::Inline));
        assert_eq!(label_of("w-my-app-12").as_deref(), Some("win-my-app-12"));
        assert_eq!(wid_of_label("win-my-app-12"), Some(("my-app".into(), "w-my-app-12".into())));
    }
}
