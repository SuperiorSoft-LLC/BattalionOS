# BattalionOS desktop: windows, commands, events (frozen v1)

Crate `battalion-desktop` (Tauri 2.12.6). Names below are frozen: later tickets may add, never rename.

## Windows

| Label | What | Webview data | Origin |
|---|---|---|---|
| `main` | The OS shell. Single instance: a second launch focuses it. | Tauri default | the bundled shell |
| `login` | Sign-in. Opened by `os_open_login`. | Tauri default | the bundled `login.html` |
| `app-<id>` | One app. `<id>` is a valid app id (`[a-z0-9-]{2,63}`). | `<root>/webview/<id>` (`Paths::webview_dir`) | `http://127.0.0.1:<port>` of that app's own server |

The window label is the caller's identity. It comes from the Tauri runtime, never from an argument.

## Windows (OS-WINDOW-1)

The OS's window model (WM-1) and its calls (WM-2). WM-3 adds the taskbar items, WM-6 native windows.
One `WindowManager` actor (`src/windows.rs`, a tokio task behind an mpsc) owns the window table; nothing else writes it.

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
`snapZoneAt` (the zone a drag pointer near an edge or corner asks for).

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
its `data_directory` separates cookies and storage. The server (`src/serve.rs`) serves only files under
the app's version folder, GET/HEAD, refuses `..`, `\`, `:`, NUL, double-encoding and anything whose real
path leaves the folder (symlink, junction), checks the `Host` header (rebinding), and sends a CSP whose
`connect-src` is `'self'` plus the manifest's `ui.connect`. Closing the window drops the server.

## Capabilities

`capabilities/main.json` (label `main`): every command. `capabilities/app.json` (label `app-*`, remote
URL `http://127.0.0.1:*/*`): `os_window_info`, `os_app_status`, `os_app_health`, `os_close_app_window`, `os_badge`, `os_show_desktop`.
`capabilities/login.json` (label `login`): `os_window_info`, `os_login_done`.
Every command checks the label again in Rust: an `app-a` window cannot act on app `b`.

