// SPDX-License-Identifier: MPL-2.0
//! UNIFY-1: the window commands in the transport-neutral shell table. `os_win_*` (an app's own window or native window),
//! `os_frame_win_*` (the shell for a page in a frame), `os_shell_win*` (the OS's own taskbar and chrome) run the one set of window
//! rules ([`super::win_calls`]) over the caller's desk ([`super::windows`]), on the desktop's Tauri commands (one-line adapters)
//! and a server's `/v1/ws` alike. The only host-specific step is the native one, behind [`ShellHooks`](super::ShellHooks): which
//! windows the host draws (`win_device`), the area they live in (`win_surface`), where a native window opens (`win_place`), opening
//! and moving the OS window (`win_native`) and what a listed native window costs (`win_list_extra`). Moved from the desktop's
//! `commands.rs` (`win_run_as` and the commands over it) with the same checks, answers and error texts.

use super::access::{app_label, authorize_shell, authorize_win_caller, WIN_PREFIX};
use super::win_calls::{self, Done, Policy, CLOSE, FOCUS, LIST, MAXIMIZE, MINIMIZE, OPEN, RESTORE, SET, SNAP};
use super::windows::{closing_exits_app, Kind, Windows};
use super::{Body, ShellApi, ShellCtx, ShellError};
use crate::Transport;
use battalion_app_api::geometry::{Rect, Surface};
use serde_json::{json, Value};

type R = Result<Value, ShellError>;

/// The window commands of the shell table (`ShellApi::call` serves them beside `cmds::TABLE`).
pub(crate) const TABLE: &[(&str, Body)] = &[
    ("os_win_open", os_win_open),
    ("os_win_close", os_win_close),
    ("os_win_minimize", os_win_minimize),
    ("os_win_restore", os_win_restore),
    ("os_win_maximize", os_win_maximize),
    ("os_win_focus", os_win_focus),
    ("os_win_snap", os_win_snap),
    ("os_win_set", os_win_set),
    ("os_win_list", os_win_list),
    ("os_frame_win_open", os_frame_win_open),
    ("os_frame_win_close", os_frame_win_close),
    ("os_frame_win_minimize", os_frame_win_minimize),
    ("os_frame_win_restore", os_frame_win_restore),
    ("os_frame_win_maximize", os_frame_win_maximize),
    ("os_frame_win_focus", os_frame_win_focus),
    ("os_frame_win_snap", os_frame_win_snap),
    ("os_frame_win_set", os_frame_win_set),
    ("os_frame_win_list", os_frame_win_list),
    ("os_shell_win", os_shell_win),
    ("os_shell_win_bounds", os_shell_win_bounds),
    ("os_shell_win_pop_out", os_shell_win_pop_out),
    ("os_shell_win_pop_in", os_shell_win_pop_in),
    ("os_shell_win_main", os_shell_win_main),
];

/// The surface a host that cannot measure its own uses (the desktop's fallback before its main window has a size).
pub const DEFAULT_SURFACE: Surface = Surface { x: 0.0, y: 0.0, w: 1200.0, h: 800.0 };

/// The `surface` (`{w, h}`, the shell's own view) a shell caller sent beside the call, taken out of the arguments. Only the
/// shell's own arguments carry one (a frame's page arguments are nested under `args`); a host may ignore it (`win_surface`).
fn take_surface(a: &mut Value) -> Option<Surface> {
    let v = a.as_object_mut()?.remove("surface")?;
    let (w, h) = (v.get("w")?.as_f64()?, v.get("h")?.as_f64()?);
    (w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0).then(|| Surface::sized(w, h))
}

fn str_arg(a: &Value, k: &str) -> Result<String, ShellError> {
    a.get(k).and_then(Value::as_str).map(str::to_string).ok_or_else(|| ShellError::new("bad_args", format!("argument '{k}': a string is needed")))
}

/// An absent named argument of a Tauri command arrives as `null`; `os_win_*` drop them, so an absent field stays as it is (the
/// Tauri commands' `Option` arguments did the same).
fn drop_nulls(a: &mut Value) -> Value {
    let mut a = a.take();
    if let Some(o) = a.as_object_mut() {
        o.retain(|_, v| !v.is_null());
    }
    a
}

