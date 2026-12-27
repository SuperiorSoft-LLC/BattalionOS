# BattalionOS desktop: windows, commands, events (frozen v1)

Crate `battalion-desktop` (Tauri 2.12.6). Names below are frozen: later tickets may add, never rename.

**Where the bodies live (WEB-1).** A command that needs no window has its body in the transport-neutral shell table,
`battalion_host::shell` (`ShellApi::call(&ShellCtx { principal, label, transport }, cmd, args)`); its Tauri command is a one-line
adapter (`shell_call`) and the access rules (`battalion_host::shell::access`, the `RIGHTS` table) run inside the body, so a
server's gateway (WEB-2) gets the same checks. The rest need a native window, dialog, tray, the MSI updater or the page server
and are listed with their reason in `crates/battalion-desktop/src/shell_lists.rs` (`DESKTOP_ONLY`); `tests/shell_table_guard.rs`
fails when a command is in neither place, or in both. Names, arguments and answers are unchanged. **WEB-1B:** a body tells the
windows what happened with a shell event (`ShellApi::emit` / `emit_to`, on the OS's one event log `ShellApi::events()`, never heard
by an app); the desktop forwards each to its webviews through one listener (`src/shell_events.rs`), with the same name and payload
the Tauri `emit` had. What a body does to the desktop's own windows, tray, Start menu or updater is a `ShellHooks` call. The event
names below live in `battalion_host::shell::events` (`src/events.rs` re-exports them).

## Windows

| Label | What | Webview data | Origin |
|---|---|---|---|
| `main` | The OS shell. Single instance: a second launch focuses it. | Tauri default | the bundled shell |
| `login` | Sign-in. Opened by `os_open_login`. | Tauri default | the bundled `login.html` |
| `app-<id>` | One app. `<id>` is a valid app id (`[a-z0-9-]{2,63}`). | `<root>/webview/<id>` (`Paths::webview_dir`) | `http://127.0.0.1:<port>` of that app's own server |

The window label is the caller's identity. It comes from the Tauri runtime, never from an argument.

## Windows (OS-WINDOW-1)

The OS's window model (WM-1) and its calls (WM-2). WM-3 adds the taskbar items, WM-6 native windows.
UNIFY-1: the window state and rules are the transport-neutral shell's (`battalion-host/src/shell/windows.rs`, `win_calls.rs`; the
commands are shell table bodies, `win_cmds.rs`), so the desktop and `bos-server` run one code path; only the native OS window is
the host's (`ShellHooks::win_native`). A desk (the window table and its saved geometry) is one person's: the desktop has one shared
desk that follows the signed-in user, a server one desk per person. Nothing else writes the table.