## Commands (all `async`; blocking work runs on a blocking thread; errors are strings)

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_window_info` | | any | `{label, app, dev, platform, groupWindows}` (`app` is the id or null; `platform` is the host OS, e.g. `windows`, `android`: the shell's layout; `groupWindows` is `bos.taskbar.groupWindows`, os.json `{"taskbar": {"groupWindows": false}}`, default true: the taskbar groups an app's windows under its button) |
| `os_main_inset` | | main | `{top, right, bottom, left}` (BOS-LAYOUT-1: logical px the maximized OS window's client area reaches past its monitor's work area; the shell pads itself by this so its taskbar stays on screen above the Windows taskbar; all 0 when not maximized. BOS-TASKBAR-GAP-1: measured on the client area, which tao already fits to the work area, so normally all 0; the outer rect's resize frame is not counted, it left a strip under the taskbar) |
| `os_list_apps` | | main | `[{id, version, state, channel, name, icon, available, previous, manager}]` (`manager`, BOS-ARMORY-APP-1: the app holds `armory.manage`): `name` from the installed manifest; `icon` its icon file as a `data:` URL (null when there is none, it is over 256 KiB or it is not a png, svg, jpg, webp, gif or ico); `available` the newer version the last feed read offered, or null (no network at this call); `previous` the version a rollback goes back to, or null |
| `os_app_status` | `id` | main, `app-<id>` | `{id, state, pid, url, paused, restarts, lastError}` |
| `os_app_health` | `id` | main, `app-<id>` | health, as text |
| `os_start_app` | `id` | main | status |
| `os_stop_app` | `id` | main | status |
| `os_open_app_window` | `id` | main | nothing. Opens the app **inside the BattalionOS window** (BOS-17): checks the app is installed and has a page, brings `main` to the front and emits `os://app-open` (the app id); the shell then fills its app area with the app's page in a frame. It opens no window of its own (the per-app window code stays for the pop out). The name is frozen |
| `os_close_app_window` | `id` | main, `app-<id>` | nothing; the app process keeps running |
| `os_catalog` | | main | `{apps:[{id, source, compatible, name, publisher, summary, icon, version}], rejected, sourceErrors, fromCache}`: `icon` only when the catalog gives a `data:image/` or `https:` URL; `version` is what the app's stable feed offers (null when the feed cannot be read) |
| `os_local_repos` | | main | LOCAL-REPO-1: `{repos:[{name, path, registered}], label}`: the private local repos (folders under `<home>/local-repos/`, plus os.json `armory.localRepos`). `os_catalog` entries from them carry `fromLocalRepo: true` and `label` "Local, built on this machine" |
| `os_local_repo_add` | `name` | main | `{name, path, registered}`; makes an empty repo folder |
| `os_local_repo_rename` | `name`, `newName` | main | `{name, path, registered}`; a repo set in os.json is refused |
| `os_local_repo_remove` | `name` | main | `{ok}`; deletes the repo folder (apps installed from it stay); a repo set in os.json is refused |
| `os_local_repo_link` | `name`, `path`? | main | ARMORY-LOCAL-2: `{name, path, registered, linked}` or `{cancelled}`; lists a folder kept elsewhere (a local checkout with catalog.json, e.g. shaped like battalionOS-apps; channel and package urls may be relative paths) as a local repo. No `path`: the folder picker. Its entries keep their own publisher key; removing the repo removes only the link, never the folder |
| `os_pc_repo_status` | | main | PCREPO-1: `{enabled, lan, port, listening?, error?, certPin?, publisherKey?, devices, pairCodeUntil?}`: sharing "My apps" with paired phones (HTTPS, port `pcRepo.port`, 18994). Off by default: nothing listens. `error` says why an enabled share is not listening (port in use) |
| `os_pc_repo_set` | `enabled`, `lan`? | main | PCREPO-1: the status after the change. On: binds `127.0.0.1`; `lan: true` binds every interface and accepts only loopback, private, link-local and Tailscale peers (`pcRepo.allowPeers`). The firewall is never changed. Saved in `<home>/pc-repo/share.json` |
| `os_pc_repo_pair` | | main | PCREPO-2: `{payload, code, expiresAt, endpoints, certPin, publisherKey, name}`; `payload` is the QR text, short since PCREPO-8: `battalion://pair?v=2&e=<host[:port]>,..&c=<cert pin, base64url>&k=<code>` (port left out when 18994; no name or key, the phone reads both from `/v1/hello` over the pinned TLS; well under 150 characters). Shown with medium error correction and a 4-module quiet zone. The code is one-time (spent by the first attempt) and lives `pcRepo.pairCodeTtlMs` (10 min). Refused while sharing is off |
| `os_pc_repo_pair_cancel` | | main | PCREPO-2: `{ok}`; drops the live pairing code (the dialog closed) |
| `os_pc_repo_devices` | | main | PCREPO-2: `{devices: [{id, name, pairedAt, lastSeen?}]}`, the paired phones (only `sha256(secret)` is stored) |
| `os_pc_repo_revoke` | `deviceId` | main | PCREPO-2: `{removed}`; the device is deleted, its open connections closed, and its next request refused (401) |
| `os_pc_repo_reset` | | main | PCREPO-2 "Reset phone sharing": the status; every device is removed and the TLS certificate re-made (new `certPin`), so every phone pairs again. The publisher key is untouched |
| `os_pc_repo_notices` | `enabled` | main | PUSH-1: the status after the change (`notices`, `queuedNotices`); "Send notifications to my phone" (share.json `notices`, on by default). On, while sharing is on, every paired phone gets its own copy of: each desktop `os_notify` (route `app:<id>[#route]`), "New from your PC" when My apps gains an app or a version (route `pc:<appId>`, looked at every `pcRepo.noticeScanMs`), and the test. The phone fetches them over pinned TLS (`GET /v1/notices`, `POST /v1/notices/ack {ids}`), in the background even while BattalionOS is closed. Each phone keeps at most `pcRepo.noticesPerDevice`; an unfetched notice goes after `pcRepo.noticeTtlMs`; a revoke or reset drops them |
| `os_pc_repo_test_notice` | | main | PUSH-1 "Send a test to your phone": `{phones}`, how many paired phones will get it; refused in a plain sentence when sharing or the notices switch is off, or no phone is paired |
| `os_pc_repo_device_approve` | `deviceId`, `enabled` | main | REMOTE-APPROVE-1 "Approve installs from this phone" for one paired phone (off by default): `{devices}` (each with `approveInstalls`, `hasKey`). On, every personal app prompt is also offered to that phone (`GET /v1/approvals`, a `pc.approval` notice with route `approve:<rid>`); the phone answers with a decision signed by its own device key (`POST /v1/approvals/answer`), which the PC checks (paired, switch on, key registered at pairing or by `POST /v1/approvals/key`, signature, request pending, app/version/package sha256 match, inside `pcRepo.approvalWindowMs`, nonce new) before it installs exactly as its own Install does. First answer wins; the other side's prompt closes (`os://personal-answered {rid, id, state, by, message}` on the PC, a `pc.approvalClosed` notice on the phones). Off, or a revoke, rejects that phone's answers not yet acted on |
| `os_pc_repo_approvals` | | main | REMOTE-APPROVE-1: `{pending: [request], audit: [{at, rid, appId, version, decision, by: "phone"\|"pc", deviceId, deviceName, outcome, detail?}]}`: the requests waiting for a phone and the newest 50 lines of `<home>/pc-repo/approvals-audit.jsonl` (offered, accepted, installed, declined, failed, refused:<why>, dropped:<why>) |
| `os_pc_approvals` | | main | REMOTE-APPROVE-1 (phone): `{enabled: [pcId], requests: [{pc, pcName, rid, appId, name, agent, version, kind, from?, permissions, addedPermissions, removedPermissions, sha256, at}]}`: each paired PC's install requests for this phone (a new app lists its permissions; an update only the difference). Registers the phone's key with a PC that has the switch on and no key yet |
| `os_pc_approval_answer` | `pc`, `rid`, `approve` | main | REMOTE-APPROVE-1 (phone): the Approve / Decline tap. Reads the request again from the PC, signs `{rid, appId, version, sha256, decision, at, nonce}` with the phone's own OS device key (the phone never holds a key of the PC's) and sends it over the pinned TLS: `{state: "sent", approve, name, pcName}`, or the PC's refusal in one sentence |
| `os_pc_services` | | main | CM-B8 (phone): `{enabled: [pcId], requests: [{pc, pcName, rid, target, targetName, instanceId, op, subject, args, plan, planSha256, title, lines, at, deviceId, role}]}`: the server changes each paired PC asks this phone to approve (`GET /v1/services`). Only servers the PC let this phone manage (`devices.add` signed by the PC, as a member by default), and only ops its role allows: a member is never offered a `devices.*` change. A `pc.services` notice with route `services:<rid>` opens the plan sheet; `pc.servicesClosed` dismisses it when answered elsewhere |
| `os_pc_services_answer` | `pc`, `rid`, `approve` | main | CM-B8 (phone): the plan sheet's Approve / Decline. Reads the request again from the PC; on Approve re-hashes the plan (a plan that does not match `planSha256` is never signed), then signs the `battalionos-services-v1` message (`instanceId`, its own `deviceId` on that server, `rid`, `op`, `subject`, `planSha256`, `at`, `nonce`) with the phone's own OS device key and sends it (`POST /v1/services/answer`). The PC checks it (member, role, key, signature, pending, plan hash, `pcRepo.approvalWindowMs`, nonce new) and relays it unchanged to the server's manager (`ManagerRelay`; the tunnel arrives with B4), whose `DeviceSigned` checks it again and audits the phone as signer. A Decline is not signed and changes nothing on the server: `{state: "sent", approve}`, or the PC's refusal in one sentence |
| `os_pc_sources` | | main | PCREPO-4: `{sources:[{id, name, source, online, unpaired, lastSeenMs, error, stale}], autoUpdate, pollMinutes}`: the paired PCs ("Your PC") as last seen, no network. `os_catalog` carries the same per PC in `pc` (with `stale`: the last saved list is shown) and marks their entries `fromPc: true` |
| `os_pc_pair_check` | `payload` | main | PCREPO-5: the same checks as `os_pc_pair` on an untrusted `battalion://pair` text (v=2 short or v=1 long; a deep link or a scanned QR), without contacting the PC: `{name, endpoints}` for the confirm. Nothing pairs; a bad payload is refused with the reason |
| `os_pc_pair` | `payload`, `deviceName`? | main | PCREPO-4: pairs with the PC of a `battalion://pair` text (the QR, pasted; v=2 short or v=1 long): TLS 1.3 pinned to the `cert`/`c` SHA-256 (nothing is sent to another certificate), then `POST /v1/pair` with the one-time code; for v=2 then `GET /v1/hello` over the same pinned TLS, whose `pub` is pinned. PCREPO-8 errors, one sentence each: `Code expired: click Pair a phone again on your PC` (code used or expired), `Can't reach your PC. On the PC, turn on Allow on my home network; on the go, check Tailscale is on`, `This isn't the PC that made the code` (another certificate). `{id, name, source}`. The source goes into os.json `armory.pcSources`; the device secret into `<home>/keys/pc-sources/<id>.secret`, never os.json. Its entries are listed only when signed by the paired `pub` key |
| `os_pc_unpair` | `id` | main | PCREPO-4: `{ok}`; the source and its secret go; apps installed from it stay (pinned to the PC key) |
| `os_pc_auto_update` | | main | PCREPO-4: with os.json `pcRepo.autoUpdate` on, updates the apps from a paired PC that have a newer version there: `{updated:[{id, ok, error}]}`. Off (the default): `{updated: []}`; the phone asks (Update) |
| `os_install_from_folder` | `path`?, `file`?, `allowUnsigned`?, `replaceCatalog`? | main | ARMORY-LOCAL-2 "Install from folder…": installs the app in a folder (app.json, or a .bosapp in it or its dist/) or a .bosapp file. No `path`: the picker (a file with `file`). Same package, manifest and pages-only checks as a catalog install; a present signature must verify. `{ok, id, version, from, signing}`, `{cancelled}`, or `{confirm: "unsigned"\|"replacesCatalog", message, path}`: call again with that `path` and the flag once the person agreed. `os_list_apps` entries installed this way carry `local: {path, signing}` |
| `os_personal_requests` | | main | PERSONAL-APPS-1: the personal apps waiting for the person, `[{rid, id, name, version, builtVersion, agent, permissions, kind: "new"\|"update", from?, previousAgent?, summary?, icon?, sha256}]` (an agent's request read from `<home>/inbox/`, snapshot staged). See [apps/personal-apps.md](apps/personal-apps.md) |
| `os_personal_answer` | `rid`, `approve` | main | PERSONAL-APPS-1: the person's Install (`approve: true`) or Decline on that prompt. Install signs the snapshot with this device's key, publishes it into the local repo "My apps" and installs it (or updates it) from there like any catalog app; Decline installs nothing. `{schema, rid, state: "approved"\|"declined", id, version?, from?, message}`; the agent reads the same answer from `<home>/inbox/<rid>.result.json`. The only way a personal app is installed. `os_list_apps` entries of personal apps carry `personal: {agent, repo}` |
| `os_action_requests` | | main | CAL-AGENT-1: the write actions agents asked apps for, waiting for the person, `[{rid, id, name, icon?, action, title, write, agent, args}]` (`args` exactly as the agent sent them). See [apps/app-actions.md](apps/app-actions.md) |
| `os_action_answer` | `rid`, `approve` | main | CAL-AGENT-1: the person's Allow (`approve: true`) or Decline on that prompt. Allow hands the call to the app (its view opens, its page is told); Decline means the app is never asked. `{schema, rid, state: "waiting"\|"declined", id, message}`; the agent reads the final answer from `<home>/inbox/<rid>.result.json`. The only way a write action runs |
| `os_install_app` | `id`, `channel?` (default `stable`) | main | `{ok}` |
| `os_open_login` | | main | nothing |
| `os_login_done` | | login | nothing; closes the login window, emits `os://login-changed` |

| `os_update_app` | `id`, `now?` | main | `{id, from, to}`, or `{id, notReady: true, version, reason, etaMs}` when the running app did not get ready within `armory.prepareWaitMs` (UPDATE-LIVE-1: the new version is staged first, the app is asked to get ready and the update applies by itself once it is; `now: true` = "Update now", the app checkpoints at once). Refused: up to date, bad signature, other key. Stops and starts only this app; emits `os://app-updated` when it is done |
| `os_set_app_channel` | `id`, `channel` | main | nothing. Moves an installed app to another channel its catalog entry lists (refused: not installed, or a channel the entry does not list). Installs nothing: only the app's channel is saved, then the channel's feed is read (a channel with no feed is no offer, not an error). An update from there still refuses a version not newer than the installed one |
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
  context (docs/app-abi.md); the app lets exactly that origin reach its socket and refuses others (403).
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
| `os_pick_folder` | `title?` | `files.user` | the chosen folder path, or null when cancelled |
| `os_pick_file` | `title?` | `files.user` | the chosen file path, or null when cancelled |
| `os_open_external` | `url` | `network` | nothing; opens the system browser. Only `http`, `https` and `mailto` (no spaces or control characters, up to 2048 bytes); any other is refused |
| `os_login_window_open` | `url` | `login.window` | nothing; the OS opens a window (no capability, its own data folder `webview/<id>-login`) showing `url` (`http`/`https` only). A second call replaces it |
| `os_login_window_close` | | `login.window` | nothing; closes it (none open is not an error) |
| `os_notify` | `title`, `text?` (or `body?`), `tag?`, `route?` | `notifications` | nothing; a notice for the app. Phone: on the app's own channel (AND-4). Desktop (BOS-NOTIFY-1): a Windows toast naming the app, shown without taking the focus (PUSH-1: also queued for the paired phones while "Send notifications to my phone" is on, `os_pc_repo_notices`); a repeat with the same `tag` replaces the shown one; at most 10 a minute per app. A click restores BattalionOS, brings the app forward and sends its frame `{bos: 1, event: "os_notify_click", tag, route}`. `title` up to 80 characters, `text` up to 400, `tag` up to 64 of `A-Za-z0-9_.:-`, `route` up to 512 |
| `os_scan_code` | | `scan.code` | the text of the QR code the OS scanned, or null when cancelled (AND-4, phone only); the page never gets the camera |
| `os_phone_call` | `number`, `label?`, `onBehalfOf?` | `phone.call` | `{placed, how: "call" \| "dialer" \| "cancelled"}` (PHONE-1, phone only). The OS shows its own confirm sheet first, always: "<app> (for <onBehalfOf>) wants to call <label> (<number>)", Call / Cancel. `number`: an optional leading `+` and 3 to 15 digits; spaces and `-.()/` and a `tel:` prefix are dropped; letters, `*`, `#`, `,`, `;` are refused (`bad_args`). `label` and `onBehalfOf` up to 60 characters; any other argument is dropped. Desktop: refused, "calls are only on the phone" (`not_available`) |

The shell serves them with these commands (the app id is the frame's). WINDOW-MODEL-2: a native window `win-<id>-<n>` (a pop-out,
or an app opened in its own window) serves its frame with the same commands for its own app `id` only (`access::authorize_frame`),
with the same manifest checks, so a page has the same API in every window kind; its host page also passes the events below to
its frame. `os_frame_phone_call` and `os_frame_badge` stay main only (a native window sets its badge with `os_win_set`). In a
native window an `os_open_with` that needs the person's choice opens nothing (`{opened: null, path}`): the chooser is the shell's.

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_frame_pick_folder` | `id`, `title?` | main, `win-<id>-<n>` | path or null |
| `os_frame_pick_file` | `id`, `title?` | main, `win-<id>-<n>` | path or null |
| `os_frame_open_external` | `id`, `url` | main, `win-<id>-<n>` | nothing |
| `os_frame_login_open` | `id`, `url` | main, `win-<id>-<n>` | nothing |
| `os_frame_login_close` | `id` | main, `win-<id>-<n>` | nothing |
| `os_frame_notify` | `id`, `args` (the page's `os_notify` args) | main, `win-<id>-<n>` | nothing; the desktop toast (BOS-NOTIFY-1). A click emits `os://app-open` and `os://frame-notify-click` |
| `os_frame_phone_call` | `id`, `cmd`, `args?` | main | `{call, args}` checked for the app's slot (AND-4) |

Events to the shell: `os://frame-login-url` `{id, url}` (the sign-in window reached a web address) and `os://frame-login-closed` `{id}`.
The shell sends them on to that app's frame only, as `{bos: 1, event: "os_login_url", url}` and `{bos: 1, event: "os_login_closed"}`.
`os://frame-notify-click` `{id, tag, route}` (BOS-NOTIFY-1, a desktop notice was clicked) goes to that app's frame only as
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

Settings (os.json `fs`, each with a default): `root` (the default root above), `defaultRootTries` (9), `readMaxBytes` (4194304), `listMax` (1000),
`watchMax` (32), `watchPollMs` (1000), `maxPathChars` (1024).

The shell serves them with these main-only commands:

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_frame_fs` | `id`, `cmd` (one of the `os_fs_*` above), `args?` | main, `win-<id>-<n>` | the call's result; the host checks `files.read` in the installed manifest of app `id`. Desktop and Android (FS-API-AND-1) |
| `os_fs_info` | | main | `{root}`: the OS root folder's real path (created when missing), for Settings |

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
| `os_fs_roots` | | `files.read` | `[{id, label, kind: "local"\|"remote", writable, trash}]`, `local` ("This device") first. No url and no token |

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

| Page message `cmd` | Args | Permission | Result |
|---|---|---|---|
| `os_app_action_take` | | none | `[{rid, action, args}]`: the calls handed to this app and not answered yet, oldest first (given again until answered) |
| `os_app_action_done` | `rid`, `ok`, `result?`, `error?` | none | `{state: "done"\|"failed"}`; only for a call handed to this app (`wrong_state` otherwise) |

Schema: `crates/battalion-app-api/schemas/actions.schema.json`. Not on a phone yet.

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_frame_action_take` | `id` | main, `win-<id>-<n>` | the calls handed to app `id` (`os_app_action_take`) |
| `os_frame_action_done` | `id`, `args: {rid, ok, result?, error?}` | main, `win-<id>-<n>` | app `id`'s answer (`os_app_action_done`) |

### Services by name (CM-A9)

Design: `docs/plans/CLOUD-MANAGER.md` 8.3. The rules live in `crates/battalion-services-discovery` (`Discovery::page_call`);
the desktop shell routes these calls to it once the embedded engine (A2) is in. The app is the frame that asked, never an
argument. `<name>` is the service's `discover.name`.

| Command | Args | Permission | Returns |
|---|---|---|---|
| `os_services_resolve` | `name` | `services.connect:<name>` | `{target, url, kind?, healthy}`: the person's pick for this app, else This PC, else the only target that has it, else `choose_target`. `url` is the public address; no credential, no internal address |
| `os_services_fetch` | `name`, `path`, `method?`, `headers?`, `body?` | `services.connect:<name>` | `{status, headers, body}`. The OS adds the credential (the first of `discover.credentials`, as `Authorization: Bearer`) and calls the service itself: loopback for This PC, the tunnel for a server. `path` starts with one `/` (no host, no `..`); `method` GET, HEAD, POST, PUT, PATCH or DELETE. Credential, cookie, host, framing and forwarding headers the page sets are dropped; `Set-Cookie` is not returned; a reply that echoes the credential has it replaced by `[redacted]`. Bounds: `services.fetchMaxPath`, `fetchMaxBodyBytes`, `fetchMaxReplyBytes`, `fetchMaxHeaders`, `fetchTimeoutMs` |
| `os_services_credentials` | `name` | `services.credentials:<name>`, process part only | `{target, url, credentials: {<secret>: <value>}}` to the app's process. From a page: always refused (`permission`) |

Codes: `permission`, `not_found`, `choose_target`, `bad_args`, `not_available` (a server's service before the tunnel is
wired), `upstream`.

### The Services app's calls (CM-A7)

Design: `docs/plans/CLOUD-MANAGER.md` 1.1, 3.3 and 8.1. The OS embeds the Cloud Manager engine for the target **This PC**
(`crates/battalion-desktop/src/services_host.rs`; the call names and gate in `services_calls.rs`). Docker is Docker Desktop's
named pipe (`/var/run/docker.sock` elsewhere). The Services app (`apps/services`, preinstalled like the Armory) reaches it
through `os_frame_services`, behind the manifest permission **`services.manage`**. Like `armory.manage` it is privileged: only
an app whose package verified against the OS publisher key may hold it, refused at install on every path otherwise, and
checked again at every call. The calls' names are the app's `apps/services/src/api.ts` `CMD`. A server's target (CM-B4,
`battalion-services-remote`) goes over the SSH tunnel to its manager: `os_services_list`, `_logs`, `_plan` and `_apply`
are served there (reads and plans on a session, `install` / `remove` / `update` / `rollback` signed by the vault's services
key over the plan hash shown; an `update` carries the new version's manifest from this PC's verified catalog, CM-E2E-1),
and `os_services_settings_set` becomes the manager's signed `settings.set` (an `update` passes the plan sheet's
`downgrade` and `acceptKeyChange` approvals on, CM-SEC4 M2/M3; a plan's `warnings` carry their `code`, `signature-removed` and
`key-changed` as `danger`, and the plan says `downgrade`); the other calls answer `not_available` for a server until their slice. An error is `"<code>: <one sentence>"` (the engine's refusal codes, plus
`runtime-down`, `bad_args`, `not_available`, `permission`, `not-a-server`, `internal`; for a server also `unreachable`,
`host-key-changed`, `host-key-rejected`, `auth-rejected`, `forwarding`, `locked`, `check-failed`, `manager-exists`,
`install-failed`, `unknown-target`). Nothing internal (paths, stack traces,
secrets) is returned.