/// UNIFY-WEB-2: who a window call is for: person `uid`, at the host's own screen or over the network (`remote`: a browser, on a
/// server or on the desktop's browser access). A remote caller never acts on the host's screen: its windows are floats in its own
/// page (`Device::IN_PAGE`), on the person's own desk, the area the page sent, and its window events go to the remote side only.
/// On a server every caller is remote and that was already the rule, so nothing changes there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WinCaller<'a> {
    pub uid: &'a str,
    pub remote: bool,
}

impl<'a> WinCaller<'a> {
    /// The caller of a shell command.
    pub fn of(ctx: &'a ShellCtx) -> WinCaller<'a> {
        WinCaller { uid: ctx.principal.uid.as_str(), remote: ctx.transport == Transport::Remote }
    }

    /// The person at the host's own screen (the desktop's own calls: a restore at start, a native window closed on screen).
    pub fn screen(uid: &'a str) -> WinCaller<'a> {
        WinCaller { uid, remote: false }
    }
}

impl ShellApi {
    /// UNIFY-1: the window desk of person `uid` at the host's screen: the host's one shared desk when its screen is one person's
    /// at a time (`ShellHooks::win_shared_screen`, the desktop), else that person's own.
    pub fn windows_of(&self, uid: &str) -> Result<Windows, String> {
        self.windows_for(WinCaller::screen(uid))
    }

    /// UNIFY-WEB-2: the desk `who` acts on: a remote caller has the person's own desk (the server's rule) even on a host with a
    /// shared screen, so a browser's floats never enter the desktop's table (and the desktop's native windows never its list).
    pub fn windows_for(&self, who: WinCaller<'_>) -> Result<Windows, String> {
        if !who.remote && self.hooks().win_shared_screen() {
            Ok(self.core.windows.shared())
        } else {
            self.core.windows.person(who.uid).map_err(|e| e.to_string())
        }
    }

    /// UNIFY-WEB-2: which side hears a window event of a remote (or local) caller: `None` (every client) on a host whose clients
    /// are all of one kind (a server), else that side only ([`crate::caps::ShellTo::via`]).
    pub(crate) fn win_audience(&self, remote: bool) -> Option<Transport> {
        self.hooks().win_shared_screen().then_some(if remote { Transport::Remote } else { Transport::Local })
    }

    /// UNIFY-WEB-2: the windows `who` gets: the host's own device at its screen, floats in the page for a remote caller.
    fn win_device_for(&self, who: WinCaller<'_>) -> win_calls::Device {
        if who.remote {
            win_calls::Device::IN_PAGE
        } else {
            self.hooks().win_device()
        }
    }

    /// UNIFY-WEB-2: the area `who`'s windows live in: the host measures its own screen; a remote caller's is the view it sent.
    fn win_surface_for(&self, who: WinCaller<'_>, asked: Option<Surface>) -> Surface {
        if who.remote {
            asked.unwrap_or(DEFAULT_SURFACE)
        } else {
            self.hooks().win_surface(asked)
        }
    }

    /// `os://win` to the owning app's windows only: the shell (it forwards to that app's frames, `{bos:1, event:"os_win", ...}`),
    /// the app's own window and its native windows, of person `uid` at the host's screen. Never to another app's window.
    pub fn emit_win(&self, uid: &str, id: &str, ev: Value) {
        self.emit_win_for(WinCaller::screen(uid), id, ev)
    }

    /// UNIFY-WEB-2: [`ShellApi::emit_win`] for `who`'s side only (a browser's float events reach that person's browsers, never the
    /// desktop's window, and the reverse).
    pub fn emit_win_for(&self, who: WinCaller<'_>, id: &str, ev: Value) {
        let mut payload = json!({"bos": 1, "event": "os_win", "id": id});
        if let (Some(p), Value::Object(e)) = (payload.as_object_mut(), ev) {
            p.extend(e);
        }
        let mut to = vec![super::access::MAIN.to_string(), format!("{}{id}", super::access::APP_PREFIX)];
        if let Ok(wm) = self.windows_for(who) {
            to.extend(wm.list(Some(id)).unwrap_or_default().iter().filter(|w| w.kind == Kind::Native).filter_map(|w| win_calls::label_of(&w.wid)));
        }
        let via = self.win_audience(who.remote);
        for label in to {
            self.events.publish_shell_user_via(who.uid, Some(&label), via, super::events::WIN, payload.clone());
        }
    }

    /// BOS-EXIT-TASKBAR-2: app `id`'s main window was closed: the app exits (in the background; the window call answers first).
    fn exit_app_of(&self, uid: &str, id: &str) {
        let Some(me) = self.arc() else { return };
        let (uid, id) = (uid.to_string(), id.to_string());
        let _ = std::thread::Builder::new().name("bos-exit-app".into()).spawn(move || match me.stop_app(&uid, &id) {
            Ok(s) => me.emit_user(&uid, super::events::APP_STATE, json!({"id": id, "state": s.state})),
            Err(e) => eprintln!("exit {id}: {e}"),
        });
    }

    /// UNIFY-1 (was the desktop's `win_run_as`): window call `cmd` for app `id` of person `uid` at the host's screen, as the app
    /// (`os` false: its `window` permission, no `bos:` keys) or as the OS (`os` true, WINDOW-MODEL-1: the shell acting on any
    /// window of the app, its main window included, from the OS's own taskbar and chrome). `asked`: the shell's view, when it sent one.
    pub fn win_run(&self, uid: &str, id: &str, cmd: &'static str, args: Value, os: bool, asked: Option<Surface>) -> Result<Value, String> {
        self.win_run_for(WinCaller::screen(uid), id, cmd, args, os, asked)
    }

    /// UNIFY-WEB-2: [`ShellApi::win_run`] for `who`: a remote caller's call runs on its own desk with floats only, and none of the
    /// host's native steps (placing, opening or closing an OS window, its memory in a list) run for it.
    pub fn win_run_for(&self, who: WinCaller<'_>, id: &str, cmd: &'static str, args: Value, os: bool, asked: Option<Surface>) -> Result<Value, String> {
        app_label(id).map_err(|e| e.to_string())?;
        let hooks = self.hooks();
        // OS-WINMODE-1: the app's ui.window presentations are read with the permissions (the installed manifest, at every call). The
        // OS's own calls need no permission; an app the OS cannot read a manifest for gets none (every window a `window`).
        let (perms, policy) = match super::manifest::manifest_of(&self.core.paths, id) {
            Ok(m) => (if os { Vec::new() } else { m.granted_permissions() }, Policy::of(&m)),
            Err(_) if os => (Vec::new(), Policy::default()),
            Err(e) => return Err(e),
        };
        let wm = self.windows_for(who)?;
        let device = self.win_device_for(who);
        let mut surface = self.win_surface_for(who, asked);
        let mut monitor = None;
        let mut args = args;
        if cmd == OPEN && device.native {
            let key = args.get("key").and_then(Value::as_str).unwrap_or_default().to_string();
            let saved = wm.saved(id).ok().and_then(|m| m.get(&key).cloned());
            monitor = hooks.win_place(id, &mut args, saved.as_ref(), &mut surface)?;
        }
        let before = match args.get("wid").and_then(Value::as_str) {
            Some(wid) => wm.list(Some(id)).map_err(|e| e.to_string())?.into_iter().find(|w| w.wid == wid),
            None => None,
        };
        let done = if os {
            win_calls::call_os_device(&wm, id, cmd, &args, surface, device, &policy)?
        } else {
            win_calls::call_device(&wm, id, &perms, cmd, &args, surface, device, &policy)?
        };
        if !who.remote {
            hooks.win_native(&wm, id, cmd, &args, &done.result, before.as_ref(), monitor)?;
        }
        if let Some(ev) = done.event {
            self.emit_win_for(who, id, ev);
        }
        if closing_exits_app(cmd, before.as_ref()) {
            self.exit_app_of(who.uid, id);
        }
        let mut result = done.result;
        if cmd == LIST && !who.remote {
            hooks.win_list_extra(&mut result);
        }
        Ok(result)
    }

    /// UNIFY-1 (was the desktop's `close_native_of`): app `id` of person `uid` stopped: its native and float windows leave the
    /// table (their geometry stays saved), the host closes the native ones, and the app's frames hear `closed` for each.
    /// UNIFY-WEB-2: on a host with a shared screen, the person's browser desk (made when a browser opened a window) too.
    pub(crate) fn windows_app_stopped(&self, uid: &str, id: &str) {
        let screen = WinCaller::screen(uid);
        if let Ok(wm) = self.windows_of(uid) {
            for w in wm.app_stopped(id).unwrap_or_default() {
                // WM-8: a float lives in the shell, which drops it on `closed`; a native one is closed on screen by the host.
                self.hooks().win_closed(&w);
                self.emit_win_for(screen, id, json!({"wid": w.wid, "change": "closed"}));
            }
        }
        if self.hooks().win_shared_screen() {
            let remote = WinCaller { uid, remote: true };
            if let Some(wm) = self.core.windows.person_made(uid) {
                for w in wm.app_stopped(id).unwrap_or_default() {
                    self.emit_win_for(remote, id, json!({"wid": w.wid, "change": "closed"}));
                }
            }
        }
    }

    /// UNIFY-1: app `id` was removed: its windows go and its window files are deleted, on every desk made so far (an update keeps them).
    pub(crate) fn windows_app_removed(&self, uid: &str, id: &str) {
        if let Ok(wm) = self.windows_of(uid) {
            let _ = wm.app_removed(id);
        }
        for wm in self.core.windows.all() {
            let _ = wm.app_removed(id);
        }
    }
}

/// `os_win_<x>` from an app's own window: the app `id` is the window's (its label, `authorize_win_caller`), never the arguments'.
fn app_win(api: &ShellApi, ctx: &ShellCtx, id: &str, a: &mut Value, cmd: &'static str) -> R {
    let args = drop_nulls(a);
    Ok(api.win_run_for(WinCaller::of(ctx), id, cmd, args, false, None)?)
}

fn os_win_open(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id = authorize_win_caller(&ctx.label, "os_win_open")?;
    app_win(api, ctx, &id, a, OPEN)
}
fn os_win_close(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id = authorize_win_caller(&ctx.label, "os_win_close")?;
    app_win(api, ctx, &id, a, CLOSE)
}
fn os_win_minimize(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id = authorize_win_caller(&ctx.label, "os_win_minimize")?;
    app_win(api, ctx, &id, a, MINIMIZE)
}
fn os_win_restore(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id = authorize_win_caller(&ctx.label, "os_win_restore")?;
    app_win(api, ctx, &id, a, RESTORE)
}
fn os_win_maximize(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id = authorize_win_caller(&ctx.label, "os_win_maximize")?;
    app_win(api, ctx, &id, a, MAXIMIZE)
}
fn os_win_focus(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id = authorize_win_caller(&ctx.label, "os_win_focus")?;
    app_win(api, ctx, &id, a, FOCUS)
}
fn os_win_snap(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id = authorize_win_caller(&ctx.label, "os_win_snap")?;
    app_win(api, ctx, &id, a, SNAP)
}
/// Title, icon, badge, attention, and bounds (inline only). Absent fields stay as they are.
fn os_win_set(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id = authorize_win_caller(&ctx.label, "os_win_set")?;
    app_win(api, ctx, &id, a, SET)
}
/// The calling app's own windows, in z order.
fn os_win_list(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let id = authorize_win_caller(&ctx.label, "os_win_list")?;
    app_win(api, ctx, &id, a, LIST)
}

/// The shell's half for a page in a frame (the caller checked `authorize_shell`): `args` are the page's, the app `id` is the frame's.
fn frame_win(api: &ShellApi, ctx: &ShellCtx, a: &mut Value, cmd: &'static str) -> R {
    let id = str_arg(a, "id")?;
    let asked = take_surface(a);
    let mut args = a.get_mut("args").map(Value::take).filter(Value::is_object).unwrap_or_else(|| json!({}));
    if let Some(o) = args.as_object_mut() {
        o.remove("id"); // the app is the frame's, never the message's
    }
    Ok(api.win_run_for(WinCaller::of(ctx), &id, cmd, args, false, asked)?)
}

fn os_frame_win_open(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_frame_win_open")?;
    frame_win(api, ctx, a, OPEN)
}
fn os_frame_win_close(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_frame_win_close")?;
    frame_win(api, ctx, a, CLOSE)
}
fn os_frame_win_minimize(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_frame_win_minimize")?;
    frame_win(api, ctx, a, MINIMIZE)
}
fn os_frame_win_restore(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_frame_win_restore")?;
    frame_win(api, ctx, a, RESTORE)
}
fn os_frame_win_maximize(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_frame_win_maximize")?;
    frame_win(api, ctx, a, MAXIMIZE)
}
fn os_frame_win_focus(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_frame_win_focus")?;
    frame_win(api, ctx, a, FOCUS)
}
fn os_frame_win_snap(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_frame_win_snap")?;
    frame_win(api, ctx, a, SNAP)
}
fn os_frame_win_set(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_frame_win_set")?;
    frame_win(api, ctx, a, SET)
}
fn os_frame_win_list(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_frame_win_list")?;
    frame_win(api, ctx, a, LIST)
}

/// WM-8: the shell moved or resized float window `wid` of app `id` (drag, resize, snap-off). Main only: the OS draws floats, an app
/// never moves one itself. `{state, bounds}`; the app's frames hear `os_win` `state`.
fn os_shell_win_bounds(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_shell_win_bounds")?;
    let (id, wid) = (str_arg(a, "id")?, str_arg(a, "wid")?);
    let bounds: Rect = serde_json::from_value(a.get("bounds").cloned().unwrap_or(Value::Null)).map_err(|e| ShellError::new("bad_args", format!("argument 'bounds': {e}")))?;
    app_label(&id)?;
    let who = WinCaller::of(ctx);
    let wm = api.windows_for(who)?;
    let surface = api.win_surface_for(who, take_surface(a));
    let done: Done = win_calls::shell_bounds(&wm, &id, &wid, bounds, surface)?;
    if let Some(ev) = done.event {
        api.emit_win_for(who, &id, ev);
    }
    Ok(done.result)
}

/// WM-8 (owner 11-28): "Pop out to its own window" on a float's title bar: the float closes and a native window of the same key,
/// route and size opens (the WM-6 kind). Main only. Answers the native window's `os_win_open` result. A host with no OS windows
/// of its own (a browser) refuses it.
fn os_shell_win_pop_out(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_shell_win_pop_out")?;
    let (id, wid) = (str_arg(a, "id")?, str_arg(a, "wid")?);
    app_label(&id)?;
    let who = WinCaller::of(ctx);
    if !api.win_device_for(who).native {
        return Err("this device has no windows of its own".into());
    }
    let wm = api.windows_for(who)?;
    let (args, done) = win_calls::pop_out(&wm, &id, &wid)?;
    if let Some(ev) = done.event {
        api.emit_win_for(who, &id, ev);
    }
    // WINDOW-MODEL-1: a main window pops out as the OS's (its `bos:main` key, no `window` permission asked).
    let main = args.get("main").and_then(Value::as_bool).unwrap_or(false);
    Ok(api.win_run_for(who, &id, OPEN, args, main, take_surface(a))?)
}

/// WIN-POPIN-1 (owner 12-11: "the only way to reattach is to close the window and open again"): "Dock back into BattalionOS", the
/// mirror of pop-out. Native window `wid` of app `id` closes (the app keeps running; only the OS window goes) and the in-OS float of
/// the same key, route, title and icon opens at its saved size (a main window reopens from its manifest, as it was first opened).
/// Called by the shell (taskbar, menu) or by the native window's own bar, for its own window only. Answers the new window's
/// `os_win_open` result. A host with no OS windows of its own has nothing popped out: `not_available`. The app's page reloads
/// (the float is a new frame); its process part is not touched.
fn os_shell_win_pop_in(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let (id, wid) = (str_arg(a, "id")?, str_arg(a, "wid")?);
    if ctx.label.starts_with(WIN_PREFIX) {
        match win_calls::wid_of_label(&ctx.label) {
            Some((app, own)) if app == id && own == wid => {}
            _ => return Err(format!("the bar of {} docks its own window only", ctx.label).into()),
        }
    } else {
        authorize_shell(&ctx.label, "os_shell_win_pop_in")?;
    }
    app_label(&id)?;
    let who = WinCaller::of(ctx);
    if !api.win_device_for(who).native {
        return Err(ShellError::new("not_available", "this device has no windows of its own, so nothing is popped out"));
    }
    let wm = api.windows_for(who)?;
    let (was, args, done) = win_calls::pop_in(&wm, &id, &wid)?;
    api.hooks().win_closed(&was);
    if let Some(ev) = done.event {
        api.emit_win_for(who, &id, ev);
    }
    let open = match args {
        Some(args) => args,
        None => {
            let m = super::manifest::manifest_of(&api.core.paths, &id)?;
            let ui = m.ui.as_ref().ok_or_else(|| format!("app '{id}' has no window"))?;
            win_calls::main_open_args(ui, &m.name)
        }
    };
    // The OS's own call (no `window` permission of the app), as the main window's pop-out is.
    Ok(api.win_run_for(who, &id, OPEN, open, true, take_surface(a))?)
}

/// WINDOW-MODEL-1: open app `id`'s main window from its installed `ui.window` (mode `fill` | `windowed` | `external`, size, chrome,
/// taskbar), or bring the open one forward (a minimized one is restored). Main only; the OS owns every app's main window, so no
/// `window` permission is asked. Answers the window row.
fn os_shell_win_main(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    authorize_shell(&ctx.label, "os_shell_win_main")?;
    let id = str_arg(a, "id")?;
    app_label(&id)?;
    let asked = take_surface(a);
    let who = WinCaller::of(ctx);
    let wm = api.windows_for(who)?;
    let open = wm.list(Some(&id)).map_err(|e| e.to_string())?.into_iter().find(|w| w.main);
    match open {
        Some(w) => {
            api.win_run_for(who, &id, FOCUS, json!({"wid": w.wid}), true, asked)?;
        }
        None => {
            let m = super::manifest::manifest_of(&api.core.paths, &id)?;
            let ui = m.ui.as_ref().ok_or_else(|| format!("app '{id}' has no window"))?;
            let args = win_calls::main_open_args_on(ui, &m.name, api.win_device_for(who));
            api.win_run_for(who, &id, OPEN, args, true, asked)?;
        }
    }
    let w = wm.list(Some(&id)).map_err(|e| e.to_string())?.into_iter().find(|w| w.main).ok_or_else(|| format!("app '{id}' has no main window"))?;
    serde_json::to_value(w).map_err(|e| ShellError::from(e.to_string()))
}

/// WINDOW-MODEL-1: the OS's own window call on a window of app `id` (the taskbar and the chrome the shell draws: focus, minimize,
/// restore, maximize, snap, close, list). Main, and (BOS-WINCHROME-1) the OS bar of a native window for that one window's
/// [win_calls::CHROME] calls. As the OS, it needs no `window` permission of the app, so an app that never asked for windows
/// still has its windows listed, minimized, maximized and closed. `os_win_open` is not served here (`os_shell_win_main` opens).
fn os_shell_win(api: &ShellApi, ctx: &ShellCtx, a: &mut Value) -> R {
    let native = ctx.label.starts_with(WIN_PREFIX);
    if !native {
        authorize_shell(&ctx.label, "os_shell_win")?;
    }
    let (id, cmd) = (str_arg(a, "id")?, str_arg(a, "cmd")?);
    let cmd: &'static str = win_calls::COMMANDS.iter().copied().find(|c| *c == cmd && *c != OPEN).ok_or_else(|| format!("'{cmd}' is not a window call the OS makes here"))?;
    let asked = take_surface(a);
    let mut args = a.get_mut("args").map(Value::take).filter(Value::is_object).unwrap_or_else(|| json!({}));
    if let Some(o) = args.as_object_mut() {
        o.remove("id");
    }
    // OS-WINMODE-1: the window's menu switches its presentation; that is the only os_win_set the OS makes here.
    if cmd == SET && (native || !win_calls::shell_set_ok(&args)) {
        return Err("os_shell_win: os_win_set is served for a presentation change only".into());
    }
    if native {
        win_calls::own_chrome(&ctx.label, &id, cmd, &args)?;
    }
    Ok(api.win_run_for(WinCaller::of(ctx), &id, cmd, args, true, asked)?)
}