| Field | What |
|---|---|
| `wid` | `w-<app>-<n>`, given by the OS. Scoped to its app: a call naming another app's wid is refused (`NotYours`). |
| `app` | The caller's identity (its window label or frame), never an argument. |
| `key` | Chosen by the app, stable. Opening an open `(app, key)` focuses it instead of a duplicate; it is the unit of persistence. |
| `kind` | `inline` \| `float` \| `native` \| `fill` (WINDOW-MODEL-1: an app's main window filling the desktop area above the taskbar). |
| `main` | WINDOW-MODEL-1: `true` on the app's main window (key `bos:main`), opened by the OS from `ui.window`. Keys starting `bos:` are the OS's: `os_win_open` refuses them, and refuses `main` and `kind: "fill"` from an app. |
| `chrome` | `{minimize, maximize, close, popOut}`, each resolved to a boolean: the title-bar controls the OS draws. Default all on; a `fill` main window all off (it can declare them in `ui.window.chrome`). A main window's close, wherever it shows, is Exit for the app (BOS-EXIT-TASKBAR-2). A window whose `popOut` is off does not pop out. |
| `resizable`, `minSize?` (`{w, h}`) | The person may resize it (default true); the OS never sizes it under `minSize`. |
| `taskbar` | It has a taskbar entry (default true). |
| `title`, `icon?`, `badge?` (`{count?, text?}`), `attention` | What the taskbar shows. |
| `state` | `normal` \| `minimized` \| `maximized` \| `{snap: left\|right\|tl\|tr\|bl\|br}`. |
| `bounds` | `{x, y, w, h}` in its surface's coordinates. |
| `z` | OS-owned stack order (higher is on top). |
| `route?` | `float`/`native` only: the app page path the frame loads. |

Persistence: `(app, key) -> {kind, bounds, state, monitor?}` in `<root>/state/windows/<app>.json`. Writes are debounced
by `bos.windows.saveDebounceMs` (os.json `{"windows": {"saveDebounceMs": 500}}`, default 500) and run on a blocking
thread. A minimized window keeps its last open state. Removing the app (`os_remove_app`) deletes the file; an update
keeps it. On restore the bounds are clamped to the current surface or monitor, so a window is never lost off-screen.

### Native windows (WM-6)

`os_win_open {kind: "native", route}` makes an OS window labelled `win-<app>-<n>` (the `<n>` of its wid `w-<app>-<n>`). It loads
the OS host page `window.html`: the `WindowFrame` bar (decorations off; the bar drags the window, so Windows snap works) and ONE
frame of the app at `route` (with `bos-app=<app>` added to its query, as every OS frame gets, unless the route names it already), on the app's own origin, in the app's own webview data directory (the one its `app-<id>` window uses,
so it is not a second sign-in). The frame's bridge is the one of the frames in `main`; `os_window_info` there answers
`{label: "win-<app>-<n>", app, wid}`, and `os_app_status`/`os_app_health` answer for the window's own app (POPOUT-1: the page finds its daemon); the other native calls are refused there. `os_win_minimize`/`maximize`/`restore`/`focus`/`snap`/`close` act on the OS window;
`os_win_set {badge}` paints the overlay badge on its own taskbar button. The same key focuses the open window.

- Geometry is per monitor: the saved monitor while it is attached, else the primary; the bounds are clamped to its work area.
  Moving or resizing the window saves its bounds and monitor (debounced as above).
- The window closes when its app stops (`os_stop_app`); its geometry and route stay saved. Closing it from the OS (Alt+F4)
  takes it out of the table and the app hears `closed`.
- `bos.windows.restoreOnStart` (os.json `{"windows": {"restoreOnStart": true}}`, default false) reopens an app's native windows
  when the app starts.
- WM-7 low memory: a native window minimized or hidden for `bos.windows.lowMemoryAfterSec` seconds (os.json
  `{"windows": {"lowMemoryAfterSec": 30}}`, default 30, 0 = off) is set to WebView2's LOW `MemoryUsageTargetLevel`; restore or
  focus sets NORMAL again. `TrySuspend` is not used (it stops timers and sockets). Behind `NativeWindows::memory_level`
  (`None` on engines without one).
- `os_win_list` carries `memoryMb` on a native window when the runtime tells it (WebView2: the working set of the renderer
  processes holding that window's frames; a renderer shared with another window counts for both). The taskbar window list
  shows it.
- A phone has no windows of its own: `native` and `float` open as a slot view and `os_win_open` answers `kind: "inline"`.
- The engine is behind the `NativeWindows` trait (`battalion-desktop::native`); the Tauri/wry implementation (`native_tauri`) is
  the only one. Every window step runs from an async command through Tauri's main-thread event loop.

Geometry: `battalion-app-api::geometry` (Rust) and the kit's `lib/geometry.ts` (TypeScript) are the same pure
functions, shared by the OS and the SDKs: `clampBox`, `dragBox`, `resizeBox` (from infantry-ai `popout.ts`; minimum
320x240, 80 px kept grabbable, 36 px bar), `snapBox` (halves `left`/`right`, quarters `tl`/`tr`/`bl`/`br`) and
`snapZoneAt` (the zone a drag pointer near an edge or corner asks for). `clampBox` is `dockBox` (a box an app asks for left of the
surface goes to the right side) then `gripBox` (80 px stay grabbable, also past the left edge: a drag uses this one); `fitBox` keeps
the whole window on the surface. Only the size and place the person chose (or the app asked for) are saved: a window fitted to a
small screen, or snapped, has its own size back on a larger one.

### Window calls (WM-2)

An app's page calls these from its frame (the bridge message, `{bos: 1, id, cmd, args}`), or with `invoke` from its own `app-<id>`
window or a native `win-<app>-<n>` window. The app is the frame's or the label's, never an argument. Every call needs the `window`
permission in the app's installed `app.json` (read at every call); without it the call is refused with the permission's name. An app
names only its own wids (`access::authorize_wid`): a wid of another app is refused. There is no cap on the number of windows
(`bos.windows.max` is unset).

| Command | Args | Result |
|---|---|---|
| `os_win_open` | `key`, `kind?` (`inline` default), `title?`, `icon?`, `route?`, `bounds?`, `state?`, `chrome?`, `resizable?`, `minSize?`, `taskbar?` (WINDOW-MODEL-1; keys starting `bos:`, `main` and `kind: "fill"` are refused) | `{wid, kind, state, bounds, restored}`. A `key` already open: that window is focused and returned (`restored: false`). Saved state for `(app, key)` wins over `bounds`/`state` (`restored: true`). `route` must be a path on the app's own origin (`/...`, no scheme or host); it is kept for `float`/`native` only |
| `os_win_close` | `wid` | nothing. The window goes; its saved geometry is kept |
| `os_win_minimize` / `os_win_restore` / `os_win_maximize` | `wid` | `{state}` |
| `os_win_focus` | `wid` | `{state}`. Raises it to the top of its surface; a minimized window is restored first |
| `os_win_snap` | `wid`, `zone` (`left`, `right`, `tl`, `tr`, `bl`, `br`) | `{state, bounds}`: the half or quarter of the surface |
| `os_win_set` | `wid`, `title?`, `icon?`, `badge?` (`{count?, text?}`, `null` clears), `attention?`, `bounds?` | nothing. `bounds` only for `inline` (the app moved it; the OS saves it) |
| `os_win_list` | | the caller's own windows (`Window[]`, z order; native windows carry `memoryMb` where known) |

OS-WINMODE-1 (`bos.window` 1.1, [apps/windows.md](apps/windows.md)): `os_win_open` also takes `presentation?` (`window`, `modal`,
`sheet`, `fullscreen`, `overlay`), `edge?` (a sheet's: `bottom` default, `top`, `left`, `right`) and `parent?` (a wid of the same app,
for a modal or sheet), and answers `presentation`. `os_win_set` takes `presentation?` and `edge?` to switch an open window; the app's
frames then get `{change: "presentation", wid, presentation, edge?}`. Without `presentation` a window opens in the manifest's
`ui.window.presentation`, else `window`; no device type chooses. A requested one must be in the app's `ui.window.presentations` (absent:
`window` only) or is refused by name; one the device cannot draw (not `kind: "float"`, or a device without OS windows) is refused with
the reason. `Window` rows carry `presentation`, `edge`, `parent` and `presentations` (the app's list) when
they are not a plain window. `os_shell_win` serves `os_win_set` for the window's menu: `{wid, presentation, edge?}` and nothing else.

The SDK (WM-5) wraps these calls: Rust types in `battalion-app-api::windows` (`WindowSpec`, `WindowKind`, `WindowState`, `SnapZone`,
`WinEvent`; schema `schemas/window.schema.json`), and the TS `windows` client in the kit (`kit/lib/windows`, types generated from the
schema): `osBackend` over these calls, `localBackend` (standalone Tauri, browser) with the same rules in the page, `localStorage`, `inline`
only, drawn by `LocalDesk` with a dock strip as the taskbar.

The shell serves a frame's calls with main-only commands, one per call, the app id taken from the frame: `os_frame_win_open`,
`os_frame_win_close`, `os_frame_win_minimize`, `os_frame_win_restore`, `os_frame_win_maximize`, `os_frame_win_focus`,
`os_frame_win_snap`, `os_frame_win_set`, `os_frame_win_list`, each with `id` and `args` (the page's arguments; an `id` in them is dropped).

WM-8, the `float` kind: the shell draws a float with `WindowFrame` over the work area of the OS window (above app views, never under
the taskbar), with a frame of the app at `route` on the app's own origin (the same renderer as its view). The OS owns drag, resize,
snap, z-order, maximize (the work area), close and minimize (the window stays alive, hidden, listed as its own taskbar entry, marked minimized;
restore keeps its bounds). Floats close when their app stops. The frame in a float may call the window calls, `os_window_info`,
`os_app_status` and `os_app_health` for its own app only. Two main-only commands serve the chrome:

| Command | Args | Result |
|---|---|---|
| `os_shell_win_bounds` | `id`, `wid`, `bounds` | `{state, bounds}`: the OS moved or resized float `wid` (clamped to the work area, state `normal`). Refused for any other kind. |
| `os_shell_win_pop_in` | `id`, `wid` | WIN-POPIN-1: the `os_win_open` answer of the float that replaces popped-out native window `wid` (same key, route, title, saved size; a main window reopens from its manifest). The native window closes first; the app keeps running, its page reloads. Called by the shell or by that native window's own bar. A host with no OS windows answers `not_available`. |
| `os_shell_win_pop_out` | `id`, `wid` | The `os_win_open` answer of a native window with the float's key, route, title and size; the float closes first. |

A native window is a real OS window: it shows in the Windows taskbar and minimizes there; the BOS taskbar does not list it as minimized.

### The main window (WINDOW-MODEL-1)

An app's main window is a row of the same table (`main: true`, key `bos:main`), opened, listed, minimized, restored and closed by
the same calls as every other window; there is no second path. Opening an app (its icon, Start, the taskbar, `os_open_app_window`)
opens or brings forward its main window. How it opens comes from the installed `app.json` `ui.window`
(plan: `docs/plans/WINDOW-MODEL-PLAN.md`):

| `ui.window` field | What | Default |
|---|---|---|
| `mode` | `fill` (kind `fill`: the desktop area above the taskbar), `windowed` (kind `float`: a window inside the desktop), `external` (kind `native`: its own OS window) | `fill` |
| `width`, `height` | Initial size, 1 to 16384 (no longer required when `window` is set) | 1100 x 720 for `windowed` and `external` |
| `x`, `y` | Initial position, 0 to 16384 | 40, 40 (`external`: placed on its monitor) |
| `resizable`, `minWidth`, `minHeight` | Resize allowed; the smallest size (at most `width` / `height`) | true; none |
| `chrome` | `{minimize?, maximize?, close?, popOut?}`: the controls that show | none for `fill`, all for the others |
| `taskbar` | A taskbar entry | true |

A manifest asking for something else is refused (`ui.window: <reason>`). An app that sets nothing opens `fill` with no chrome, as
before. Saved geometry for `bos:main` wins over the size, as for any window, except a `fill` row's box: a popped-out fill main window opens at the native default. The app's own calls reach its main window like any of
its windows (`os_win_minimize` with its wid needs the `window` permission as always; `os_show_desktop` and `os_close_app_window`
from its page minimize and close it without one). An app stopping keeps a `fill` or `windowed` main window (it says the app stopped,
with Retry); an `external` one closes, like every native window. A phone has no windows of its own: there the main window stays the
slot view.

Taskbar: every window whose `taskbar` is true is listed. The app's button stands for its main window (with its `inline` and
`native` windows grouped under it) and is there while the app has any window, not only while its process runs; a float keeps its
own entry (MIN-FLOAT-1).

| Command | Args | Result |
|---|---|---|
| `os_shell_win_main` | `id` | The main window row of app `id`: opened from its `ui.window`, or the open one focused (a minimized one restored). Main only; as the OS, no `window` permission is asked. |
| `os_shell_win` | `id`, `cmd`, `args?` | The OS's own window call on a window of app `id` (the taskbar and the chrome the shell draws): `cmd` one of `os_win_close`, `os_win_minimize`, `os_win_restore`, `os_win_maximize`, `os_win_focus`, `os_win_snap`, `os_win_list`; same answers. Main, and (BOS-WINCHROME-1) the OS bar of a native window `win-<app>-<n>` for its own window only (`os_win_minimize`, `os_win_maximize`, `os_win_restore`, `os_win_close`, `os_win_focus`); no `window` permission of the app is asked. |

Icons: every OS window (the OS window, an app's `app-<id>` window, its native windows and its sign-in window) is built by one builder
(`src/os_window.rs`) that sets its icon: the app's own `icon` from app.json (png or ico; another format falls back) for an app's
window, else the OS icon (the one the tray uses). A pop-out never shows another icon than its app's. Guarded by
`every_os_window_is_built_by_the_one_builder`.

`os_shell_win_pop_out` also takes a `fill` main window whose `chrome.popOut` is on; it reopens as the `native` main window. A window
whose `chrome.popOut` is off is refused.

Event `os://win`, emitted only to the owning app's windows (the shell, `app-<id>`, `win-<id>-<n>`): `{bos: 1, event: "os_win", id, wid,
change, ...}` with `change` `state` (`state`, `bounds`: minimize, restore, maximize, snap, moved bounds), `closed`, or `focus` (`z`,
`state`). The shell forwards it to that app's frames only, without `id`.

## Origin (spike result)

An origin per app at run time on Windows: a custom scheme (`bos://`) is registered once, when the
Tauri builder is built, and WebView2 maps it to `http://bos.localhost` for every app. A scheme per app
would need every app id at build time, so it cannot serve apps installed later. **Used: the loopback
fallback.** Each open app window gets its own server on `127.0.0.1:<free port>`, so its origin is its own;
its `data_directory` separates cookies and storage. The server (`src/serve.rs`) serves the files under
the app's version folder (GET/HEAD; never for `..`, `\`, `:`, NUL, double-encoding or anything whose real
path leaves the folder: symlink, junction), checks the `Host` header (rebinding), and sends a CSP whose
`connect-src` is `'self'` plus the manifest's `ui.connect`. What is no file goes to the app's own program while it
runs, from its own page only ([remote-apps.md](remote-apps.md)). Closing the window drops the server.

## Capabilities

`capabilities/main.json` (label `main`): every command. `capabilities/app.json` (label `app-*`, remote
URL `http://127.0.0.1:*/*`): `os_window_info`, `os_app_status`, `os_app_health`, `os_close_app_window`, `os_badge`, `os_show_desktop`.
`capabilities/login.json` (label `login`): `os_window_info`, `os_platform`, `os_login_done`, `os_login_users`, `os_login_submit`, `os_login_guest`.
Every command checks the label again in Rust: an `app-a` window cannot act on app `b`.

## Commands (all `async`; blocking work runs on a blocking thread; errors are strings)

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_window_info` | | any | `{label, app}` (`app` is the id or null). UNIFY-2: the platform fields moved to `os_platform` |
| `os_platform` | | main, login | `{platform, features, dev, groupWindows}`, answered by the host for every client (a shell table command, so a server answers it over `/v1/ws` too; UNIFY-2). `platform` is the host OS (`windows`, `linux`, `macos`, `android`, `ios`) or `server`: the shell's layout (a server's browsers pick theirs from the user agent); `features` is the host kind's list (`battalion_host::shell::platform`: desktop `osUpdate tray openWith localRepos pcLink nativeDialogs nativeWindows terminal`, plus `osLock` on Windows (the OS session lock locks the keystore and the session; WEB-FIX-10), phone `osUpdate openWith pcLink`, server none), a screen hides what is absent; `dev` is true in a developer build; `groupWindows` is `bos.taskbar.groupWindows`, os.json `{"taskbar": {"groupWindows": false}}`, default true: the taskbar groups an app's windows under its button |
| `os_main_inset` | | main | `{top, right, bottom, left}` (BOS-LAYOUT-1: logical px the maximized OS window's client area reaches past its monitor's work area; the shell pads itself by this so its taskbar stays on screen above the Windows taskbar; all 0 when not maximized. BOS-TASKBAR-GAP-1: measured on the client area, which tao already fits to the work area, so normally all 0; the outer rect's resize frame is not counted, it left a strip under the taskbar) |
| `os_list_apps` | | main | `[{id, version, state, channel, name, icon, available, previous, manager}]` (`manager`, BOS-ARMORY-APP-1: the app holds `armory.manage`): `name` from the installed manifest; `icon` its icon file as a `data:` URL (null when there is none, it is over 256 KiB or it is not a png, svg, jpg, webp, gif or ico); `available` the newer version the last feed read offered, or null (no network at this call); `previous` the version a rollback goes back to, or null. APP-COMPAT-1: `compat` of the installed version (`legacy` = it declares no `requires`/`engines`: show a muted "no compatibility info"), `needs` ("Needs bos.net 2.0.0": a newer version is offered that this OS cannot run; `available` is then null), `origin` (where the installed version came from). OS-CLI-ONLY-1: `toolOnly` = tools only, no window or process (no desktop icon, nothing to open) |
| `os_app_status` | `id` | main, `app-<id>` | `{id, state, pid, url, paused, restarts, lastError}` |
| `os_app_health` | `id` | main, `app-<id>` | health, as text |
| `os_start_app` | `id` | main | status |
| `os_stop_app` | `id` | main | status |
| `os_open_app_window` | `id` | main | nothing. Opens the app **inside the BattalionOS window** (BOS-17): checks the app is installed and has a page, brings `main` to the front and emits `os://app-open` (the app id); the shell then fills its app area with the app's page in a frame. It opens no window of its own (the per-app window code stays for the pop out). The name is frozen |
| `os_close_app_window` | `id` | main, `app-<id>` | nothing; the app process keeps running |
| `os_catalog` | | main | `{apps:[{id, source, compatible, name, publisher, summary, icon, version}], rejected, sourceErrors, fromCache}`: `icon` only when the catalog gives a `data:image/` or `https:` URL; `version` is what the app's stable feed offers (null when the feed cannot be read). BOS-CATALOG-TOOLS-1: each app's `toolOnly` and `cli` `[{name, kind: "cli"\|"mcp"}]` for this device's package, from that feed (local repos too; null when the feed does not say). KEY-MISMATCH-UPDATE-1: `switches`, `{id: [{source, fromLocalRepo, channel, version, newer, sameKey, fingerprint, unavailable}]}`: for each installed app, the sources signed by another publisher key than the one pinned at install (never an update; `os_switch_app_source` after a confirm that shows `fingerprint`). APP-COMPAT-1: each app's `compat` `{status: "ok"\|"legacy"\|"needs", needs: [..]}` of the offered version (null when its feed cannot be read; offer install only when not `needs`); `localBuilds` `{id: [{source, version, newer, sameKey, trusted, fingerprint, compat, ...}]}` (each installed app's newer builds in a linked local repo, `os_update_app_local`); `origins` `{id: {origin: {kind: catalog\|local\|pc\|file, source, version, integrity: "sha256-<hex>", fingerprint}, release: {source, version, fingerprint} \| null}}`; `os` `{version, apis: [{api, version, oldest}]}` |
| `os_local_repos` | | main | LOCAL-REPO-1: `{repos:[{name, path, registered}], label}`: the private local repos (folders under `<home>/local-repos/`, plus os.json `armory.localRepos`). `os_catalog` entries from them carry `fromLocalRepo: true` and `label` "Local, built on this machine" |
| `os_local_repo_add` | `name` | main | `{name, path, registered}`; makes an empty repo folder |
| `os_local_repo_rename` | `name`, `newName` | main | `{name, path, registered}`; a repo set in os.json is refused |
| `os_local_repo_remove` | `name` | main | `{ok}`; deletes the repo folder (apps installed from it stay); a repo set in os.json is refused |
| `os_local_repo_link` | `name`, `path`?, `inFiles`? | main | ARMORY-LOCAL-2: `{name, path, registered, linked}` or `{cancelled}`; lists a folder kept elsewhere (a local checkout with catalog.json, e.g. shaped like battalionOS-apps; channel and package urls may be relative paths) as a local repo. No `path`: the folder picker. Its entries keep their own publisher key; removing the repo removes only the link, never the folder. UNIFY-4: over the network `path` is a folder in the caller's own Files. LOCALREPO-PHONE-1: `inFiles: true`: `path` is a folder in the caller's own Files on this device too (the in-app picker's answer on a host with no folder dialog: a phone), checked by the Files rules |
| `os_pc_repo_status` | | main | PCREPO-1: `{enabled, lan, port, listening?, error?, certPin?, publisherKey?, devices, pairCodeUntil?}`: sharing "My apps" with paired phones (HTTPS, port `pcRepo.port`, 18994). Off by default: nothing listens. `error` says why an enabled share is not listening (port in use) |
| `os_pc_repo_set` | `enabled`, `lan`?, `localRepos`? | main | PCREPO-1: the status after the change. DEV-INSTALL-1: `localRepos` sets "Share my local repos with my phone" (off by default; the status carries `localRepos`): the PC's other local repos, linked ones included, are served too at `/v1/repos/<slug>/...`. On: binds `127.0.0.1`; `lan: true` binds every interface and accepts only loopback, private, link-local and Tailscale peers (`pcRepo.allowPeers`). The firewall is never changed. Saved in `<home>/pc-repo/share.json` |
| `os_pc_repo_pair` | | main | PCREPO-2: `{payload, code, expiresAt, endpoints, certPin, publisherKey, name}`; `payload` is the QR text, short since PCREPO-8: `battalion://pair?v=2&e=<host[:port]>,..&c=<cert pin, base64url>&k=<code>` (port left out when 18994; no name or key, the phone reads both from `/v1/hello` over the pinned TLS; well under 150 characters). Shown with medium error correction and a 4-module quiet zone. The code is one-time (spent by the first attempt) and lives `pcRepo.pairCodeTtlMs` (10 min). Refused while sharing is off |
| `os_pc_repo_pair_cancel` | | main | PCREPO-2: `{ok}`; drops the live pairing code (the dialog closed) |
| `os_pc_repo_devices` | | main | PCREPO-2: `{devices: [{id, name, pairedAt, lastSeen?}]}`, the paired phones (only `sha256(secret)` is stored) |
| `os_pc_repo_revoke` | `deviceId` | main | PCREPO-2: `{removed}`; the device is deleted, its open connections closed, and its next request refused (401) |
| `os_pc_repo_reset` | | main | PCREPO-2 "Reset phone sharing": the status; every device is removed and the TLS certificate re-made (new `certPin`), so every phone pairs again. The publisher key is untouched |
| `os_pc_repo_notices` | `enabled` | main | PUSH-1: the status after the change (`notices`, `queuedNotices`); "Send notifications to my phone" (share.json `notices`, on by default). On, while sharing is on, every paired phone gets its own copy of: each desktop `os_notify` (route `app:<id>[#route]`), "New from your PC" when My apps gains an app or a version (route `pc:<appId>`, looked at every `pcRepo.noticeScanMs`), and the test. The phone fetches them over pinned TLS (`GET /v1/notices`, `POST /v1/notices/ack {ids}`), in the background even while BattalionOS is closed. Each phone keeps at most `pcRepo.noticesPerDevice`; an unfetched notice goes after `pcRepo.noticeTtlMs`; a revoke or reset drops them |
| `os_pc_repo_test_notice` | | main | PUSH-1 "Send a test to your phone": `{phones}`, how many paired phones will get it; refused in a plain sentence when sharing or the notices switch is off, or no phone is paired |
| `os_pc_collection_requests` | | main | COLL-SYNC-4: the paired phones' requests to sync a collection, waiting for Allow / Decline: `[{rid, deviceId, deviceName, slug, title, appId, records, at, prompt}]`, `prompt` = "<device> wants to sync your <title> (N records)". A phone asks with `POST /v1/collections/request {slug, appId}` (only a collection an installed app declares with `sync: true`); COLL-SYNC-12: `again: true` (the person asked again on the phone) turns an earlier decline into a new prompt, a plain request keeps the decline; the window comes forward on `os://collection-request {deviceId, slug}`. The same request goes to each phone whose "Approve app requests from this phone" is on, as a `collection.sync` request (`GET /v1/approvals`, signed fields: `appId` the app, `version` the slug, `sha256` a binding of device and slug) answered with its signed decision; first answer wins and `os://collection-answered {deviceId, slug, state, by}` closes the prompt. Consent lives in `<home>/sync/consent.json` per device and collection; the first allow turns share.json `collections` ("Sync app data with my phone") on |
| `os_pc_collection_answer` | `deviceId`, `slug`, `allow` | main | COLL-SYNC-4: `{state}` (`granted` or `declined`); the person's click on a sync prompt, refused when nothing is pending (answered on a phone already). A granted collection is served at `/v1/collections/<slug>/{changes,heads,definition,push,keep,resolve}` to that device only, behind the pairing bearer; anything not granted answers `404`. Revoke drops every consent of that device; no record is ever deleted |
| `os_pc_repo_device_approve` | `deviceId`, `enabled`, `kind?` | main | REMOTE-APPROVE-1 "Approve installs from this phone" for one paired phone (OS-APPROVE-REMOTE-1: on by default, also for a phone paired before, until the owner turns it off), or with `kind: "requests"` OS-APPROVE-REMOTE-1's "Approve app requests from this phone" (on by default, also for a phone paired before: agents' app actions, Services plans, capability grants, any later kind; os.json `pcRepo.remoteApprovals: false` turns every phone approval off): `{devices}` (each with `approveInstalls`, `approveRequests`, `hasKey`). On, every personal app prompt is also offered to that phone (`GET /v1/approvals`, a `pc.approval` notice with route `approve:<rid>`); the phone answers with a decision signed by its own device key (`POST /v1/approvals/answer`), which the PC checks (paired, switch on, key registered at pairing or by `POST /v1/approvals/key`, signature, request pending, app/version/package sha256 match, inside `pcRepo.approvalWindowMs`, nonce new) before it installs exactly as its own Install does. First answer wins; the other side's prompt closes (`os://personal-answered {rid, id, state, by, message}` on the PC, a `pc.approvalClosed` notice on the phones). Off, or a revoke, rejects that phone's answers not yet acted on |
| `os_pc_repo_approvals` | | main | REMOTE-APPROVE-1: `{pending: [request], audit: [{at, rid, appId, version, decision, by: "phone"\|"pc", deviceId, deviceName, outcome, detail?}]}`: the requests waiting for a phone and the newest 50 lines of `<home>/pc-repo/approvals-audit.jsonl` (offered, accepted, installed, handed, declined, failed, expired, refused:<why>, dropped:<why>) |
| `os_pc_approvals` | | main | REMOTE-APPROVE-1 (phone): `{enabled: [pcId], requests: [{pc, pcName, rid, appId, name, agent, version, kind, from?, permissions, addedPermissions, removedPermissions, sha256, at, expiresAt, title?, args?, plan?, planError?, planPending?}]}`: each paired PC's requests for this phone, of the kinds whose switch is on, unexpired (a new app lists its permissions; an update only the difference; OS-APPROVE-REMOTE-1 `kind` `action` / `grant`: `version` is the action or capability, `args` the exact arguments, `plan` the app's plan, `sha256` their hash). Registers the phone's key with a PC that has the switch on and no key yet |
| `os_pc_approval_answer` | `pc`, `rid`, `approve` | main | REMOTE-APPROVE-1 (phone): the Approve / Decline tap. Reads the request again from the PC, hashes the shown arguments again (an action or grant whose arguments do not match its hash is not signed), signs `{rid, appId, version, sha256, decision, at, nonce}` with the phone's own OS device key (the phone never holds a key of the PC's) and sends it over the pinned TLS: `{state: "sent", approve, name, pcName}`, or the PC's refusal in one sentence |
| `os_pc_sources` | | main | PCREPO-4: `{sources:[{id, name, source, online, unpaired, lastSeenMs, error, stale}], autoUpdate, pollMinutes, developerInstalls}`: the paired PCs ("Your PC") as last seen, no network. `os_catalog` carries the same per PC in `pc` (with `stale`: the last saved list is shown) and marks their entries `fromPc: true`; DEV-INSTALL-1: a test app from one of the PC's local repos also carries `testKey`, the fingerprint of its own publisher key |
| `os_pc_pair_check` | `payload` | main | PCREPO-5: the same checks as `os_pc_pair` on an untrusted `battalion://pair` text (v=2 short or v=1 long; a deep link or a scanned QR), without contacting the PC: `{name, endpoints}` for the confirm. Nothing pairs; a bad payload is refused with the reason |
| `os_pc_pair` | `payload`, `deviceName`? | main | PCREPO-4: pairs with the PC of a `battalion://pair` text (the QR, pasted; v=2 short or v=1 long): TLS 1.3 pinned to the `cert`/`c` SHA-256 (nothing is sent to another certificate), then `POST /v1/pair` with the one-time code; for v=2 then `GET /v1/hello` over the same pinned TLS, whose `pub` is pinned. PCREPO-8 errors, one sentence each: `Code expired: click Pair a phone again on your PC` (code used or expired), `Can't reach your PC. On the PC, turn on Allow on my home network; on the go, check Tailscale is on`, `This isn't the PC that made the code` (another certificate). `{id, name, source}`. The source goes into os.json `armory.pcSources`; the device secret into `<home>/keys/pc-sources/<id>.secret`, never os.json. Its entries are listed only when signed by the paired `pub` key |
| `os_pc_unpair` | `id` | main | PCREPO-4: `{ok}`; the source and its secret go; apps installed from it stay (pinned to the PC key) |
| `os_signing_keys` | | main on this computer (never a browser, paired computer or phone) | KEYS-UI-1 (docs/signing-keys.md): `{keys: [{id, kind, name, made, added, lastUsed, backup: {at, path}, backupThere, public, canSign}]}`. Facts, never a key or a password. Needs the keystore unlocked. Right `os.keys.manage`, as every `os_signing_*` |
| `os_signing_key_make` | `kind` (`os`, `apps`, `program`), `name` | main on this computer (never a browser, paired computer or phone) | KEYS-UI-1: a new key, made in the keystore: its facts |
| `os_signing_key_add` | `kind` (also `android`), `name`, `password` | main on this computer (never a browser, paired computer or phone) | KEYS-UI-1: the host's own file dialog, then the key file (or a `.boskey` backup, `password` = its passphrase) goes into the keystore; null when cancelled |
| `os_signing_key_backup` | `id`, `passphrase`, `backupPassphrase` | main on this computer (never a browser, paired computer or phone) | KEYS-UI-1: the host's own folder dialog, then one sealed file there, read back before it counts; checks the keystore passphrase |
| `os_signing_key_remove` | `id`, `passphrase` | main on this computer (never a browser, paired computer or phone) | KEYS-UI-1: forgets the key; checks the keystore passphrase. Backup files stay |
| `os_signing_requests` | | main on this computer (never a browser, paired computer or phone) | KEYS-UI-1: `{requests: [{rid, name, version, agent, key?, file, size, sha256}]}`: what `bos-app sign` jobs wait for |
| `os_signing_answer` | `rid`, `allow`, `key`?, `sha256`?, `passphrase`? | main on this computer (never a browser, paired computer or phone) | KEYS-UI-1: Allow checks the keystore passphrase and signs only a file that still has the shown `sha256`; the job gets `{signature, publicKey}` |
| `os_peer_pair_start` | `url`? | main | PAIR-1 (docs/pairing.md): a one-time code for pairing another BattalionOS computer, `{code, expiresAt, url, link, name}`; `link` is `battalion://peer?v=1&e=<url>&k=<code>&n=<name>` when an address is known (`url`, else os.json `peers.publicUrl`; https, http only on loopback), else `null`. One try, `peers.pairCodeTtlMs` (10 min); a new code replaces the live one. Right `os.peers.manage` |
| `os_peer_pair_cancel` | | main | PAIR-1: `{ok}`; drops the live code. Right `os.peers.manage` |
| `os_peer_add` | `link`? or `url`?+`code`?, `allowWrite`? (default true) | main | PAIR-1: pairs with the listener of the link (`POST <url>/v1/peer/pair`, served from PAIR-2). Needs the keystore created and unlocked first (`no_vault` / `locked`, the code is not tried); the secret is kept there only (`os/peers/<id>`). Answers the peer `{id, name, remoteName, side: "dialer", url, grants, pairedAt, lastSeen}`; `pair_refused` (the listener's text), `unreachable`, `unsupported`. Right `os.peers.manage` |
| `os_peer_list` | | main | PAIR-1: `{peers: [peer], pairingUntil, capabilities: [{id, available, onWhenMissing}], name}`: the pairings the signed-in person made (both sides; never a hash or secret). SEC-LAND-1: each peer's `grants` holds every capability as it counts on this computer (docs/pairing.md section 15). PAIR-2: each peer also carries `status` from the link table in memory (never a probe): `online`, `offline`, `connecting`, `locked` (this side dials and the keystore is locked: unlock it to connect), `unpaired` (the other computer unpaired). SWITCH-1: and `direct` (this side dials it, so its desktop can be opened from here: `os_peer_open`). SWITCH-2: and `tunnel` (it dials this side and this computer's gateway runs: its desktop opens through the link). Right `os.peers.manage` |
| `os_peer_set` | `id`, `name`?, `grants`? (`{files: {on, write}, desktop: {on}}`) | main | PAIR-1: rename (empty = the computer's own name) and/or change what that computer may do here, merged per capability; an unknown capability is `bad_args`, one not available yet turned on is `unsupported`. Only `files` exists in this series. Answers the peer. Right `os.peers.manage` |
| `os_peer_remove` | `id` | main | PAIR-1: `{removed, secretRemoved}`; the pairing goes at once on this side (a listener refuses its bearer from then on), a dialer also deletes its keystore secret (`secretRemoved: false` while the keystore is locked: unpair again after unlocking). PAIR-2: the link sends `bye` and closes at once; the other side shows `unpaired`. Right `os.peers.manage` |
| `os_peer_open` | `id` | main | SWITCH-1 (docs/pairing.md section 10): open that computer's own desktop. Asks it over the link for a one-time sign-in ticket for the person who paired there (its `desktop` grant; off: `permission`) and answers `{url, name, expiresAt}`, `url` = `<its address>/?ticket=<ticket>` (traded once by its gateway for a normal session, `peers.desktopTicketTtlMs`). SWITCH-2 (section 12): a computer that dials this one (no address for it here, e.g. behind NAT) opens through the link: `{url, name, expiresAt, tunnel: true, origin}`, `url` = `<this gateway's tunnel host peer-<id>.<host>>/_bos/peer/enter?t=<one-time enter token>&ticket=<ticket>`; `not_available` when that computer serves no desktop (its Browser access is off) or this server has no host name for the tunnel (`web.appOrigins` sandbox), `not_reachable` from the desktop window while this computer's Browser access is off. No live link is `unreachable`. Right `os.peers.manage` |
| `os_server_setup` | `step`, the step's fields | main | SERVER-KIT-1 (docs/server-install.md, "From your desktop"): set up a new server over SSH and pair with it. At the desktop only (a browser: `denied`; a server or a phone: `not_available`). `step`: `state` `{check?}` -> `{keystore, key, kit, note, job, busy}` (`key`: this computer's public key for servers; `kit`, only with `check`: `{version, here, size, olderThan}`, nothing is downloaded; `job`: `{kind, host, port, domain, step, percent, lines, running, canCancel, canPair, error: {code, text}, peer, saved}`); `key` `{address, port?}` -> `{address, port, algorithm, fingerprint}`, nothing is sent; `start` `{address, port?, user, fingerprint, domain, signIn: key \| agent \| password, password?}` -> `{started}`; `cancel`; `pair`; `forget` `{address, port?}`; `save` `{domain?}` (asks for a folder). The password and the pairing link are in no answer. Right `os.peers.manage` |
| `os_peer_update` | `id`, `step`, `apps?`, `check?`, `app?` | main | PEER-UPDATE-1 (docs/pairing.md section 14): update BattalionOS, or install or update an app, on that paired computer from THIS computer's own update sources (its `update` grant, "Can update this computer": on for a server, off on a desktop or phone until turned on, docs/pairing.md section 15; off: `permission`). `step`: `state` `{apps, check}` -> `{old, version, platform, canUpdate, how, command?, offer: {version, notes}?, note?, apps: [{id, installed, version, offer?}], job?}` (`check`: read the sources now, network; else the last check's offers; a computer too old: `{old: true, command}`); `start` `{app?}` (none: BattalionOS) -> `{job}`, refused `no_offer` without a newer version from the last check and `busy` while one runs. `job`: `{what, name, version, step: downloading/sending/applying/done/failed, percent?, text, rolledBack}`. The other computer checks the signature, platform and version itself; no path or command is ever sent. Right `os.peers.manage` |
| `os_peer_setup` | `id`, `step`, the step's fields | main | SERVER-SETUP-1 (docs/pairing.md section 13): one step of getting that paired computer ready for a job, asked of it over the link (its `setup` grant, "Can set this computer up": on for a server, off on a desktop or phone until turned on, docs/pairing.md section 15; off: `permission`). `step`: `check` `{apps?, ports?}` -> `{name, os, arch, apps: [{id, installed, version?}], ports: [{port, inUse?}], keystore: {exists, unlocked}, publicUrl, grants}` (`inUse` left out where the system's socket table cannot be read); `install` `{app}` -> installs it from THAT computer's catalogs as the person who paired there (`not_found` when no catalog there has it, `needs_confirm` for a source it has not accepted); `grant` `{capability, write?}` -> turns on, for this pairing, a capability an app serves there (`by_app`; `files`, `desktop` and `setup` answer `permission`); `call` `{cmd, args}` -> one call of an app-served capability (the app there decides). The OS names no app, engine or port: the page says what a job needs. No live link is `unreachable`. Right `os.peers.manage` |
| `os_pc_auto_update` | | main | PCREPO-4: with os.json `pcRepo.autoUpdate` on, updates the apps from a paired PC that have a newer version there: `{updated:[{id, ok, error}]}`. Off (the default): `{updated: []}`; the phone asks (Update) |
| `os_developer_installs` | `on`? | main | DEV-INSTALL-1: "Developer installs" on this device (os.json `armory.developerInstalls`, off by default): `on` given sets it, then `{on}`. On: the test apps a paired PC shares from its local repos (signed by their own keys) are listed; each install confirms the key's fingerprint (`testKey`) first and pins it. Off: they are not listed and get no updates; installed ones stay |
| `os_install_from_folder` | `path`?, `file`?, `allowUnsigned`?, `replaceCatalog`?, `accept`? | main | ARMORY-LOCAL-2 "Install from folder…": installs the app in a folder (app.json, or a .bosapp in it or its dist/) or a .bosapp file. No `path`: the picker (a file with `file`). Same package, manifest and pages-only checks as a catalog install; a present signature must verify. `{ok, id, version, from, signing}`, `{cancelled}`, or `{confirm: "unsigned"\|"replacesCatalog"\|"differentSource", message, path}`: call again with that `path` and the flag (for `differentSource`: `accept: {id, source, fingerprint}` from the answer) once the person agreed. `os_list_apps` entries installed this way carry `local: {path, signing}`. UNIFY-4: the picker is the host's (`ShellHooks::pick`); over the network `path` is a file or folder in the caller's own Files (an upload, WEB-6), checked there, and a `confirm` gives that path back |
| `os_personal_requests` | | main | PERSONAL-APPS-1: the personal apps waiting for the person, `[{rid, id, name, version, builtVersion, agent, permissions, kind: "new"\|"update", from?, previousAgent?, summary?, icon?, sha256}]` (an agent's request read from `<home>/inbox/`, snapshot staged). See [apps/personal-apps.md](apps/personal-apps.md) |
| `os_personal_answer` | `rid`, `approve` | main | PERSONAL-APPS-1: the person's Install (`approve: true`) or Decline on that prompt. Install signs the snapshot with this device's key, publishes it into the local repo "My apps" and installs it (or updates it) from there like any catalog app; Decline installs nothing. `{schema, rid, state: "approved"\|"declined", id, version?, from?, message}`; the agent reads the same answer from `<home>/inbox/<rid>.result.json`. The only way a personal app is installed. `os_list_apps` entries of personal apps carry `personal: {agent, repo}` |
| `os_action_requests` | | main | CAL-AGENT-1: the write actions agents asked apps for, waiting for the person, `[{rid, id, name, icon?, action, title, write, agent, args}]` (`args` exactly as the agent sent them). See [apps/app-actions.md](apps/app-actions.md) |
| `os_action_answer` | `rid`, `approve`, `planGaveUp`?, `always`? | main | CAL-AGENT-1: the person's Allow (`approve: true`) or Decline on that prompt. Allow (`always: true` = "Always allow": makes the rule first; refused for an action the OS never offers it for: a manifest `risk` entry, a `target` that is not this PC, a destructive plan; the app's permissions do not decide, ALWAYS-ALLOW-2) hands the call to the app (its view opens, its page is told); Decline means the app is never asked. `{schema, rid, state: "waiting"\|"declined", id, message}`; the agent reads the final answer from `<home>/inbox/<rid>.result.json`. The only way a write action runs |
| `os_action_rules` | | main | ALWAYS-ALLOW-1: the standing "Always allow" rules, `[{agent, id, action, name, title, target, at}]`, kept by the OS in `etc/action-rules.json` (no agent or app can write it). |
| `os_action_rule_remove` | `agent`, `id`, `action` | main | ALWAYS-ALLOW-1: Settings' Remove: `{removed}`. The next request of that agent for that action asks the person again. |
| `os_install_app` | `id`, `channel?` (default `stable`), `accept?` | main | `{ok}`, or `{id, confirm: "differentSource", source, fingerprint, powers, message}` (TRUST-1): the app is not signed by BattalionOS's own key and the person has not accepted it under that key; nothing changed. `powers` lists the privileged permissions it wants (`armory.manage`, `armory.pc`), which `message` names in plain words ("wants to install and manage apps"). Called again with `accept: {source, fingerprint, powers}` it installs, and that app under that key asks nothing from then on unless it wants a power not accepted yet (`<home>/armory-trust.json` `apps`); at run time it holds only the powers accepted for it. A package that does not verify against its own source's key is still refused |
| `os_open_login` | | main | nothing |
| `os_login_done` | | login | nothing; closes the login window, emits `os://login-changed` |
| `os_lock` | | main | UR-7: locks the BattalionOS session: every BattalionOS window but the login window is hidden (FAR-LOCK-1, docs/pairing.md section 16), the login window cannot be closed, nothing passes to or from a paired computer through the link, and every shell command is refused (`[locked]`) until a sign-in; apps keep running. Refused with login off. An OS lock (Win+L) does the same when login is on and `login.lockOnOsLock`; the OS unlocking does not unlock it. Emits `os://login-changed` `{locked: true}`. UNIFY-4: a shell table body (`ShellHooks::show_login` covers the shell). Over `/v1` it locks the calling browser session (the state of `POST /v1/lock`); with login off it is refused `[not_available]` |
| `os_login_status` | | main | UR-7: `{enabled, locked, user, methods, providers, lockOnOsLock, minPasswordChars, guestEnabled, alwaysSignIn}` (`etc/users.json` `login`; `methods` = the signed-in person's sign-in methods that are set up). Never a secret |
| `os_login_set` | `enabled` | main, `os.login` | UR-7: turns login on or off (`etc/users.json` `login.enabled`, off by default). On is refused until the owner has a sign-in method, and on a home never migrated. `{enabled}`. With login on, each start opens the login window locked |
| `os_users_list` | - | main, `os.users.manage` | UR-8A: everyone in `etc/users.json`, owner first: `[{id, name, role, hasPassword}]`. Never a secret |
| `os_users_add` | `id`, `name`, `role` | main, `os.users.manage` | UR-8A: adds a person (`id` a valid slug, not taken; `name` 1 to 64 characters, what they sign in with, so no one else's; `role` a role of `etc/roles.json`, never `owner`). Refused on a home never migrated. `{id, name, role, hasPassword}` |
| `os_users_remove` | `id`, `wipe?` | main, `os.users.manage` | UR-8A: removes the record and their sign-in secrets. Their `users/<id>/` data is kept unless `wipe` is true. Never the owner, never yourself, never the last person holding `os.users.manage` |
| `os_users_set_role` | `id`, `role` | main, `os.users.manage` | UR-8A: another role for a person. The owner's role is fixed and `owner` is not assignable; the last holder of `os.users.manage` cannot lose it |
| `os_users_password_set` | `id`, `password` | main, `os.users.manage` | UR-FIX-1: an owner or admin sets or resets another person's password (argon2id through the password provider, `login.minPasswordChars` applies). Only the owner sets the owner's; a guest has none. Never logs or returns the secret. |
| `os_login_guest` | none | login | UR-FIX-1: the Guest button: signs the guest in with no password. Only while `login.guestEnabled` is on and only on a local transport (the same rule as `auto`); the one `guest` record is made on first use. The guest's `users/<id>/` is wiped when another person signs in over them. `{user}`. UNIFY-4: never on a phone (refused as guest sign-in off, Q2), never over the network |
| `os_guest_set` | `enabled` | main, `os.users.manage` | UR-8A: `login.guestEnabled`. `{guestEnabled}`. A guest's `users/<id>/` tree is wiped when they sign out (a sign-in of another person at the login window); the record stays |
| `os_users_backups_list` | - | main, `os.users.manage` | UR-8B: the UR-2 migration backups under `backup/`, newest first: `[{name, timestamp, size}]` (`name` = `user-migration-<ms>`, `timestamp` ms, `size` bytes). Other folders are not listed |
| `os_users_backup_delete` | `name` | main, `os.users.manage` | UR-8B: deletes one backup folder. Only `user-migration-<digits>` directly under `backup/`; a path, `..`, a link, a file or any other name is refused. Nothing deletes a backup by itself |
| `os_login_password_set` | `password`, `current?` | main | UR-7: sets the signed-in person's own password (argon2id in `keys/auth/<uid>/password`, never in `users.json`); `current` must match when they already have one. Shorter than `login.minPasswordChars` (default 8) is refused |
| `os_login_users` | | login | UR-7: `{enabled, locked, current, users: [{id, name, methods}]}` for the login page (guests only with `login.guestEnabled`). Never a secret. UNIFY-4: this device's sign-in screen only: over the network refused `[not_available]` (sign in at `POST /v1/login`; the list is never sent). No guests on a phone |
| `os_login_submit` | `user`, `password` | login | UR-7: signs `user` in with the `password` provider. Success unlocks the session, switches to that person when it is another one (`login.stopAppsOnSwitch` decides the previous person's apps), emits `os://login-changed` `{user, locked: false, switched}` (`switched`: another person than before), closes the window, `{user}`. Failure: "the password did not match", nothing changes. Recovery: `bos-app users reset-login <uid>` turns login off. UNIFY-4: this device's sign-in screen only (over the network: `POST /v1/login`) |

| `os_update_app` | `id`, `now?`, `accept?` | main | `{id, from, to}`, or the `differentSource` confirm of `os_install_app` (TRUST-1: the app's source now carries another key than the pinned one, no recorded rotation; accepted, it updates in place under that key, data kept), or `{id, notReady: true, version, reason, etaMs}` when the running app did not get ready within `armory.prepareWaitMs` (UPDATE-LIVE-1: the new version is staged first, the app is asked to get ready and the update applies by itself once it is; `now: true` = "Update now", the app checkpoints at once). Refused: up to date, bad signature. Stops and starts only this app; emits `os://app-updated` when it is done |
| `os_set_app_channel` | `id`, `channel` | main | nothing. Moves an installed app to another channel its catalog entry lists (refused: not installed, or a channel the entry does not list). Installs nothing: only the app's channel is saved, then the channel's feed is read (a channel with no feed is no offer, not an error). An update from there still refuses a version not newer than the installed one |
| `os_switch_app_source` | `id`, `source`, `fingerprint` | main | `{id, from, to}` (KEY-MISMATCH-UPDATE-1). Installs the version `source` offers in place of the installed one and pins that source's publisher key: "Test version X from <source>" (an `os_catalog` `switches` offer) and the way back to the release. `fingerprint` is the key fingerprint the person confirmed; another one is refused with the real one and changes nothing. Newer or older both go; the same version, or a lower state schema, is refused. The app's data is kept; a failed start rolls back to the installed version under its old key. An update (`os_update_app`) only ever comes from a source signed by the pinned key |
| `os_update_app_local` | `id`, `source`, `fingerprint?` | main | `{id, from, to}`, or `{id, confirm: "trustsSource", source, fingerprint, keeps, message}` (APP-COMPAT-1). "Update x (local build: <repo>)": installs the newer version local repo `source` (an `os_catalog` `localBuilds` offer) offers, in place; data and permissions kept. A build signed by another key than the app's needs the repo trusted once as a developer source: without trust the answer is the confirm (that key's `fingerprint`, the privileged permissions the app `keeps`) and nothing changes; called again with `fingerprint`, the repo is trusted from then on (`<home>/armory-trust.json`) and later builds apply with no confirm. An incompatible build is refused before any download. The origin becomes the repo; the release it replaced is kept for `os_app_back_to_release`. A local repo has no channels |
| `os_app_back_to_release` | `id` | main | `{id, from, to}` (APP-COMPAT-1). The app runs a local build: installs the version its release source (`os_catalog` `origins[id].release`) offers again, newer or older, under the release's key (no confirm: it was the app's key before); data and permissions kept |
| `os_update_later` | `id` | main | `{id, pending}`: "Later". The app is told to carry on; the version applies by itself at the app's next `os_start_app` or the next moment it is idle (checked every `armory.pendingCheckMs`) |
| `os_rollback_app` | `id` | main | `{id, from, to}`; refused when there is no previous version or the state schema changed |
| `os_remove_app` | `id` | main | `{ok}`; closes the app's window, stops it, deletes its versions; its state folder stays |
| `os_exit` | | main | nothing; ends the OS process only (see Lifetime) |

Added by BOS-10b. Every command above runs the Armory action on a blocking thread and, when it ends
(done or failed), emits `os://app-state`. Errors are the Armory's own text, shown with a Retry.

Added by BOS-10c. Both are for an app window only (the `app-*` capability); `main` and `login` are refused. The app is the
window that calls (its label from the runtime); neither takes an id.

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_badge` | `count?` (number), `text?` (string) | `app-<id>` | nothing. Sets the caller's own badge: a count (above 99 shows `99+`) or a text of up to 8 characters, not both; `count` 0, an empty text, or neither clears it. The desktop icon shows it (`badge` in `os_list_apps`), and so do the app window's taskbar button (an overlay dot on Windows, the badge label where the OS has one) and its title `(<badge>) <id>`. It is cleared when the app stops (`os_stop_app`), is updated, rolled back or removed, or is no longer running when `os_list_apps` is read |
| `os_show_desktop` | | `app-<id>` | nothing. Brings `main` to the front (shown, un-minimized, focused) and minimizes the calling app window; the window stays open and the app keeps running |

`os_list_apps` rows also carry `badge`: the running app's badge text, or null; `channels`: the channel names the app's catalog entry lists (cached catalog, empty when unknown); and `channelVersion`: the version the app's channel's cached feed names, newer or not, or null when that channel has no build yet.

Added by BOS-17 (an app opens inside the window). Both are for `main` only (the shell). An app's page is drawn by the shell in a frame, so it
has no window label of its own: the shell takes the app id from WHICH frame sent a message, and acts for that app with these.

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_app_page` | `id` | main | `{id, version, origin, url}`: starts (or reuses) the page server of app `id` on the app's one kept page port and gives the frame's origin and entry url. An update replaces the server on the same port |
| `os_frame_badge` | `id`, `count?`, `text?` | main | nothing. `os_badge` for the app of a frame (same rules for `count` and `text`) |

### The page in a frame (BOS-17)

- The page is drawn in a frame in the shell's app area, from its own origin `http://127.0.0.1:<port>` (the app's page server). The frame is
  hidden, never reloaded, on minimize or switch; Close removes it. An update loads the new version in the frame.
- **Android (AND-3b):** no page server and no port. `os_app_page` answers origin `http://<id>.bos.localhost` and adds `files`
  (`{root, pageDir, csp}`: the version folder, the entry page's folder, the same CSP); the app's slot serves the page from them by
  request interception (docs/apps/android.md).
- **Port and origin.** `battalion_host::uiport`: each app with a `ui` has one page port, chosen once and kept in `<home>/ui-ports/<id>`, the
  same between runs, updates and OS restarts. Before the app starts the OS gives the origin as `BATTALION_UI_ORIGIN` and `uiOrigin` in the
  context (docs/app-abi.md); the app lets exactly that origin reach its socket and refuses others (403). What the page saved goes by its
  origin, so a kept port that another program holds (or Windows has reserved) stays the app's: a second port (`ui-ports/<id>.other`)
  serves until the next start, the app and its page are told that one, and a notice says so.
- **CSP of the page server:** `default-src 'self'`; scripts, styles, images, fonts and fetch/socket may also come from the app's own url (read
  at each request, so a restarted app on a new port is followed). Nothing else.
- **Messages.** The page calls the OS with `window.parent.postMessage({bos: 1, id, cmd, args}, "*")`; the shell answers the frame with
  `{bos: 1, id, ok, result}` or `{bos: 1, id, ok: false, error}`. The app id is the frame's (the frame the shell made, found by
  `event.source`, and its origin must equal the frame's origin); an id in the message is never used. Allowed: `os_window_info`,
  `os_app_status`, `os_app_health`, `os_close_app_window`, `os_badge`, `os_show_desktop`, with today's results and arguments (`id`
  may be omitted or equal to the frame's own; any other is refused), and from BOS-25 the five native calls below. Everything else is refused. A frame the shell did not make gets
  nothing. The frame has no `main` command rights (the capability for `main` has no remote url).
- `os_close_app_window` from a frame = Close (the view ends; the app keeps running). `os_show_desktop` = Minimize (the view keeps its state).

### The window's title bar (BOS-27)

The OS window `main` has no Windows title bar (decorations off). The shell draws its own: black, thin border, the BattalionOS mark, the
name of the app on screen (if any), and minimize / maximize / close, always on top of the desktop, the Armory, first run and any open
app (an app's frame starts under it). Apps are not involved: no message, no manifest field. The bar is a Tauri drag region (drag, double
click to maximize); thin strips on every edge and corner (above the frames) resize the window; Windows snap works. The buttons do what
the Windows ones did: Close hides the window (the OS and the apps go on, see Lifetime). Only `main` has the window rights this needs
(`core:window:allow-minimize`, `-toggle-maximize`, `-start-dragging`, `-start-resize-dragging`, `-is-maximized`, and the existing
`-close`); an app's frame and app windows have none.

### Native calls of a page in a frame (BOS-25)

An app's page in a frame has no window of its own, so it asks the OS for what a window of its own would do. Same message form, same
identity rule (the frame that asked; an `id` in the message is never used, any other than the frame's is refused). Each call needs the
one permission of its kind in the app's installed `app.json` (`permissions`, read at every call); without it the call is refused with
the permission's name. Nothing else is added: files and the clipboard are the frame's own (`<input type=file>`, and `allow="clipboard-read; clipboard-write"` on the frame).

| Page message `cmd` | Args | Permission | Result |
|---|---|---|---|
| `os_pick_folder` | `title?` | `files.user` | the chosen folder path, or null when cancelled. The app-api client waits as long as the dialog is open (no call timeout, like `os_pick_file` and `os_phone_call`; OS-LOCAL-CHANNEL-2) |
| `os_pick_file` | `title?` | `files.user` | the chosen file path, or null when cancelled |
| `os_open_external` | `url` | `network` | nothing; opens the system browser. Only `http`, `https` and `mailto` (no spaces or control characters, up to 2048 bytes); any other is refused |
| `os_login_window_open` | `url` | `login.window` | nothing; the OS opens a window (no capability, its own data folder `webview/<id>-login`) showing `url` (`http`/`https` only). A second call replaces it |
| `os_login_window_close` | | `login.window` | nothing; closes it (none open is not an error) |
| `os_notify` | `title`, `text?` (or `body?`), `tag?`, `route?` | `notifications` | nothing; a notice for the app. Phone: on the app's own channel (AND-4). Desktop (OS-NOTIFY-1): a notice inside BattalionOS naming the app (a toast on its desktop and a row in the tray list), never a host OS toast (PUSH-1: also queued for the paired phones while "Send notifications to my phone" is on, `os_pc_repo_notices`); a repeat with the same `tag` replaces the shown one; at most 10 a minute per app. A click restores BattalionOS, brings the app forward and sends its frame `{bos: 1, event: "os_notify_click", tag, route}`. `title` up to 80 characters, `text` up to 400, `tag` up to 64 of `A-Za-z0-9_.:-`, `route` up to 512 |
| `os_scan_code` | | `scan.code` | the text of the QR code the OS scanned, or null when cancelled (AND-4, phone only); the page never gets the camera |
| `os_phone_call` | `number`, `label?`, `onBehalfOf?` | `phone.call` | `{placed, how: "call" \| "dialer" \| "cancelled"}` (PHONE-1, phone only). The OS shows its own confirm sheet first, always: "<app> (for <onBehalfOf>) wants to call <label> (<number>)", Call / Cancel. `number`: an optional leading `+` and 3 to 15 digits; spaces and `-.()/` and a `tel:` prefix are dropped; letters, `*`, `#`, `,`, `;` are refused (`bad_args`). `label` and `onBehalfOf` up to 60 characters; any other argument is dropped. Desktop: refused, "calls are only on the phone" (`not_available`) |

The shell serves them with these commands (the app id is the frame's). WINDOW-MODEL-2: a native window `win-<id>-<n>` (a pop-out,
or an app opened in its own window) serves its frame with the same commands for its own app `id` only (`access::authorize_frame`),
with the same manifest checks, so a page has the same API in every window kind; its host page also passes the events below to
its frame. `os_frame_phone_call` and `os_frame_badge` stay main only (a native window sets its badge with `os_win_set`). In a
native window an `os_open_with` that needs the person's choice opens nothing (`{opened: null, path}`): the chooser is the shell's.

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_frame_pick_folder` | `id`, `title?` | main, `win-<id>-<n>` | path or null. UNIFY-4: a shell table body; the picker is the host's (`ShellHooks::pick`): a server answers `[client_picks]` (the browser's in-app picker), a phone `[not_available]` (no general folder pick) |
| `os_frame_pick_file` | `id`, `title?` | main, `win-<id>-<n>` | path or null (a phone: the system picker's file, which may be a `content://` URI). UNIFY-4: a server answers `[client_picks]` |
| `os_frame_open_external` | `id`, `url` | main, `win-<id>-<n>` | null when the host opened it (desktop, phone); UNIFY-4: a server answers `{client_opens: url}` and the browser opens it |
| `os_frame_login_open` | `id`, `url` | main, `win-<id>-<n>` | nothing |
| `os_frame_login_close` | `id` | main, `win-<id>-<n>` | nothing |
| `os_frame_notify` | `id`, `args` (the page's `os_notify` args) | main, `win-<id>-<n>` | nothing; emits `os://os-notice` to the shell, which shows the notice inside BattalionOS (OS-NOTIFY-1; never a host OS toast) |
| `os_notice_click` | `id`, `tag?`, `route?` | main | nothing; the person clicked an in-OS notice: emits `os://app-open` and `os://frame-notify-click` (OS-NOTIFY-1) |
| `os_take_os_notices` | | main | the OS's own waiting notices ("BattalionOS recovered"), once, shaped as `os://os-notice` with an empty `id` (OS-NOTIFY-2) |
| `os_frame_phone_call` | `id`, `cmd`, `args?` | main | `{call, args}` checked for the app's slot (AND-4) |
| `os_telemetry_get` | | main | the telemetry settings, the live minute and the histogram bounds (WEB-7; right `os.telemetry.read`) |
| `os_telemetry_range` | `from?`, `to?` (seconds), `group?` (`minute`, `hour`, `day`) | main | the written minutes of `[from, to)`, grouped (WEB-7; right `os.telemetry.read`) |
| `os_telemetry_set` | `enabled?`, `retainDays?`, `maxMb?`, `prometheus?` | main | the stored settings; switches the sampler or changes its retention (WEB-7; right `os.settings`) |
| `os_telemetry_clear` | | main | nothing; deletes the telemetry folder (WEB-7 "Clear telemetry"; right `os.settings`) |

Events to the shell: `os://frame-login-url` `{id, url}` (the sign-in window reached a web address) and `os://frame-login-closed` `{id}`.
The shell sends them on to that app's frame only, as `{bos: 1, event: "os_login_url", url}` and `{bos: 1, event: "os_login_closed"}`.
`os://os-notice` `{id, app, title, text, tag, route}` (OS-NOTIFY-1, to the main window only): app `id` showed a notice; the shell draws a
toast on its desktop and a row in the tray's notice list. `os://frame-notify-click` `{id, tag, route}` (BOS-NOTIFY-1, a desktop notice was clicked) goes to that app's frame only as
`{bos: 1, event: "os_notify_click", tag, route}`.

#### On a phone (AND-4)

The same page messages, the same `answer()` in the shell: the shell asks `os_frame_phone_call` (the host reads the app's installed
`app.json`, refuses an undeclared call with the permission's name, and cleans the arguments), then hands `{call, args}` to the app's
own slot, which runs it with Android and answers through the hub:

| `cmd` | On Android | Result |
|---|---|---|
| `os_pick_file` / `os_pick_folder` | the system document picker (Storage Access Framework); the slot keeps read access | a `content://` address (a phone has no file paths), or null |
| `os_open_external` | an intent (`ACTION_VIEW`; `mailto` = `ACTION_SENDTO`) | nothing; "No app on this phone opens that link" when none does |
| `os_notify` | a notification channel per app (`bos-app-<id>`, named after the app); `POST_NOTIFICATIONS` is asked at the first notice | nothing; refused with a plain sentence when the person says no |
| `os_scan_code` | the Google code scanner (QR only); BattalionOS asks for no camera permission and the page gets only the text | the text, or null |
| `os_phone_call` | the OS's own confirm sheet (a Material dialog in the app's slot; the app's name comes from the hub, never the page). Call: `ACTION_CALL` with `CALL_PHONE`, asked once at the first confirmed call; when it is denied (now or before), `ACTION_DIAL` opens the phone's dialer with the number filled in. Cancel or Back: nothing | `{placed: true, how: "call"}`, `{placed: false, how: "dialer"}`, `{placed: false, how: "cancelled"}` |

`process.spawn` is never granted on a phone, even when `app.json` declares it: any call that would start a program is refused
("starting a program is never allowed on a phone"). The sign-in window calls are not served on a phone yet.
### File calls of a page in a frame (FS-API-1)

BattalionOS has ONE root folder: the setting `fs.root` (os.json `{"fs": {"root": "D:\\Data"}}`), by default the OS's own
`BattalionOS Files` folder in the user's home folder (`%USERPROFILE%\BattalionOS Files`, `$HOME/BattalionOS Files`), created when
missing and shown in Settings (Start menu).

**The default root (BOS-FSROOT-1).** An explicit `fs.root` is used as is, whatever it holds. With `fs.root` unset the OS picks the
first of these, every time it opens the root, and never moves or deletes a file:

1. `<home>/BattalionOS` (the default before BOS-FSROOT-1) when it holds the OS marker `.battalionos-root` and no `.git`: an OS that
   made it keeps its files. A `BattalionOS` folder without the marker (a source checkout, or anyone's own folder) or with a `.git`
   (a repo folder, or a worktree's `.git` file) is passed over and left untouched.
2. `<home>/BattalionOS Files`, then `BattalionOS Files 2` ... up to `fs.defaultRootTries` names: the first that is missing or empty
   (the OS creates it and writes the marker) or already has the marker and no `.git`. A non-empty folder without the marker, or any
   folder with a `.git`, is passed over.

Each folder passed over is logged once (`battalion-fs: default root: not using <path> (<why>)`). When every name is taken the root
answers `no_root` (set `fs.root`). The marker is the OS's: it is left out of the root's listing and every call that names it is
refused (`leaves_root`). A folder the OS made before BOS-FSROOT-1 has no marker, so it is passed over like any other: its files stay
where they are; set `fs.root` to it to keep using it. On a phone the default is unchanged (below).
An app with `files.read` in its installed `app.json` may reach anything under it, nothing outside it. Same message form and identity
rule as BOS-25. `files.user` (the pickers) is unchanged and does not grant these calls. The write side is FS-API-2.

Every `path` is RELATIVE to the root, `/`-separated; `""` (or no `path`) is the root itself. It is resolved once, in
`battalion-host::fs`. Refused (`bad_path`): absolute paths, a drive or a stream (`:`), `\`, `.` or `..` segments in any position,
empty segments, control characters, `< > " | ? *`, a name ending in a dot or a space, device names (`CON`, `PRN`, `AUX`, `NUL`,
`COM0`-`COM9`, `LPT0`-`LPT9`, `CONIN$`, `CONOUT$`, with any extension or case), and a path longer than `fs.maxPathChars`. Then the
file is opened and the open handle's real path (links and junctions followed) must still be under the root, checked at the open so a
link swapped in after a check cannot win (`leaves_root`). A link or junction inside the root to a place inside it is followed; one
pointing out is listed (`kind: "link"`) but never followed. The OS's own home is out of reach even when it lies under the root.

| Page message `cmd` | Args | Permission | Result |
|---|---|---|---|
| `os_fs_list` | `path?`, `cursor?`, `limit?` | `files.read` | `{entries: [{name, kind: "file"\|"dir"\|"link", size, modified}], cursor}` sorted by name; `cursor` is null on the last page, else passed back for the next; at most `fs.listMax` a page |
| `os_fs_stat` | `path?` | `files.read` | `{name, kind, target: "file"\|"dir", size, modified, created, readonly, display}`; `display` is a path for a person to read, never to be passed back |
| `os_fs_read` | `path`, `offset?`, `length?`, `as?: "text"\|"base64"` | `files.read` | `{data, size, offset, length, eof}`; at most `fs.readMaxBytes` an answer (read on from `offset + length`). `text` (the default) needs UTF-8 (`not_text` otherwise) and ends a chunk on a character boundary |
| `os_fs_watch` | `path?` | `files.read` | `{watch}`; the path itself and, for a folder, its direct entries are watched (every `fs.watchPollMs`). Changes come to that app's frame only as `{bos: 1, event: "os_fs_changed", watch, path, change: "created"\|"changed"\|"removed"}`. At most `fs.watchMax` an app |
| `os_fs_unwatch` | `watch` | `files.read` | nothing; another app's watch id is `no_such_watch` |

An error is a string ending in its code in brackets, e.g. `path leaves the OS root [leaves_root]`: `bad_path`, `leaves_root`,
`not_found`, `not_a_folder`, `not_a_file`, `not_text`, `too_many_watches`, `no_such_watch`, `bad_args`, `no_root`, `io`. No error
names an OS path.

Settings (os.json `fs`, each with a default): `root` (the default root above), `defaultRootTries` (9), `readMaxBytes` (4194304), `maxUploadMb` (512; WEB-6, the most one `POST /v1/upload` takes), `listMax` (1000),
`watchMax` (32), `watchPollMs` (1000), `maxPathChars` (1024).

The shell serves them with these main-only commands:

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_frame_fs` | `id`, `cmd` (one of the `os_fs_*` above), `args?` | main, `win-<id>-<n>` | the call's result; the host checks `files.read` in the installed manifest of app `id`. Desktop and Android (FS-API-AND-1) |
| `os_fs_info` | `path`?, `cursor`? | main | `{root}`: the OS root folder's real path (created when missing), for Settings. LOCALREPO-PHONE-1: with `path` also `{entries, cursor}`, one page of that folder of the caller's own Files (the shell's in-app picker on a phone) |

Event to the shell: `os://frame-fs-changed` `{id, watch, path, change}`; the shell sends it on to that app's frame only (above).

**On Android (FS-API-AND-1).** The same calls, path rules, typed errors and permissions as the desktop; the phone registers the
same main-only commands (`os_frame_fs`, `os_frame_fs_close`, `os_fs_info`, `os_frame_store`, `os_frame_open_with`,
`os_open_with_pick`, `os_open_with_defaults`, `os_frame_open_file_take`).

| Call | Desktop | Android |
|---|---|---|
| default root (`fs.root` unset) | `<user home>/BattalionOS Files` (the default root rules above) | `<app data>/BattalionOS`: the OS app's own private storage, beside the OS home (`<app data>/os`), never under it. Removed with the app. `fs.root` in os.json still overrides it |
| `os_fs_list` / `stat` / `read` / `write` / `mkdir` / `rename` / `copy` / `delete` | yes | yes, same |
| `os_fs_watch` / `unwatch` | poll every `fs.watchPollMs` | the same poll |
| `os_fs_trash` | the recycle bin | refused `[io]` ("no recycle bin ... use os_fs_delete"): delete only |
| `os_fs_roots` | local + os.json `roots` | the same list; a remote root works only when its url is reachable from the phone (a loopback `bos-fs-service` on a PC is not, so such a root answers its connection error) |
| `os_store_*` | yes | yes (a file in the OS home) |
| `os_open_with` | between installed apps | the same, between installed page apps |

A shared folder picked once through Android's document picker (a persisted SAF tree URI) as the root is not done: SAF is not a
path, so the path rules above cannot hold on it. Pick files from shared storage with `os_pick_file` / `os_pick_folder`.

### File calls, write side (FS-API-2)

Same root, path rules, message form and `os_frame_fs` route as FS-API-1; these need `files.write` (which `files.read` does not
grant, nor the other way round). The parent of every target is opened and checked like a read (TOCTOU), and the last name is acted
on WITHOUT following it: a link or junction there is renamed or deleted as the link, its target is untouched. Both ends of a rename
or copy must be under the root. The root itself (`""`) and the OS's own home are never written over, renamed, trashed or deleted.

| Page message `cmd` | Args | Permission | Result |
|---|---|---|---|
| `os_fs_write` | `path`, `data`, `as?: "text"\|"base64"`, `overwrite?` (default true) | `files.write` | `{size}`; atomic: written to a hidden temp beside the file, flushed, then renamed over it, so a reader sees the old file or the new one, never a part. At most `fs.writeMaxBytes` (`too_large`). `overwrite: false` refuses an existing name (`exists`) |
| `os_fs_mkdir` | `path` | `files.write` | nothing; one folder, its parent must exist; `exists` if taken |
| `os_fs_rename` | `from`, `to` | `files.write` | nothing; moves or renames; never over an existing name (`exists`), never a folder into itself |
| `os_fs_copy` | `from`, `to` | `files.write` | `{entries}`; a file or a whole folder to a new `to`. Every source is checked before anything is written (a link out anywhere inside fails the copy, `leaves_root`); built in a temp beside `to` and renamed into place, so a failed copy leaves nothing. At most `fs.copyMaxEntries` |
| `os_fs_trash` | `path` | `files.write` | nothing; to the OS recycle bin (Windows). A link is refused (delete it). Elsewhere `io` until a bin is wired |
| `os_fs_delete` | `path`, `recursive?` | `files.write` | nothing; a file, an empty folder, a folder with `recursive: true` (`not_empty` otherwise), or a link/junction, which is removed as the link. A recursive delete never goes through a link inside |

### Folders apps can't see (FS-PRIVATE-1)

`fs.private` in `os.json`: folders relative to the root, default `["Dev/work", "Dev/local-repo/keys", "Dev/local-repo/test-keys"]`. No
app, paired computer or browser reaches one: every call on it or on anything in it is `private`, whether or not the name exists.

- **By where it really is.** The check is on the real path of the open file, as for the root, so a link, a short 8.3 name or another
  case ends the same way. A private folder that is itself a link is hidden at both places.
- **Lists and watches** leave it out. `os_fs_list` then has `hidden`: how many were left out, so a page can say so.
- **A folder above it** is not moved, copied, put in the bin or deleted by an app (`private`, with a text that says why). The same for
  a link on the way to it. Between two roots the copy is refused before anything is written.
- **The whole computer's setting.** A person's `user.json` does not change it, and it counts for the OS root (the owner's Files), not for
  the Files of another person. When the list cannot be read (a damaged `os.json`, a wrong type) file calls answer `no_root`: the OS does
  not guess which folders to show.
- **What it is not.** It is a rule for the OS's file calls. An app with a program part, and a terminal, run as the Windows account and
  read the disk without them. A hard link made elsewhere to a file in a private folder is that other place's file.
- The OS's own parts (the local repo in `Dev/local-repo`, updates, collection sync) read the disk themselves and are not affected.

More error codes: `is_root`, `exists`, `too_large`, `not_empty`. More settings: `writeMaxBytes` (16777216), `copyMaxEntries` (10000).

When the shell closes an app's frame it calls `os_frame_fs_close` and the app's watches end; stopping the app drops them too.

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_frame_fs_close` | `id` | main | nothing; drops every file watch of app `id` |

### File roots (FS-REMOTE-2)

Every `os_fs_*` call above takes an optional **`root`** (a root id, `^[a-z0-9][a-z0-9-]{0,31}$`). Missing, `null` or `"local"` is
the OS root: the call is exactly what it was before roots existed. Any other id is a remote root configured in `os.json`, or
`no_root`. Paths stay relative to the root they name, under the same rules. The same `files.read` / `files.write` apply on every
root. An "open with" grant is of the local root only: a call naming another root is never allowed by it.

| Page message `cmd` | Args | Permission | Result |
|---|---|---|---|
| `os_fs_roots` | `retry?` | `files.read` | `[{id, label, kind: "local"\|"remote"\|"peer", writable, trash, status?}]`, `local` ("This device") first, then remote roots, then (PAIR-3) the caller's paired computers. No url and no token. `retry: <peer root>` reconnects that computer's link now (a dialer waiting out its backoff dials at once); the answer is the list as it is then |

A remote root is a `bos-fs-service` (`tools/fs-service`, docs/plans/FS-REMOTE-PLAN.md) the host calls over HTTP:
`os.json` `{"fs": {"roots": [{"id": "nas", "label": "Home NAS", "url": "http://127.0.0.1:47310", "tokenFile": "nas.token", "timeoutMs": 30000}]}}`.

- `url` must be `http://127.0.0.1:<port>` or `http://[::1]:<port>` for now; any other entry (another host, `https`, a path, a bad
  or repeated id, `local`, no `tokenFile`) is left out.
- `tokenFile` (relative = beside `os.json`) is read by the host at each call. The token is never in an answer, an error or an event;
  a page sees only the root id. A missing or wrong token is `unauthorized`.
- The service's refusals keep their `<text> [<code>]` form (the same typed errors). More codes on a remote root: `unauthorized`,
  `unreachable` (the service cannot be reached), `unsupported` (`os_fs_trash`: a remote root is delete-only, `trash: false`),
  `busy`. `timeoutMs` (default 30000) bounds one call.
- `os_fs_watch {root}` opens one `POST /v1/watch` stream (SSE) held by the host; its changes come as the same `os_fs_changed`
  event with `root` added (a local root's event is unchanged). `os_fs_unwatch` ends it; at most `fs.watchMax` remote watches an
  app; closing the frame ends them all.
- The shell route is the same `os_frame_fs`; `os://frame-fs-changed` carries `root` for a remote watch.

**Peer roots (PAIR-3, docs/pairing.md section 8).** A paired BattalionOS computer is a root of `kind: "peer"`: one per pairing the
caller made (another person's pairings are never listed for them), `id` = the pairing id, `label` = the name it has on this side
(renamable with `os_peer_set`). Its calls go over the pairing's link and run on the far side as the person who paired there, on
their own Files.

- `status`: `online`, `offline`, `connecting`, `locked` (unlock your keystore) or `unpaired`, from memory (never a probe). A call with
  no live link answers `unreachable` at once; on a live one it waits at most `peers.callTimeoutMs` (`timeout`).
- `writable`: what the far side's grant allows (sent by it when the link opens and again when the grant changes); the far side
  checks every changing call all the same (`permission`). `trash: false`: `os_fs_trash` is `unsupported` (delete-only, as a remote root).
- `os_fs_watch {root}` is served by the far side; its changes come back over the link as the same `os_fs_changed` event with `root`.
- Copy and move with another `toRoot`, upload and download (`/v1/upload`, `/v1/files` `?root=`) work as on a remote root.
- A status change: `os://frame-fs-changed` `{id, root, status}` to each app of that person that listed roots; the shell sends the
  app's frame `{bos: 1, event: "os_fs_root_status", root, status}`.


### Copy and move between roots, append (FS-REMOTE-3)

- `os_fs_write` takes **`append?`** (default false). `append: true` adds `data` at the end of the file and creates it when missing;
  it is not atomic (a reader may see part of the new bytes) and `overwrite` is not looked at. At most `fs.writeMaxBytes` a call.
  The answer is `{size, total}` (bytes added, the file's new length). An existing file is opened, then its real path checked (a
  link out is `leaves_root`); a missing one is created without following a link. Same on a remote root (the service runs the same code).
- `os_fs_copy` and `os_fs_rename` take **`toRoot?`** (a root id) and **`job?`** (1 to 64 characters). Missing `toRoot`, or the
  same root as `root`, is the one-step same-root call, unchanged. Another root: the host carries it between the two roots with the
  calls each root already answers, so each end keeps its own path rules:
  1. the source is stat'ed and, for a folder, listed (every page) before anything is written; at most `fs.copyMaxEntries`
     entries and `fs.crossCopyMaxBytes` bytes (default 8589934592), else `too_large`. A taken `to` is `exists`.
  2. each file is read in chunks of `min(fs.readMaxBytes, fs.writeMaxBytes)` as base64 and written to a hidden temp beside `to`
     (`.<name>.bos-xfer-...tmp`; the first chunk with `overwrite: false`, the rest with `append: true`);
  3. each file is checked: its written size must be its source size; a file of one chunk is also read back and its sha-256
     compared (a larger one is checked by size only);
  4. the temp is renamed to `to` on its root. Any failure or a cancel removes the temp; the source is never changed.
  5. a move (`os_fs_rename`) deletes the source (recursive) only now. If that delete fails, the error says the copy is in place.
  The answer is `{entries, bytes}` for both (a move answers it too).
- With a `job`, the frame gets **`os_fs_progress`** events `{bos: 1, event: "os_fs_progress", job, entries, totalEntries, bytes,
  totalBytes}` (at most one per 100 ms, the last always), and may stop it:

| Page message `cmd` | Args | Permission | Result |
|---|---|---|---|
| `os_fs_cancel` | `job` | `files.write` | nothing; the job's own call then fails with `cancelled`, its temp removed. A job not running (or another app's) is `bad_args` |

Closing the app's frame cancels its running jobs. New error code: `cancelled`. New setting: `crossCopyMaxBytes`.

### The app's own store (APP-API-1)

A small key/value store for each app (settings, the last folder, recent items), kept in the app's own state folder
`<home>/data/<app>/store.json` (`{"schema": 1, "values": {...}}`, written atomically). No permission: the store is always the
calling frame's app's own, the app is never an argument, so an app can never read or change another app's store. It survives
updates and is kept on remove like the rest of the state folder. Same message form as the file calls; the client package is
[`@battalionos/app-api`](apps/app-api.md). Schema: `crates/battalion-app-api/schemas/store.schema.json`.

| Page message `cmd` | Args | Permission | Result |
|---|---|---|---|
| `os_store_get` | `key` | none | the value, or `null` when the key is not set |
| `os_store_set` | `key`, `value` (any JSON) | none | nothing; `value: null` deletes the key. Refused with nothing written when the file would pass `store.maxBytes` (`too_large`) |
| `os_store_delete` | `key` | none | `true` when the key was there, else `false` |
| `os_store_list` | `prefix?` | none | the keys, sorted, that start with `prefix` (all without one); at most `store.listMax` |

A key is 1 to `store.maxKeyChars` characters, no control characters (`bad_args`). Error codes (the `[code]` at the end of the
message): `bad_args`, `too_large`, `bad_app`, `io`. Settings (`store` in `os.json`): `maxBytes` (1048576), `maxKeyChars` (256),
`listMax` (10000).

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_frame_store` | `id`, `cmd` (one of the `os_store_*` above), `args?` | main, `win-<id>-<n>` | the call's result, on app `id`'s own store; `id` must be an installed app |

### Open with (OPEN-WITH-1)

An app declares the files it opens in `app.json` `fileTypes` ([create.md](apps/create.md#every-field)). Any app's page may ask
the OS to open a file under the OS root in another app. The caller needs NO permission beyond knowing the path, but the path
must resolve (links followed) to a file under the OS root (`battalion-host::fs`, the one place paths are checked:
`bad_path`, `leaves_root`, `not_found`, `not_a_file`).

The OS picks the receiver: the app named by `appId` (it must be installed, have a page and declare a type that covers the
file, else `no_such_app`); else the remembered default for the file's extension, while it still covers it; else the person
chooses in the shell's "Open with" chooser, which lists only the installed apps with a page whose `fileTypes` cover the file
(by extension, or by the MIME type the OS looks up from the extension; `text/*` covers every text type). The chooser is shown
even when one app matches: the person, not the OS, decides who receives a file. "Always use this app" remembers the choice
per extension in `<home>/state/open-with.json` (`{"schema": 1, "defaults": {"md": "notes"}}`); Settings list the defaults with
Forget. No matching app at all is `no_app`.

The receiver's view is opened (`os://app-open`) and the file is queued for it. Its page takes the queued paths with
`os_open_file_take` (at load, so a file handed over before the page ran is not lost) and is told of each new one by an
`{bos: 1, event: "os_open_file", path}` message. **A one-file grant, not `files.read`:** when the receiver lacks `files.read`,
the OS grants it `os_fs_read` and `os_fs_stat` of exactly that path and nothing else (not its folder, not a list, not a
write), until its frame closes or the OS exits. Least privilege: an editor that is only ever handed files needs no reach over
the whole root, and the opener never hands over more than the one file the person chose. Writing the file back needs
`files.write` (a later save grant may lift that). An app with `files.read` gets no grant (it needs none).

| Page message `cmd` | Args | Permission | Result |
|---|---|---|---|
| `os_open_with` | `path`, `appId?` | none | `{opened, path}`: the app that received it, or `opened: null` when the person cancelled the chooser |
| `os_open_file_take` | | none | the paths handed to this app since it last asked, oldest first, each once |

Error codes: `bad_args`, `no_such_app`, `no_app`, `bad_path`, `leaves_root`, `not_found`, `not_a_file`, `no_root`, `io`.
Schema: `crates/battalion-app-api/schemas/open.schema.json`. Not on a phone yet ("not available on this device yet").

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_frame_open_with` | `id` (the calling frame's app), `args: {path, appId?}` | main, `win-<id>-<n>` | `{opened, path}`, or `{choose: [{id, name, label}], path, ext}` when the person must choose |
| `os_open_with_pick` | `path`, `appId`, `always?` | main | `{opened, path}`: the person's choice in the chooser (the app must still cover the file); `always` remembers it |
| `os_open_with_defaults` | `clear?` (an extension) | main | `{ext: appId}`, the remembered defaults, after forgetting `clear` |
| `os_frame_open_file_take` | `id` | main, `win-<id>-<n>` | the paths handed to app `id` (`os_open_file_take`) |

### App actions agents call (CAL-AGENT-1)

An app declares the actions it offers in `app.json` `actions` (`{"events.add": {"title": "Add events", "write": true}}`). An
agent asks through the inbox (`bos-app action <app> <action> --args <json> --agent <name>`, or the Infantry tool
`infantry_app_action`). A `write` action waits for the person's Allow / Decline (`os_action_requests`, `os_action_answer`),
showing the exact arguments; a list in the arguments is still one request, so one approval. A read runs at once. The OS opens
the app's view (`os://app-open`) and tells its frame (`{bos: 1, event: "os_app_action"}`); the page takes the calls and
answers each one, so the app's own rules and store apply and its open window shows the change. Generic: the OS knows no action
by name. Details: [apps/app-actions.md](apps/app-actions.md).

ENGINE-ACTIONS-1: an app whose manifest names `actionCall` (a path of its process part) is answered by its engine, not its page:
the OS starts the engine if it is stopped and calls `POST <actionCall> {rid, action, args, previewOf?}` with the app's per-start
token (`{ok: true, value}` | `{ok: false, error}`), for the plan preview, a read, and a write after the person's Allow. No window or
page is needed, so `bos-server` answers too (it reads the inbox's action requests every `armory.inboxPollMs`; the person's Allow is
`os_action_answer`, as on the desktop). `armory.actionEngineTimeoutMs` bounds one call. An app without `actionCall` is answered by its page as before.

| Page message `cmd` | Args | Permission | Result |
|---|---|---|---|
| `os_app_action_take` | | none | `[{rid, action, args}]`: the calls handed to this app and not answered yet, oldest first (given again until answered) |
| `os_app_action_done` | `rid`, `ok`, `result?`, `error?` | none | `{state: "done"\|"failed"}`; only for a call handed to this app (`wrong_state` otherwise) |

Schema: `crates/battalion-app-api/schemas/actions.schema.json`. Not on a phone yet.

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_frame_action_take` | `id` | main, `win-<id>-<n>` | the calls handed to app `id` (`os_app_action_take`) |
| `os_frame_action_done` | `id`, `args: {rid, ok, result?, error?}` | main, `win-<id>-<n>` | app `id`'s answer (`os_app_action_done`) |

### Services (SVC-APP-1)

The OS serves no Services or server-relay call any more: `os_frame_services` and the `os_services_*` calls
(CM-A7), `os_services_resolve` / `_fetch` / `_credentials` (CM-A9) and `os_pc_services*` (CM-B8) left with the Services app,
which ships its engine as its own process part
([battalionos-services](https://github.com/SuperiorSoft-LLC/battalionos-services), `docs/engine-api.md` there). The
manifest permission `services.manage` is retired: an app that still names it loads, and it grants nothing.

### The OS keystore (SVC-APP-2)

The keystore is an OS tool, not an app's (owner rule #1): one vault per BattalionOS folder at `<root>/vault/`, one passphrase,
created and unlocked only in the shell's own sheet. Each app reaches only its own keys and values, from its process part, through
the OS capabilities `keystore.*` and `ssh.*` (docs/app-abi.md "OS capabilities"; manifest permissions `keystore`, `ssh`). An app
asks the person to unlock with `keystore.unlock_prompt`: the OS window comes forward and the shell shows the sheet naming the app
(`os://keystore-request`). Settings: os.json `keystore` (`lockAfterMs`, `lockOnOsLock`, the KDF cost, `minPassphraseChars`).

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_keystore_status` | | main | `{exists, unlocked, lockAfterMs, minPassphraseChars, lockOnOsLock}`; never a secret |
| `os_keystore_create` | `passphrase` | main | the status: a new, empty vault, left unlocked; `already-exists: ...` when there is one |
| `os_keystore_unlock` | `passphrase`, `stayOpen` (optional; KEEP-OPEN-1: no idle lock for this unlock, until Lock or close; the choice is kept in os.json `keystore.stayOpenChoice`) | main | the status; errors start with their code (`wrong-passphrase`, `no-vault`) |
| `os_keystore_lock` | | main | nothing: the keys leave memory ("Lock now", also the tray's "Lock keystore now") |
| `os_keystore_settings` | `lockAfterMs?` (1 minute to 1 day), `lockOnOsLock?` | main | the status, after writing os.json `keystore` |
| `os_ask_list` | none | main | OS-ASK-QUEUE-5: the open asks (agent requests and app questions) the OS ask window shows, oldest first |
| `os_ask_reply` | `id`, `answer` | main | OS-ASK-QUEUE-5: answer or decline one open ask; the answer goes back to the asker (a hidden field's value goes to the keystore) |

### OS capabilities of a page: keystore, network, schedule (OS-GAP-NET-1)

A page reaches three of the OS capabilities its process part has (docs/app-abi.md "OS capabilities"), through one frame call,
with the same manifest permission and the same per-app scope: `keystore.*` (`keystore`: the app's own records in the OS
keystore, `app/<id>/...`; unlock only in the OS sheet), `net.*` (`net.user-origins`: HTTP(S) requests the OS makes for the app
to origins the person allowed at run time) and `schedule.*` (`schedule`: the OS's one timer wakes the app). `ssh.*` stays the
process part's. The calls, arguments and codes are app-abi.md's; a refusal ends with its code (`... [permission]`).

| Page message `cmd` | Args | Result |
|---|---|---|
| `os_cap_call` | `cmd` (`keystore.*`, `net.*`, `schedule.*` or `tools.*`), `args?` | the capability's `value`; a refusal `<sentence> [<code>]` |

**The origin prompt.** `net.request_origin` brings the OS window forward and the shell shows its own sheet: "<app> wants to
connect to <origin>", the app's reason, and for a local network address (loopback, a private range, `localhost`, a one-label
name) or a plain `http` origin a warning the person must tick before Allow works. The page's call waits for the answer (no
timeout on the page side); no answer within os.json `net.promptTimeoutMs` is a refusal, and after a refusal the same app may not
ask for that origin again for `net.denyCooldownMs`. Settings lists every app's origins and revokes any of them.

**Events to the page.** `{bos: 1, event: "os_schedule", name}` to that app's frames only when its schedule is due
(`os://app-wake`); `{bos: 1, event: "os_network", changed: true}` to every app frame when the network changed (`os://network`).

**On a phone** (BattalionOS Android) a page has the same three capabilities, calls and sheets (origin, keystore unlock, Settings >
Connections): its slot's requests reach the shell, which calls `os_frame_cap` as on the desktop. The phone has no process parts,
so no capability server: the OS keeps a page-only dispatch (`keystore.*`, `net.*`, `schedule.*`; never `ssh.*`). The phone does
not watch the network, so `os_network` is not sent there.

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_frame_cap` | `id` (the calling frame's app), `cmd`, `args?` | main, `win-<id>-<n>` | the capability's value for app `id` (its installed manifest's permissions) |
| `os_net_origin_answer` | `rid`, `allow` | main | true when prompt `rid` was still waiting; the sheet's Allow / Don't allow. OS-APPROVE-REMOTE-1: the prompt also goes to the paired phones as a `grant` request that expires with the prompt; whichever answers first wins |
| `os_net_grants` | | main | `[{id, name, origins: [{origin, localNet, insecure, grantedAt}]}]` (Settings) |
| `os_net_grant_revoke` | `id`, `origin` | main | true when it was granted; the app's next `net.fetch` there is refused (`origin`) |

### The BattalionOS Path (OS-BIN-1)

The OS's own search path for command-line tools ([apps/path.md](apps/path.md)): the OS tools folder `<home>/bin` first (it
cannot be removed or moved; its entries link into `<home>/lib/<app>/`), then the person's folders (os.json `path.folders`). Every
process the OS starts gets it as `BOS_PATH` and in front of its `PATH`; a change applies to the next one, with no restart. Apps reach it as `tools.*` (`bos.tools`, no permission; a page
through `os_cap_call`). Settings > Path shows each folder with its tools and the app that placed each.

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_path_get` | | main | `{folders: [{path, os, exists, tools: [{name, path, dir, app?, target?, shadowed, kind, ...}]}], outsideTerminals, userPath}` (`userPath`: where the outside-terminals entry lives (the profile.d snippet, the registry value), `null` where there is none) |
| `os_path_set_folders` | `folders` (the person's folders in order; never the OS tools folder) | main | the page as `os_path_get`; a folder that is not absolute or does not exist is refused |
| `os_path_outside_terminals` | `on` | main, `os.settings` | the page as `os_path_get`, after adding (on) or taking out (off) the ONE entry `<home>/bin`: a profile.d snippet on Linux and macOS, the user PATH on Windows |
| `os_terminal_open` | `command`, `args?`, `title?` | main | BOS-TERM-1: `{terminal, title}`; runs a command-line tool (a bare tool name on the BattalionOS Path) on the OS's pseudo terminal in a BattalionOS terminal window `term-<id>` (never an outside console). BOS-TERM-2: from the person's command shell (`%ComSpec% /d /k <tool>`; elsewhere `sh`, then an interactive `$SHELL`), which stays open: a CLI that needs arguments prints its usage and the person types the next command |
| `os_term_attach` | (none) | `term-*` | BOS-TERM-1: `{terminal, title, command, backlog (base64), exited, exitCode}` of the window's own session (the id is the label's); from then on the window hears `os://term` `{data}` (base64) / `{exit}` |
| `os_term_write` | `data` | `term-*` | BOS-TERM-1: keys typed or pasted, to the window's own session |
| `os_term_resize` | `cols`, `rows` | `term-*` | BOS-TERM-1: the window's size in character cells (os.json `terminal.maxCols` / `maxRows`) |

### The Armory app's calls (BOS-ARMORY-APP-1)

The Armory is an app of its own (its repo: battalionos-armory), preinstalled with the OS. The OS keeps the engine (catalog,
install, update, remove, the OS's own update, signatures, channels, local repos, personal-app approvals) and serves it to a
page through these calls, behind the manifest permission **`armory.manage`**. That permission is privileged: only an app
whose package verified against the **OS publisher key** (the key BattalionOS's own updates are signed with) may hold it. Any
other app asking for it is refused at install on every path (catalog, folder, package file, personal app, bundled copy:
`app '<id>' asks for the 'armory.manage' permission, which only an app signed by BattalionOS itself may have; refused`), and
every call checks again that the installed manifest asks for it and that the pinned key is the OS key (a dev app pins none).
Each call runs the body of the shell command of the same job, so the answers are the same as the shell commands'. The app a
call acts on is `app` (never `id`: a frame message's `id` is the frame's own app). The page picks folders and files itself
with `os_pick_folder` / `os_pick_file` (`files.user`), so the folder calls take a `path`. The personal-app approval prompt is
not an Armory call: the OS asks the person itself (`os_personal_requests` / `os_personal_answer`, main only).

| Page message `cmd` | Args | Same as | Result |
|---|---|---|---|
| `os_armory_list` | | `os_list_apps` | the installed apps (each with `manager`: it holds `armory.manage`) |
| `os_armory_catalog` | | `os_catalog` | the catalog |
| `os_armory_install` | `app`, `channel?`, `accept?` | `os_install_app` | `{ok}` or the `differentSource` confirm |
| `os_armory_update` | `app`, `now?`, `accept?` | `os_update_app` | `{id, from, to}`, `{id, notReady, ...}` or the `differentSource` confirm |
| `os_armory_update_later` | `app` | `os_update_later` | `{id, pending}` |
| `os_armory_rollback` | `app` | `os_rollback_app` | `{id, from, to}` |
| `os_armory_remove` | `app` | `os_remove_app` | `{ok}` |
| `os_armory_set_channel` | `app`, `channel` | `os_set_app_channel` | nothing |
| `os_armory_switch_source` | `app`, `source`, `fingerprint` | `os_switch_app_source` | `{id, from, to}` |
| `os_armory_update_local` | `app`, `source`, `fingerprint?` | `os_update_app_local` | `{id, from, to}` or the `trustsSource` confirm |
| `os_armory_back_to_release` | `app` | `os_app_back_to_release` | `{id, from, to}` |
| `os_armory_install_from_folder` | `path`, `allowUnsigned?`, `replaceCatalog?`, `accept?` | `os_install_from_folder` | `{ok, ...}` or `{confirm, message, path}` |
| `os_armory_local_repos` | | `os_local_repos` | `{repos, label}` |
| `os_armory_local_repo_add` | `name` | `os_local_repo_add` | the repo |
| `os_armory_local_repo_rename` | `name`, `newName` | `os_local_repo_rename` | the repo |
| `os_armory_local_repo_remove` | `name` | `os_local_repo_remove` | `{ok}` |
| `os_armory_local_repo_link` | `name`, `path` | `os_local_repo_link` | the repo |
| `os_armory_os_state` | | `os_update_state` | the OS update state |
| `os_armory_os_check` | | `os_update_check` | the OS update state after a read of its feed |
| `os_armory_os_set_channel` | `channel` | `os_update_set_channel` | the OS update state |
| `os_armory_os_install` | | `os_update_install` | `{ok}`; the OS stops its apps and hands over to the installer |
| `os_armory_open` | `app` | (`--open`, BOS-19) | nothing; the shell opens app `app` as from its icon |
| `os_armory_pc_sources` | | `os_pc_sources` | `{sources, autoUpdate, pollMinutes, developerInstalls}` (ARMORY-PC-1, needs `armory.pc`) |
| `os_armory_pc_pair_check` | `payload` | `os_pc_pair_check` | `{name, endpoints}`; never pairs |
| `os_armory_pc_pair` | `payload`, `deviceName?` | `os_pc_pair` | `{id, name, source}` |
| `os_armory_pc_unpair` | `id` | `os_pc_unpair` | `{ok}` |
| `os_armory_pc_auto_update` | | `os_pc_auto_update` | `{updated}` |
| `os_armory_developer_installs` | `on?` | `os_developer_installs` | `{on}` |

**Your PC in the Armory app (ARMORY-PC-1).** The `os_armory_pc_*` calls and `os_armory_developer_installs` also need the
privileged permission **`armory.pc`** (bos.armory 1.1; declare it in `optionalPermissions` so the app still installs on an OS
before it). `os_list_apps` then marks the app `armoryPc: true`, and the shell hands it what only the shell can catch (the
Android host's channels) as ROUTES instead of opening its built-in panel: a `battalion://pair` deep link or camera scan, a .bosapp
opened with BattalionOS, shared or picked, a tapped PC notice, and "Connect to PC" (Start and the phone's home screen). The page
takes them with `os_armory_route_take`, at its start and on the `os_armory_route` event. An Armory app without `armory.pc`, or
a broken one, keeps the built-in panel for these. The shell keeps polling each PC (PCREPO-6). These calls the shell answers
itself, for the Armory app holding `armory.pc` only (refused otherwise, `[permission]`; `[unavailable]` on a device without the
channel):

| Page message `cmd` | Args | Result |
|---|---|---|
| `os_armory_route_take` | | `[route]`, oldest first, each handed over once: `{kind: "pc"}` (open Your PC), `{kind: "pair", text}` (untrusted: check it with `os_armory_pc_pair_check`, pair only after the person taps Pair), `{kind: "pcApp", app}` (open that app's entry), `{kind: "package", path, name}` (install it with `os_armory_install_from_folder`), `{kind: "packageError", error}` |
| `os_armory_pc_device` | | `{scan, notices, pick}`: what this device has of the three below (an Android OS has all three; a desktop none) |
| `os_armory_pc_scan` | | the scanned text, or null when cancelled (the Android code scanner) |
| `os_armory_pc_notices` | | the PC notices state `{fast, permitted, ...}` (PUSH-1), or null where the device has none |
| `os_armory_pc_notices_fast` | `on` | nothing; "Check every minute" |
| `os_armory_pc_notices_permission` | | nothing; asks for the notification permission |
| `os_armory_package_pick` | | nothing; the phone's file picker opens and the file arrives as a `package` route |

Events to the page (only to the frame of an app whose `os_armory_*` call was answered): `{bos: 1, event: "os_armory_progress",
...}` (the `os://armory-progress` payload), `{bos: 1, event: "os_armory_changed", id, state}` (`os://app-state`) and
`{bos: 1, event: "os_armory_os_update", ...}` (`os://os-update`), `{bos: 1, event: "os_armory_route", n}` (ARMORY-PC-1: a route waits) and `{bos: 1, event: "os_armory_pc_notices", state}` (the PC notices state changed; to an app holding `armory.pc`). A change in where apps come from is not an Armory event: every
app page hears the generic `os_sources_changed` (`os://sources-changed` below, SOURCES-LIVE-1; it replaces SVC-APP-2's link-only
`os_armory_catalog_changed`).

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_frame_armory` | `id` (the calling frame's app), `cmd` (one of the `os_armory_*` above), `args?` | main, `win-<id>-<n>` | the call's result; refused unless app `id` holds `armory.manage` and is installed signed by the OS key |
| `os_armory_repair` | | main | "Repair Armory" (Start menu): every app the OS carries in `bundled/` beside its executable is put back from that copy, whole or not; its data stays. `[{id, version, action, from}]` |

**Bundled apps.** The MSI lays down `bundled/<id>-<version>-<platform>.bosapp` and its `.minisig` beside the executable, signed
with the OS publisher key. At every start (first instance, before the first-run plan) the OS installs each one that is missing,
broken (failed, its files gone or unreadable) or older than the bundled copy; a newer one (updated from the catalog) is kept.
It is installed on the `stable` channel, so it updates from its own catalog entry like any app (that entry's `publicKey` must
be the OS key: the key is pinned at the first install).

On Android (PHONE-ARMORY-1) the APK carries the same apps as their `android-aarch64` packages, compiled into the OS
(`android-release.yml` gathers them with `packaging/fetch-bundled.ps1 -Platform android-aarch64` into `BOS_BUNDLED_DIR`, which
`crates/battalion-android/build.rs` reads). At each start they are written to `<home>/bundled` (`stage_carried`: unchanged
files are left alone, a package the build no longer carries is deleted), then the same rules apply, and `os_armory_repair`
reads that folder. With the Armory app installed the phone's "Open Armory" opens it; the built-in panel is the fallback
without it (and still serves pairing, package files and PC notices).
The Armory app's page runs in its phone slot; its `os_armory_*` calls reach `os_frame_armory` as on the desktop, and the
Armory events (`os_armory_progress`, `os_armory_changed`, `os_armory_os_update`) reach that slot (PHONE-ARMORY-2).

## Events (emitted to all windows)

| Event | Payload |
|---|---|
| `os://app-state` | `{id, state}` after `os_install_app`, `os_update_app`, `os_rollback_app` and `os_remove_app` end (`state` is null for a removed app) |
| `os://armory-progress` | `{id, op, stage, bytes, total, percent, reason?, etaMs?}`: `op` is `install`, `update`, `rollback` or `remove`; `stage` is the step (`download`, `verify`, `unpack`, `place`, `prepare`, `init`, `stop`, `switch`, `start`, `done`, `mark`, `delete`, `forget`); `bytes`, `total` and `percent` (0-100) only while `stage` is `download`, else null; `reason` and `etaMs` only while `stage` is `prepare` (the update waits for the app: "<app> will update when <reason>") |
| `os://app-updated` | `{id, from, to}` after an update applied (by `os_update_app`, or a pending one): the shell closes the app's view and opens it again on the new version |
| `os://app-open` | the app id; the shell opens the view of that app inside its window |
| `os://open-file` | `{id, path}` (OPEN-WITH-1): a file was handed to app `id`; the shell tells that app's frame only (`os_open_file`) |
| `os://app-window-closed` | the app id |
| `os://login-changed` | `true`; `{locked: true}` at a lock; `{user, locked: false, switched}` at a sign-in on this device's screen |
| `os://frame-login-url` | `{id, url}` (BOS-25) |
| `os://frame-login-closed` | `{id}` (BOS-25) |
| `os://badge` | `{id, badge}` when an app sets or clears its badge (`badge` is the text or null) |
| `os://action-request` | `{rid, id}` (CAL-AGENT-1): an agent asked app `id` for a write action; the OS window comes forward and the shell shows the prompt (`os_action_requests`) |
| `os://app-action` | `{id}` (CAL-AGENT-1): an action call waits for app `id`; the shell tells that app's frame only (`os_app_action`) |
| `os://personal-request` | `{rid, id}` (PERSONAL-APPS-1): an agent asked to install a personal app; the OS window comes forward and the shell shows the prompt (`os_personal_requests`) |
| `os://win` | `{bos: 1, event: "os_win", id, wid, change, ...}` (WM-2): to the owning app's windows only, not to all windows (see Window calls) |
| `os://sources-changed` | `{what, sources, updates}` (SOURCES-LIVE-1, [sources.md](sources.md)): where apps come from changed, however it changed (a local repo or linked folder written, os.json edited, a remote catalog or an installed app's feed updated); the OS notices it by itself. `what` holds `settings`, `local`, `remote`, `updates`; `sources` the catalog urls, `local:<name>` or `os.json`; `updates` `[{id, installed, available}]`. The shell reads its lists again; every app frame hears `{bos: 1, event: "os_sources_changed", what, sources, updates}` and every app's process part the `sources` event |
| `os://keystore` | the `os_keystore_status` answer (SVC-APP-2) after a create, unlock, lock (Lock now, the idle lock, the OS session locking) or a settings change |
| `os://keystore-request` | `{id, name, reason}` (SVC-APP-2): app `id` asked for the keystore (`keystore.unlock_prompt`); the shell shows its sheet |
| `os://session` | `{locked}` (SVC-APP-2): the OS session locked or unlocked; every app frame hears `{bos: 1, event: "os_session", locked}` and every app's process part the `session` event |
| `os://net-origin-request` | `{rid, id, name, origin, localNet, insecure, reason}` (OS-GAP-NET-1): app `id` asked to connect to `origin` (`net.request_origin`); the OS window comes forward and the shell shows its sheet, answered with `os_net_origin_answer` |
| `os://net-origin-answered` | `{rid}` (OS-GAP-NET-1): origin prompt `rid` timed out; the shell closes it |
| `os://app-wake` | `{id, name}` (OS-GAP-NET-1): app `id`'s schedule `name` is due; the shell tells that app's frames only (`os_schedule`); its process part hears the `schedule` event |
| `os://network` | `{changed: true}` (OS-GAP-NET-1): an address came or went; every app frame hears `os_network`, every process part the `network` event |

## Lifetime

An app runs on its own worker, owned by the OS (see `docs/app-abi.md`). Closing the OS window only hides it:
apps and agents keep working, and a new start of the OS shows the window again. An app's own window closing
leaves the app running, except its MAIN window (BOS-EXIT-TASKBAR-2): closing that (the taskbar window list's X, its own X when it shows one, a native
window's own close) is Exit for the app: the host stops it (as `os_stop_app`) and emits `os://app-state`, so its button goes until
it is opened again. Minimize keeps it running and on the taskbar. An app running with no window shows "background" on its
button, and End on that button's menu (right-click) exits it the same way. `os_exit` (the shell's Exit) is the only way the OS ends: the exit handler calls
`Armory::exit_os`, which stops every app cleanly (the app's `stop`, its `stopTimeoutMs`, then its job), and then
the OS ends. If the OS ends any other way (it is killed), every worker's job and stdin close with it and the apps
end too. Nothing is adopted at the next start; a leftover of an older run is stopped by its recorded pid and start
time only (`Supervisor::recover_all`), never by name.

Added by BOS-11 (first run). The installer lays `first-run.json` beside the executable only for the apps left checked; the OS
installs them in the background on open and writes `first-run.state.json` (the done marker) in the OS home once every one is in.

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_first_run_retry` | | main | `{outcome}` (text); runs the first-run install again (Retry). Does nothing once the marker says done |
| `os_take_first_run_notice` | | main | the ids the first run just installed, once, else `[]`; the shell names them in one line ("Infantry AI is installed with BattalionOS. You can remove it in the Armory.") |

Event `os://first-run` `{status, ids?, id?, error?}`: `start` (ids), `installed` (id), `done` (ids), `offline` or `failed` (id, error), `already-done`, `nothing`.

Added by BOS-19 (start from outside). `BattalionOS --open <app-id>` starts the OS, or hands the request to the running one
(single instance), and the app opens inside the window as by its icon. The id is checked (the app id grammar); an app that is not
installed shows the Armory; every other argument is ignored. The OS writes one Start menu shortcut per installed app
(`Start Menu\Programs\BattalionOS Apps\<name>.lnk`, running `BattalionOS.exe --open <id>`, the app's `.ico` or the OS's icon): after an install,
update, rollback or remove, and at every start. The map of what it wrote is `shortcuts.json` in the OS home.

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_take_open_request` | | main | the app id of a pending `--open`, once, else `null` |

Event `os://open-request`: a second start asked for an app; the shell calls `os_take_open_request`.

## BattalionOS updates itself (BOS-30)

The OS has its own signed feed (`latest.json`, address and key as data in `tauri.conf.json`, `plugins.updater`). It is not an app:
the Armory shows it as one row in Installed, with no Open and no Remove, and it is never an argument of an app command.

UNIFY-7: the five `os_update_*` commands are rows of the shell table (`battalion-host/src/shell/cmds.rs`), each checked with
`authorize_os` (the phone checked only the window before), and answered by the host's updater through `ShellHooks::os_update_call`
over ONE state machine (`battalion_host::osupdate`). A server answers `os_update_state` / `os_update_check` with `managed: "image"`
and the other three with `not_available`. `latest.json` platform keys are additive (`packaging/latest-feed.ps1`): `windows-x86_64`
as before, plus `windows-x86_64-msi`, `darwin-universal`, `linux-x86_64`, `android-aarch64`, each with `url` and `signature`.

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_update_state` | | main | `{current, available: {version, notes} \| null, installing, busy: [{id, name, busy}], running: [id], error, refused}` (desktop also `channel`, `channels`; phone also `confirmNote`); no network. UNIFY-7: on a server (no updater of its own) `{managed: "image", note, available: null, installing: false, ...}` |
| `os_update_check` | | main | the same, after reading the feed. No feed, 404 or offline: `available` stays as it was, no error |
| `os_update_set_channel` | `channel` | main | BOS-NIGHTLY-CHANNEL-1: put the OS on `stable` (default) or `prerelease`, drop the old offer and check again; answers the state, now with `channel` and `channels`. `prerelease` also reads the newest pre-release (`plugins.updater.prereleaseList`, the GitHub releases API, no token) and offers the higher of it and stable; same pinned key |
| `os_modules` | `cmd`, `args?` | main | MOD-HEADLESS-1: one module-host call: `modules.status`, `modules.swap {id,version}`, `modules.rollback {prefix}`, `modules.grants`, `modules.grant`, `modules.revoke`, or `modules.sync` (the module feeds now, answer per feed); right `os.update` |
| `os_auto_update_get` | | main | AUTO-UPDATE-1: this device's "Install updates automatically" choice `{os, apps, quietStart, quietEnd, idleOnly, realHome}` |
| `os_auto_update_set` | `os?`, `apps?`, `quietStart?`, `quietEnd?`, `idleOnly?` | main | AUTO-UPDATE-1: change any of the fields (quiet hours are local hours 0..23, both or neither); answers the stored choice. The OS is off by default in a sandbox or test home |
| `os_update_install` | | main | downloads and verifies the signature first; only then stops every app, starts the installer (per user, no admin) and ends the OS. The installer starts the OS again; the apps that ran start again. A bad signature, a broken download or a failed stop is an error and nothing was stopped |
| `os_fs_private_get` | | main | right `os.settings`. FS-PRIVATE-1: Settings > Folders apps can't see: `{root, folders: [{path, there}]}` |
| `os_fs_private_add` | `path?` | main | right `os.settings`. Hides a folder of the OS root: a full path or one in Files; none: the host's folder dialog (cancelled: no change). Refused: the root, `Collections` (apps keep the person's data there), a place outside Files, a folder that is not there. From a browser only on a server (`denied` on a computer with its own screen). Answers as `os_fs_private_get` |
| `os_fs_private_remove` | `path` | main | right `os.settings`. Shows a folder of the list to apps again; the same rule for a browser. Answers as `os_fs_private_get` |
| `os_browser_access_get` | | main | right `os.settings`. UNIFY-WEB-1: Settings > Browser access: `{enabled, port, lan, running, url, urls, loginOn, webShell, error, defaultPort}` (os.json `browserAccess`). The desktop serves the browser version of itself (the bos-server gateway in its process); a server or a phone answers `not_available` |
| `os_browser_access_set` | `enabled?`, `port?`, `lan?` | main | right `os.settings`, at the desktop only (a browser is refused `denied`). UNIFY-WEB-1: starts or stops the gateway (127.0.0.1, or every address with `lan`; sign-in always required, refused `login_off` while login is off; `port_in_use`); saved only when it starts. Answers the state |
| `os_update_abort` | | main | right `os.update`. UNIFY-7: every host. Takes back an update handed to an installer that answers later; while the update is still being prepared it answers `update_busy`; with nothing pending it answers the state. On the desktop the MSI hand-over ends the OS, so there is never one to take back. On Android (BOS-AND-SELFUPDATE-1): Android did not install the update (cancelled, wrong signing certificate, no permission to install): the apps the update stopped start again and the downloaded APK is removed. On Android `os_update_install` answers `{apk, sha256, version}` after the sha256 check and the app stop; the shell hands it to Android's PackageInstaller (`bosSlots` op `osInstall`) |

Event `os://os-update` (`{current, available}`): a check finished (when the Armory opens, and once a day). Progress of the install is
`os://armory-progress` with `id` `battalionos`, `op` `update`. Test builds only (cargo feature `test-update`): `BATTALION_OS_UPDATE_FEED`
and `BATTALION_OS_UPDATE_PUBKEY` replace the feed address and the key.

## It always opens again (BOS-P0-1)

No commands; what a start, an update and a crash do, so nobody ever needs a reinstall.

- **A second start checks the answer.** It hands its command line to the running OS and waits for a named event that says the
  desktop window is shown and its page answered a script. No answer within `launch.handoffTimeoutMs` (plus
  `launch.handoffRebuildMs` once the running OS said it is alive and is building its window again): the running OS is stale; every
  process of the same program file and what it started (its WebView2, app workers) is ended, never by image name, and this start
  goes on as the first. A lock held by a BattalionOS in another folder is reported in a message, not ended.
- **The update helper** is the OS's own program run from a copy in `<home>/staging` (`--bos-os-update`, inputs in `BOS_UPD_*`).
  It ends what is left of the old OS before the installer runs, copies the installed folder to `<home>/staging/rollback`, runs
  the installer (`/passive /norestart MSIRESTARTMANAGERCONTROL=Disable MSIDISABLERMRESTART=1 REBOOT=ReallySuppress`) and starts
  the new version. Restart Manager is off, so the installer never closes or restarts other programs (the user's Explorer); the
  helper ends BattalionOS's own processes itself, and the package declares no CloseApplication / MsiRMFilesInUse entries. A new version that does not start healthy within
  `launch.updateHealthMs` is rolled back (its tree ended, the folder put back, the old version started) and the next start shows
  a notice. Test builds only (`test-update`): `BATTALION_OS_UPDATE_INSTALLER` names a stand-in installer.
- **Startup crash guard** (`<home>/boot.json`): a start counts as failed until its desktop page loaded and it ran on for
  `launch.healthyAfterMs` (and, with sign-in on, the sign-in page loaded and its window is in view), or it ended cleanly. After `launch.safeModeAfter` failed starts in a row the next start is **safe
  mode**: no app is started, updated or installed on its own (the update's resume list is dropped; pending updates, the agent
  inbox, bundled and first-run installs are skipped), the app installed or updated last (the journal) is held for that run
  (`os_start_app` refuses it), and a "BattalionOS recovered" notice inside BattalionOS says so. A healthy safe-mode start makes the next
  start normal.
- **Apps that ran run again** (APPS-COME-BACK-1), with nobody opening them: after an OS update, and after a run that ended
  without Exit (killed, crashed, taken over, a new version rolled back, Windows shut down or restarted). An app the person
  stopped, or that Exit stopped, stays off. A start that fails is tried `launch.resumeTries` times, `launch.resumeRetryMs` apart; every try is in `os.log`. The list
  is `<home>/os-update-resume.json`; safe mode drops it.
  `bos-server` does the same at every start (a server has no Exit: `docker stop`, a restart and a kill are one to it), for the
  owner's apps; another person's app starts when they open it.
- **What runs is what has a process** (RUNNING-TRUTH-1): `os_list_apps` and `os_app_status` never say `running` from the record in
  `current.json` alone. An app recorded as up with no live process is `stopped` (a killed OS, a killed app, a stopped container),
  so opening it starts it. `os_list_apps` says what the CALLER runs, not what the owner runs.
  A window left open in a browser while the server restarted comes back by itself: the page opens it again on the new run, which
  knows no windows (`ui/src/reopenWindows.ts`), and loads the app's page once the app runs.
- **An app's own calls through the gateway** (PROC-CALL-1, os.json `web`): the process part may be silent for `procCallMs`
  (default 600000) before it answers and between two parts of a streamed answer, then the call ends with `app_timeout` (504). The
  request itself must still arrive within `readTimeoutMs` per read. A browser that goes away ends its call at once. One person has at
  most `procMaxPerPerson` (32) such calls and sockets open, never more than half of `maxConnections`; one more is `busy` (503). What
  they have open on paired computers' desktops through the link counts in the same number.
  The same holds for what the program answers at the app's own address ([remote-apps.md](remote-apps.md)).
  Through a paired computer's link the same limits hold, the far server's (docs/pairing.md section 12).
- **A sign-out closes what the session has open** (bos-server and Browser access): the shell's socket, its apps' sockets and the calls
  apps are still answering, files on their way up or down, a shell call's answer, and a paired computer's desktop it opened, through the
  link or at its own address (docs/pairing.md section 10). At once on a sign-out; within `web.revalidateMs` (1 s) when the session ended
  or its person was removed. Another session's, and another person's, stay. A shell command that had already started still runs to its
  end; nobody gets its answer. An upload that is cut leaves no file.
- **A locked session's connections wait** (SESSION-END-2). Locking ends nothing: a backup, a build or another long job of an app goes on.
  But nothing passes between the browser and the server until the unlock: no socket frame either way, no answer of an app or of the
  shell, no event, no byte of a file. New requests are refused as before. Two things go on: the body of a request that was already made,
  and a call to an app whose page went away because of the lock (the app finishes it, its answer is thrown away). A job that writes a
  lot to its page stands still once the connection's buffers are full, and goes on after the unlock. Waiting connections keep their
  place in the limits above.
- **One person's browser tabs** (os.json `web`): each open tab holds one `/v1/ws` socket; one person has at most `wsMaxPerPerson` (16),
  never more than a quarter of `maxConnections`; one more tab is `busy` (503). App windows inside a tab share its socket.
- **One person's files and shell calls** (os.json `web`, SEC-REVIEW-2): downloads, uploads and `/v1/call` requests under way, over all
  their sessions: at most `requestsMaxPerPerson` (8), never more than an eighth of `maxConnections`; one more is `busy` (503).
- **Before a sign-in** (os.json `web`, SEC-REVIEW-2): the body of a sign-in, an unlock, the first-run setup or a pairing is at most
  `unsignedMaxBodyBytes` (16 KiB) and must arrive whole within `readTimeoutMs`. One address has at most `unsignedMaxPerAddress` (16)
  unfinished requests, in their head or such a body, never more than half of `maxConnections`; one more is `busy` (503). Behind a proxy
  that is in neither `trustedProxies` nor `trustedProxiesFile` everyone shares the proxy's address.
- **The OS log** is `<home>/logs/os.log` (capped with the `logs` settings): start steps, hand-offs, takeovers, safe mode,
  notices, exit, and every panic with a backtrace. A GUI start has no stderr, so stderr goes there too.

`launch` in os.json (defaults): `handoffTimeoutMs` 5000 (0 = no check, the single-instance plugin alone), `handoffRebuildMs`
20000, `takeoverWaitMs` 10000, `safeModeAfter` 2 (0 = never), `healthyAfterMs` 10000, `updateWaitOsMs` 60000,
`updateHealthMs` 120000, `resumeAfterKill` true (false on a phone; false = only after an OS update), `resumeTries` 4,
`resumeRetryMs` 5000. End to end in a sandbox: `scripts/bos-p0-1-e2e.ps1`.

## Developer builds (BOS-31)

A build with the cargo feature `dev` (never a release build) adds: `os_platform` answers `dev: true`; the event `os://dev-app` (`{id, status: started|restarted|failed, ms?, error?}`); and
the command line `--dev-app <folder> [--dev-url <loopback url>]`. No command is added. See [apps/create.md](apps/create.md#develop-with-live-reload).
PERSONAL-APPS-1: a developer build also runs the inbox's dev ops (`install`, `update`, `rollback`, `uninstall`, `open`; `bos-app`, `scripts/bos-dev.ps1 -Install`) with no prompt; a release build refuses them. See [apps/personal-apps.md](apps/personal-apps.md).