| Page message `cmd` | Args | Engine | Result |
|---|---|---|---|
| `os_services_targets` | | `targets.json` + Docker | `[{id: "this-pc", label, kind: "local", reachable, reason?, runtime?: {engine, version, os, arch, memoryMb}, docker: {installed, running, canStart}}, ...servers]`. Docker not answering is not an error: `reachable: false`, `reason` "Docker Desktop is not running." (or "... is not installed on this PC."), `canStart` when its program is there |
| `os_services_docker_start` | | | "Start Docker Desktop": starts its program (it shows its own window). `{started, running}`; when it answers (within `services.dockerStartWaitMs`) the page hears `os_services_changed` |
| `os_services_list` | `target` | `services.list` | the installed services (`InstalledService`): state and health read from each container, `url` = its published loopback port, `usedBy` / `depends` from the bindings, `available` = a newer catalog version. No secret value |
| `os_services_catalog` | `target` | `catalog.list` | `{sources, entries, rejected}` from the sources of `os.json` `services.sources`, each read through `battalion_services::catalogs` (CM-A7b): minisign-signed by a key in `<home>/trust/catalog-keys.json`, the last good copy under `<home>/services/local/catalog/` served (`fromCache`) while the source is down. A source answers `{url, ok, signer?, fromCache?, warning?, error?}`. Each `service.json` is verified against its entry's minisign `publicKey`; an entry that does not verify is listed in `rejected` with the reason. The manifests of an `https:` catalog are not read yet (its entries are `rejected`) |
| `os_services_catalog_probe` | `url` | | who signed a source, nothing saved (types.ts `CatalogProbe`): `{state: "trusted", signer: {label, keyId, fingerprint}, services, skipped}`, `{state: "untrusted", keyId, fingerprint?, publicKey?, name?}` (the key is offered only when the catalog names it and it verified the file), `{state: "unsigned", fromFile, services, warning}` (a local file with no `.minisig`), or `{state: "refused", code, error}` (`catalog-bad-signature`, `catalog-unsigned`, `bad-catalog`, `catalog-source-down`) |
| `os_services_catalog_trust` | `keyId`, `publicKey`, `label?` | | adds the key to the trust list (once); `publicKey` must be the key `keyId` names. `{keyId, fingerprint, label}` |
| `os_services_catalog_add` | `url`, `allowUnsigned?` | settings | adds an `https:` or `file:` source that loads by the rules above (an unsigned local file only with `allowUnsigned`, kept in `services.unsignedSources`); its last good copy is kept. `{url, signer, services, warning?}`; a refusal is `"<catalog code>: <sentence>"` |
| `os_services_settings_set` | `target`, `key`, `value` | `settings.set` | one engine setting of `battalion_services_api::settings::SETTABLE` (`edgeTls`: `auto` / `internal`; `managerReleaseKey`: a minisign key line) into `os.json` `"services"` (CM-E2E-1: also `domain`, a DNS name: `auto` web routes become `<id>.<domain>`; a server routes nothing without it; CM-BKP-1: `backupImage`, the backup helper `<repository>@sha256:<hex>`, `backupCosignKey`, the PEM key it is signed with, `keepBackups`, 1 to 100, default 3: without a helper an update of a service with data is refused `no-snapshot`); `value: null` takes the default again. Audited (`settings.set`). The headless manager takes the same command signed by an admin device (`DeviceSigned`; the plan is the sha256 of `{key, value}`). `{key, value}` |
| `os_services_logs` | `target`, `service`, `tail?` | `logs` | `[{at, stream, text}]`; `tail` defaults to `services.logTailDefault`, at most `services.logTailMax` |
| `os_services_plan` | `target`, `op`, `service`, `version?`, `deleteData?`, `settings?` | `plan` | `{plan, planSha256}`: the plan sheet's `Plan` and the engine plan's hash. `install` (the named catalog version, else the newest; `settings` carries the `ask` secrets typed), `update` (the named catalog version, else the newest newer than the installed one; `up-to-date` when there is none), `rollback` (manual, back to `previous` while its container is kept) and `remove` (`deleteData` default false). Other ops answer `not_available` until their slice |
| `os_services_apply` | the plan's args, `planSha256` | `install` / `update` / `rollback` / `remove` | `{rid}` at once; refused with `plan-changed` when a fresh plan hashes differently. The engine runs on its own thread (it re-plans inside its lock and runs only when the hash still matches) and the page hears `os_services_progress`, then `os_services_done` |
| `os_services_start` / `os_services_stop` / `os_services_restart` | `target`, `service` | `start` / `stop` / `restart` | nothing; recorded in `installed.json` and the audit log |
| `os_services_adoptable` | `target` | `adoptable.list` | containers this engine does not manage, read-only (`AdoptableContainer`); env names only, never values. Adopting is phase B |
| `os_services_audit` | `target`, `side` | `audit.list` | `{entries, chain: {ok, brokenAt?}}`: This PC's hash-chained `audit.jsonl` (on This PC both sides are the same log) |
| `os_services_backups` | `target`, `service` | | `[]` (backups: slice A11) |
| `os_services_backup_run` | `target`, `service` | | `not_available` until slice A11 |
| `os_services_devices` | `target` | `devices.list` | `not-a-server` on This PC |
| `os_services_devices_known` | | | `[]` |
| `os_services_server_probe` | `host`, `port`, `user` | | "Add server" step 1 (CM-B4): connects and reads the host key against a throwaway `known_hosts` (nothing trusted, nothing sent). `{host, port, user, probeId, hostKey: {alg, fingerprint}, deviceSshKey}`; `deviceSshKey` is the vault's SSH public line for the server's `authorized_keys` |
| `os_services_server_trust` | `probeId`, `fingerprint` | | the person confirmed: TOFU pin in `<home>/ssh/known_hosts` (exactly that key; a different pinned key is `host-key-changed`, a hard stop), key login with the vault's SSH key, the checks of design 5.3: `{os, arch, memoryMb, diskFreeGb, docker, dockerAccess, forwarding, manager: "none" \| "unpaired", problems}` |
| `os_services_server_install` | `probeId`, `name` | `hello`, `session` | installs the manager: the image `os.json` `services.managerImage` (default `bos-cloud-manager:local`) from this PC's Docker, or a digest-pinned registry image `<repository>@sha256:<hex>` whose cosign signature is checked against `services.managerCosignKey` before it is pulled (refused `image-signature` otherwise; CM-E2E-1), `docker save` here and `docker load` on the server (no registry), run as `docker run -d --name battalion-cloud-manager --restart unless-stopped --network host -v /var/run/docker.sock:/var/run/docker.sock -v battalion-manager-state:/state <image id> serve --admin-key '<this device's services public line>' --admin-name '<name>'`; then `hello` through a `direct-tcpip` channel must say `paired` and a session signed by this device must open. Saved in `targets.json`. `ServerAdded` `{target, admin: {deviceId, name, fingerprint}, setVersion, via: "install"}` |
| `os_services_server_pair` | `probeId`, `name`, `code` | `pair` | a manager already runs unpaired: pairs with its one-time code (design 4.2 B). `ServerAdded` with `via: "code"` |
| `os_services_server_remove` | `target` | | CM-UI4 "Remove server": forgets a server on this PC (its `targets.json` entry, connection, session and pinned host key). What runs there stays; to remove its services and data too, the page first removes each one (`os_services_plan` / `_apply` `remove`, `deleteData: true`). `{removed}` |
| `os_services_manager_plan` | `target`, `release`, `downgrade?` | | CM-UI4 "Update manager": `release` is the `file:` url of a manager release `service.json` (the OS picker); its `.minisig` is read from beside it. Saves and sends nothing. `{plan: {target, fromVersion, toVersion, downgrade, image: {ref, digest}, signedAs, warnings}, planSha256}`; `planSha256` is what the device signs (the manifest's sha256; for an approved downgrade the sha256 of the canonical `{"downgrade": true, "manifestSha256"}`, CM-SEC4 M2). An older release without `downgrade` is refused `downgrade`; the same version `up-to-date` |
| `os_services_manager_update` | `target`, `release`, `downgrade?`, `planSha256` | `manager.update` | re-reads the release and plans again; refused `plan-changed` unless it hashes to `planSha256`, then `manager.update` signed by this device over that hash. The manager checks the release signature against its pinned `managerReleaseKey` and hands over to the new image (takeover); the page hears `os_services_changed` |

Events to the page (only to the frame of an app whose `os_services_*` call the host answered): `{bos: 1, event:
"os_services_progress", target, service, op, step, text, percent, rid}` (`os://services-progress`), `{bos: 1, event:
"os_services_done", target, service, op, ok, error?, rolledBack?, rid?}` (`rolledBack`: an update whose new version failed and the engine put the old one back) (`os://services-done`) and `{bos: 1, event: "os_services_changed",
target}` (`os://services-changed`: a page call changed something, Docker Desktop came up or went away, or Docker reported
die / health / oom for one of this engine's containers).

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_frame_services` | `id` (the calling frame's app), `cmd` (one of the `os_services_*` above), `args?` | main, `win-<id>-<n>` | the call's result; refused unless app `id` holds `services.manage` and is installed signed by the OS key |

**Reconcile at start.** Containers run under Docker's restart policy (`unless-stopped`), so they keep running while
BattalionOS is closed. Each time Docker answers (the first time at start, again after Docker Desktop restarts) the engine:
settles a transaction a crash left open (an install is undone, a remove finished: the journal of `<home>/services/local/`);
reads each installed service's container and records what it is (`running`, `stopped`, `unhealthy`, `failed` when its
container is gone); and reports containers that carry its labels but that no state names (never removed). The page then hears
`os_services_changed`.

**State and settings** (section 3.3). `<home>/services/local/` is This PC's engine state (the `/state` layout minus devices,
pairing and nonces), `<home>/services/targets.json` the servers. `os.json` `"services"`: `sources` (catalog urls),
`domain` (This PC's `${target.domain}`, default `localhost`; `""` = none), `reserveMb` (256, memory kept out of the fit
check), `watchRetryMs` (5000), `logTailDefault` (200), `logTailMax` (5000), `dockerStartWaitMs` (120000),
`dockerDesktopPath` (default: its usual place), and the engine's own (`healthPollMs`, `healthGraceMs`, `execTimeoutMs`,
`stopTimeoutMs`, `bindingPasswordBytes`).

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
| `os_armory_install` | `app`, `channel?` | `os_install_app` | `{ok}` |
| `os_armory_update` | `app`, `now?` | `os_update_app` | `{id, from, to}` or `{id, notReady, ...}` |
| `os_armory_update_later` | `app` | `os_update_later` | `{id, pending}` |
| `os_armory_rollback` | `app` | `os_rollback_app` | `{id, from, to}` |
| `os_armory_remove` | `app` | `os_remove_app` | `{ok}` |
| `os_armory_set_channel` | `app`, `channel` | `os_set_app_channel` | nothing |
| `os_armory_install_from_folder` | `path`, `allowUnsigned?`, `replaceCatalog?` | `os_install_from_folder` | `{ok, ...}` or `{confirm, message, path}` |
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

Events to the page (only to the frame of an app whose `os_armory_*` call was answered): `{bos: 1, event: "os_armory_progress",
...}` (the `os://armory-progress` payload), `{bos: 1, event: "os_armory_changed", id, state}` (`os://app-state`) and
`{bos: 1, event: "os_armory_os_update", ...}` (`os://os-update`).

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_frame_armory` | `id` (the calling frame's app), `cmd` (one of the `os_armory_*` above), `args?` | main, `win-<id>-<n>` | the call's result; refused unless app `id` holds `armory.manage` and is installed signed by the OS key |
| `os_armory_repair` | | main | "Repair Armory" (Start menu): every app the OS carries in `bundled/` beside its executable is put back from that copy, whole or not; its data stays. `[{id, version, action, from}]` |

**Bundled apps.** The MSI lays down `bundled/<id>-<version>-<platform>.bosapp` and its `.minisig` beside the executable, signed
with the OS publisher key. At every start (first instance, before the first-run plan) the OS installs each one that is missing,
broken (failed, its files gone or unreadable) or older than the bundled copy; a newer one (updated from the catalog) is kept.
It is installed on the `stable` channel, so it updates from its own catalog entry like any app (that entry's `publicKey` must
be the OS key: the key is pinned at the first install).

### The key vault (CM-K1)

The OS key vault (`battalion-keystore`, CLOUD-MANAGER 4.6) lives at `<root>/keystore/` (`vault.json`, `vault.bin`). It holds the
services device key and the device's SSH identity; nothing goes to Windows Credential Manager, DPAPI, `~/.ssh` or an ssh-agent.
It is locked when BattalionOS starts and locks itself after `services.lockAfterMs` without a signature (os.json
`{"services": {"lockAfterMs": 1800000}}`, default 30 minutes), on `os_keystore_lock` (Start and the tray: "Lock keystore now"),
at exit, and when the Windows session locks (CM-UI3: Win+L, the screen lock, a switch of user; a message-only window registered with
`WTSRegisterSessionNotification`, `session_lock.rs`; os.json `services.lockOnOsLock`, default `true`). Signers are made from it in the host: SSH logins
(`battalion_ssh::VaultSshSigner`, `KeyRef::SshDevice`) and Cloud Manager messages (`keyvault::ServicesSigner`,
`KeyRef::ServicesDevice`). A signature asked for while it is locked fails with an error whose text starts with `locked`
(SSH: `SshError::Locked`); a UI turns that into an unlock prompt and tries again.

Errors are strings that start with a code: `locked`, `no-vault`, `already-exists`, `wrong-passphrase`, `weak-passphrase`,
`failed`. The passphrase is never logged or stored; only the Argon2id wrap of the vault key is written.

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_keystore_status` | | main | `{exists, unlocked, lockAfterMs, servicesPublic, sshPublic}`: the public keys (minisign line, `ssh-ed25519 ...` line) once a vault exists, else null. Never a secret |
| `os_keystore_create` | `passphrase` | main | status. First use: a new vault with fresh keys, sealed by `passphrase` (at least `services.minPassphraseChars`, default 8), left unlocked. Refused (`already-exists`) when a vault exists: it is never overwritten. The shell asks for the passphrase twice before calling it |
| `os_keystore_unlock` | `passphrase` | main | status. About 0.5 s (Argon2id, see below) |
| `os_keystore_lock` | | main | nothing. "Lock now": the keys leave memory |
| `os_keystore_settings` | `lockAfterMs?`, `lockOnOsLock?` | main | status. CM-UI3, the Settings control: the idle lock (1 minute to 1 day) and the lock when Windows locks, written to os.json `services` and applied at once |

