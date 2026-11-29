# WINDOW-MODEL-1: one window system for apps and floats

Ticket 4c56ce10. Owner (verbatim, short): "A window is a window and technically this app should be loading in a window ... it
needs the flexibility to load any way the developer wants. already windowed or not."

## 1. Today (reproduced)

Two models live side by side:

| | App "view" (the main window) | WM windows (`inline`, `float`, `native`) |
|---|---|---|
| Owner | the shell's reducer (`store.ts` `views`, `active`) | the host's `WindowManager` actor (`windows.rs`), WM-1 |
| Opened by | `os_open_app_window` -> `os://app-open` -> `view-open` | `os_win_open` (page) / `os_shell_win_pop_out` |
| Drawn by | `AppFrames.tsx`: a frame that fills the app area, no chrome | `FloatWindows.tsx` (float: WindowFrame, drag, resize, snap), `window.html` (native) |
| Minimize / restore | `view-minimize` (shell state only) | `os_win_minimize` / `os_win_focus` (WM state, `os://win` event) |
| Taskbar entry | from the process state (`taskItems`) plus `views` | grouped under the app's button (inline, native) or its own entry (float, MIN-FLOAT-1) |
| Persisted | no | `(app, key)` geometry in `state/windows/<app>.json` |
| Size / chrome options | `ui.window.{width,height}` is read only for the old `app-<id>` OS window | `os_win_open` `bounds`, `state` |

Repro (unit level, `barItems` on the current tree): an app with a view open has a taskbar button with **0 windows** (the main
window is not a window); a popped-out `native` window of an app whose process is stopped (UI-only app) has **no taskbar entry at
all**, because the button is driven by the process state and the shell's view list, not by the windows. A float's entry and a
view's entry follow different rules (MIN-FLOAT-1 had to special-case the float). That is the owner's "two ways".

Recent history kept as is: WM-1..WM-8 (table, calls, taskbar groups, chrome, SDK, native, low memory, float), FLOAT-ADOPT-1,
MIN-FLOAT-1 920efb2 (float = own entry), RESIZE-UX-1 914963e (pointer drag/resize), POPOUT-FIX-2 b80f41d, BOS-LAYOUT-1 0e67cd9.
Nothing here re-does them: the float drawing, drag code, chrome and native windows are reused; the change is that the main
window joins the same table.

## 2. Options

| Option | What | Trade-off |
|---|---|---|
| A. Sync | keep shell views, mirror them into the WM | two sources that can disagree; the owner's complaint stays true underneath. Rejected. |
| B. Main window = a float, `state: maximized` | no new kind | a "fill" app would get drag/snap/z among floats and chrome by default; Infantry AI changes look and stacking. Breaks "defaults keep today". Rejected. |
| **C. Main window is a WM row with its own kind `fill`** | the WM table is the one source; `fill`/`float`/`native` are draw kinds of the same record; options are fields | one more enum value, the shell's views become a projection of the table. **Chosen.** |

## 3. The one window record (contract first)

`Window` (host `windows.rs`, schema `window.schema.json`, TS `window.gen.ts`) gains, all additive and defaulted:

| Field | Values | Default |
|---|---|---|
| `kind` | `inline` \| `float` \| `native` \| **`fill`** (fills the desktop area above the taskbar, no drag, below windowed windows) | `inline` for `os_win_open` (unchanged) |
| `main` | `true` on the app's main window (one per app, key `bos:main`, opened by the OS) | `false` |
| `chrome` | `{minimize, maximize, close, popOut}` booleans: which title-bar controls show | all `true`; a `fill` main window: all `false` |
| `resizable` | bool | `true` |
| `minSize` | `{w, h}` | none (the geometry floor 320x240 still applies) |
| `taskbar` | bool: the window has a taskbar entry | `true` |

Keys starting `bos:` are the OS's: `os_win_open` refuses them, so an app can never open or collide with its main window by key.

### app.json `ui.window` (manifest.rs, validated)

```json
"ui": { "entry": "ui/index.html",
        "window": { "mode": "windowed", "width": 1000, "height": 680, "x": 80, "y": 40,
                    "resizable": true, "minWidth": 480, "minHeight": 320,
                    "chrome": { "minimize": true, "maximize": true, "close": true, "popOut": true },
                    "taskbar": true } }
```

- `mode`: `fill` (default; Infantry AI today), `windowed` (a `float` inside the desktop; the Files app), `external` (a `native`
  OS window). `width`/`height` become optional (they were required with `window`; every existing manifest still parses).
- Validation (`ManifestError::BadWindow`): known mode only; `width`, `height` 1..=16384; `minWidth <= width`, `minHeight <= height`
  when both are set; `x`, `y` >= 0. Unknown fields stay ignored (the manifest rule).
- The battalionOS-apps checker (`check_catalog.py`) checks permissions only; this adds no permission, so it needs no change.

### Calls

- New main-only `os_shell_win_main {id}`: opens or focuses app `id`'s main window from its installed `ui.window` (saved geometry wins,
  as for every window). The OS owns it, so it needs no `window` permission (every app has a main window). Grant in
  `capabilities/main.json`; frozen in `commands_frozen`.
- `os_win_open` takes `chrome?`, `resizable?`, `minSize?`, `taskbar?` for a child window (app-api `WindowSpec`). `kind: "fill"` is
  refused for a child (the desktop area belongs to main windows; a child asks `float` + `state: maximized`).
- The existing calls act on the main wid like any wid (`os_win_minimize`, `os_win_focus`, `os_win_close`, `os_win_list` lists it):
  same code path. `os_show_desktop` / `os_close_app_window` from the page become minimize / close of the main window.
- `os_shell_win_pop_out` takes a `fill` or `float` main window too (the user's switch to an own window, when `chrome.popOut`).

## 4. The one manager on the shell side

- Desktop: `views` / `active` are derived from the WM table (`mainWins`): an app's view is open while its main window exists; the
  active view is the topmost non-minimized `fill` main window. `view-open` / `view-minimize` / `view-close` call the WM
  (`os_shell_win_main`, `os_win_minimize`, `os_win_close`) and the next `os_win_list` / `os://win` sets the model.
- Drawing: `AppFrames` draws every main window's frame (it keeps the full bridge). `fill` = today's full area. `float` (windowed)
  = the same box, chrome, drag, resize and snap as a float: the per-window part of `FloatWindows` is extracted into one
  `WindowBox` used by both, honouring `chrome`, `resizable`, `minSize`. Windowed boxes stack by the WM `z` in the window layer,
  above `fill` windows (today's order: floats above views). `native` = `window.html`, unchanged.
- Taskbar (`barItems`): one rule. Every window with `taskbar: true` is listed; the app's button exists while the app has any window
  (or a live process, or an ended phone slot), and holds its main window plus grouped `inline`/`native` windows; floats keep their
  own entry (MIN-FLOAT-1). A click on the button acts on the main window through the WM (focus / minimize).
- Phone: no windows of its own (unchanged policy, "A phone has no windows of its own"); the shell keeps its local view list there and
  answers the same record shape. Not migrated in this ticket.

## 5. Defaults (nothing changes for an app that sets nothing)

Infantry AI sets `ui.window` width/height only: `mode` fill, chrome none, taskbar yes: it looks and stacks as today. Floats,
native windows, pop-out, grouping, `bos.taskbar.groupWindows`, saved geometry: unchanged. The old `app-<id>` own window
(`open_app_window`) is kept as is.

## 6. Expensive to reverse

1. **Manifest field names** (`ui.window.mode`, `chrome`, `taskbar`, `minWidth`...): published apps and the catalog read them;
   renaming later means a manifest version bump. Chosen to mirror the WM record so there is one vocabulary.
2. **Reserved key prefix `bos:`**: once apps ship keys, reserving more is a break. Reserved now, while no app uses a colon key.
3. **`fill` as a WM kind in the persisted file**: saved files carry it; an older OS reading a newer file must not fail, so `Saved`
   reading stays lenient (an unknown kind is dropped, not an error).

Cheap to reverse: the shell projection, `WindowBox` extraction, taskbar rule.

## 7. Tests (Phase 2)

- Rust: manifest `ui.window` parse + each validation error; WM opens `bos:main` from the manifest spec, `os_win_open` refuses `bos:`
  keys and child `fill`; `commands_frozen` covers `os_shell_win_main`.
- UI (vitest): taskbar entry for every kind (fill main, windowed main, float, native, of a stopped UI-only app); minimize/restore of
  a main window and of a float through the WM; fill vs windowed launch draws; chrome hidden when `chrome` says so.
- Visual (Try / bos-dev): fill app with its entry; windowed Files with its entry; a float with its own entry; minimize + restore of
  each; pop-out. Screenshots in `%TEMP%\window-model-1\`.

## 8. Window icons (owner report, added during Phase 2)

A popped-out window showed another taskbar/title icon than the BattalionOS window: each OS window was built on its own
(`main.rs`, `host.rs` `open_app_window`, `commands.rs` sign-in windows, `native_tauri.rs` native windows), some without `.icon()`,
while the tray used `default_window_icon()`. Decision: one builder, `src/os_window.rs`, builds every OS window and sets a defined
icon: the app's own `icon` (png/ico) for an app's window, else the OS icon. Option rejected: adding `.icon()` at each site (it drifts
again with the next window). Guard: `every_os_window_is_built_by_the_one_builder` (tests/commands_frozen.rs).