The status also carries `minPassphraseChars` (the create sheet's rule) and `lockOnOsLock`. Every change of the state (create, unlock,
lock, the idle lock, the OS session lock, a settings change) is the event `os://keystore` with the status.

The shell (CM-UI3): first use is the sheet "Create your BattalionOS passphrase" (the length rule, a strength hint, the passphrase twice,
the warning that a lost passphrase cannot be recovered). A Services or Armory call of an app's page that fails with `locked` or
`no-vault` opens the unlock (or create) sheet, and the call runs again after it; Cancel gives the app the first error. The taskbar
shows the lock state at its right end (a click locks, unlocks or creates); Settings > Keystore holds Lock now, "Lock after" and "Lock
when Windows locks". "Remember on this device" is not offered (the TPM latch waits for the owner's decision, Q1).

Argon2id cost for a new vault or passphrase (os.json `services`): `kdfMemoryKib` 262144 (256 MiB), `kdfIterations` 3,
`kdfParallelism` 1, tuned to 0.524 s per unlock on the reference PC (release build, `cargo run --release -p battalion-keystore
--example kdf_tune`). An existing vault keeps the values in its `vault.json`; one asking for more than `kdfMaxMemoryKib`
(1 GiB) is refused.

## Events (emitted to all windows)

| Event | Payload |
|---|---|
| `os://app-state` | `{id, state}` after `os_install_app`, `os_update_app`, `os_rollback_app` and `os_remove_app` end (`state` is null for a removed app) |
| `os://armory-progress` | `{id, op, stage, bytes, total, percent, reason?, etaMs?}`: `op` is `install`, `update`, `rollback` or `remove`; `stage` is the step (`download`, `verify`, `unpack`, `place`, `prepare`, `init`, `stop`, `switch`, `start`, `done`, `mark`, `delete`, `forget`); `bytes`, `total` and `percent` (0-100) only while `stage` is `download`, else null; `reason` and `etaMs` only while `stage` is `prepare` (the update waits for the app: "<app> will update when <reason>") |
| `os://app-updated` | `{id, from, to}` after an update applied (by `os_update_app`, or a pending one): the shell closes the app's view and opens it again on the new version |
| `os://app-open` | the app id; the shell opens the view of that app inside its window |
| `os://open-file` | `{id, path}` (OPEN-WITH-1): a file was handed to app `id`; the shell tells that app's frame only (`os_open_file`) |
| `os://app-window-closed` | the app id |
| `os://keystore` | the key vault's status (`os_keystore_status`'s answer) after a create, unlock, lock (Lock now, the idle lock, the OS session lock) or settings change (CM-UI3) |
| `os://login-changed` | `true` |
| `os://frame-login-url` | `{id, url}` (BOS-25) |
| `os://frame-login-closed` | `{id}` (BOS-25) |
| `os://badge` | `{id, badge}` when an app sets or clears its badge (`badge` is the text or null) |
| `os://action-request` | `{rid, id}` (CAL-AGENT-1): an agent asked app `id` for a write action; the OS window comes forward and the shell shows the prompt (`os_action_requests`) |
| `os://app-action` | `{id}` (CAL-AGENT-1): an action call waits for app `id`; the shell tells that app's frame only (`os_app_action`) |
| `os://personal-request` | `{rid, id}` (PERSONAL-APPS-1): an agent asked to install a personal app; the OS window comes forward and the shell shows the prompt (`os_personal_requests`) |
| `os://win` | `{bos: 1, event: "os_win", id, wid, change, ...}` (WM-2): to the owning app's windows only, not to all windows (see Window calls) |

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

| Command | Args | Who | Returns |
|---|---|---|---|
| `os_update_state` | | main | `{current, available: {version, notes} \| null, installing, busy: [{id, name, busy}], running: [id]}`; no network |
| `os_update_check` | | main | the same, after reading the feed. No feed, 404 or offline: `available` stays as it was, no error |
| `os_update_set_channel` | `channel` | main | BOS-NIGHTLY-CHANNEL-1: put the OS on `stable` (default) or `prerelease`, drop the old offer and check again; answers the state, now with `channel` and `channels`. `prerelease` also reads the newest pre-release (`plugins.updater.prereleaseList`, the GitHub releases API, no token) and offers the higher of it and stable; same pinned key |
| `os_update_install` | | main | downloads and verifies the signature first; only then stops every app, starts the installer (per user, no admin) and ends the OS. The installer starts the OS again; the apps that ran start again. A bad signature, a broken download or a failed stop is an error and nothing was stopped |
| `os_update_abort` | | main | Android only (BOS-AND-SELFUPDATE-1): Android did not install the update (cancelled, wrong signing certificate, no permission to install): the apps the update stopped start again and the downloaded APK is removed. On Android `os_update_install` answers `{apk, sha256, version}` after the sha256 check and the app stop; the shell hands it to Android's PackageInstaller (`bosSlots` op `osInstall`) |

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
  the installer (`/passive`) and starts the new version. A new version that does not start healthy within
  `launch.updateHealthMs` is rolled back (its tree ended, the folder put back, the old version started) and the next start shows
  a notice. Test builds only (`test-update`): `BATTALION_OS_UPDATE_INSTALLER` names a stand-in installer.
- **Startup crash guard** (`<home>/boot.json`): a start counts as failed until its desktop page loaded and it ran on for
  `launch.healthyAfterMs`, or it ended cleanly. After `launch.safeModeAfter` failed starts in a row the next start is **safe
  mode**: no app is started, updated or installed on its own (the update's resume list is dropped; pending updates, the agent
  inbox, bundled and first-run installs are skipped), the app installed or updated last (the journal) is held for that run
  (`os_start_app` refuses it), and a "BattalionOS recovered" Windows notice says so. A healthy safe-mode start makes the next
  start normal.
- **The OS log** is `<home>/logs/os.log` (capped with the `logs` settings): start steps, hand-offs, takeovers, safe mode,
  notices, exit, and every panic with a backtrace. A GUI start has no stderr, so stderr goes there too.

`launch` in os.json (defaults): `handoffTimeoutMs` 5000 (0 = no check, the single-instance plugin alone), `handoffRebuildMs`
20000, `takeoverWaitMs` 10000, `safeModeAfter` 2 (0 = never), `healthyAfterMs` 10000, `updateWaitOsMs` 60000,
`updateHealthMs` 120000. End to end in a sandbox: `scripts/bos-p0-1-e2e.ps1`.

## Developer builds (BOS-31)

A build with the cargo feature `dev` (never a release build) adds: `os_window_info` answers `dev: true`; the event `os://dev-app` (`{id, status: started|restarted|failed, ms?, error?}`); and
the command line `--dev-app <folder> [--dev-url <loopback url>]`. No command is added. See [apps/create.md](apps/create.md#develop-with-live-reload).
PERSONAL-APPS-1: a developer build also runs the inbox's dev ops (`install`, `update`, `rollback`, `uninstall`, `open`; `bos-app`, `scripts/bos-dev.ps1 -Install`) with no prompt; a release build refuses them. See [apps/personal-apps.md](apps/personal-apps.md).
