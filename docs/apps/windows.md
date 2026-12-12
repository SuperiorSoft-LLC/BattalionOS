# Window presentations (OS-WINMODE-1)

One OS window, several ways to show it. A window keeps its kind (`inline`, `float`, `native`, `fill`: where it lives,
WINDOW-MODEL-1) and gains a **presentation**: how the OS draws it. The same page works in every presentation. **The developer
decides** which one: the `bos.window` call, else the manifest's preference, else `window`. The person can switch from the
window's menu. The OS never picks a mode by device type, and knows nothing about any app: it reads only the app's `app.json`
and the window's own record.

| Presentation | Drawn as | Blocks | Closes with |
|---|---|---|---|
| `window` | today's movable, resizable window (title bar, drag, resize, snap) | nothing | its close button |
| `modal` | centered box, a dim backdrop under it; focus is trapped inside | its `parent` window, or the whole desktop without one | close button, Esc, Back |
| `sheet` | slides in from an `edge` (`bottom` default, `top`, `left`, `right`), full width or height | its `parent`, or the desktop | close button, Esc, Back |
| `fullscreen` | the whole work area, no title bar; a small corner bar keeps the mode menu and close | nothing (it covers everything) | close button |
| `overlay` | a small box above every other window (a mini player, a notice); never takes focus by itself | nothing | close button |

Only shell-drawn windows (`float`, and a `windowed` main window) take a presentation other than `window`. `inline`,
`native` and `fill` are always `window`; asking otherwise is refused.

## The manifest

```json
"ui": { "entry": "index.html",
        "window": { "mode": "windowed", "width": 720, "height": 480,
                    "presentations": ["window", "modal", "sheet", "fullscreen", "overlay"],
                    "presentation": "window" } }
```

- `presentations`: the ones the app allows (each window of it). Absent = `["window"]`: every existing app stays as it is.
- `presentation`: the one a window opens in when the call names none. Must be in `presentations`. Refused at install otherwise
  (`ui.window: ...`). Absent = `window`.

## Who decides

1. The call: `os_win_open` / `os_win_set` with `presentation` (or the person's menu). It must be in the app's `presentations`, or
   it is refused by name (`the app's ui.window.presentations does not list 'modal'`).
2. Else the manifest's `presentation`.
3. Else `window`.

No form factor, device type or OS setting changes this. The OS refuses only a mode the device **cannot draw**, and says why:

- A device that draws no OS windows (a phone today: a window opens as one of its views): `presentation 'modal' cannot be shown on
  this device: it draws no OS windows (...)`.
- A window the OS does not draw itself (`inline`, `native`, `fill`): `presentation 'modal' needs a float window (kind "float") ...`.

A manifest preference the device cannot draw opens as `window` (it is a preference, not a request). Both rules live in the
WM's window calls (`win_calls.rs`, `battalion_app_api::presentation::resolve`); the shell only draws what the window record says.
A TV or phone build that draws OS windows later states what it can draw the same way, with a reason, never by choosing modes.

## `bos.window` 1.1 (minor: everything is added)

| Call | New fields |
|---|---|
| `os_win_open` | `presentation?`, `edge?` (sheet), `parent?` (a wid of the same app: a modal or sheet over that window) |
| `os_win_set` | `presentation?`, `edge?`: switch an open window |
| `os_win_list` / `WindowInfo` | `presentation`, `edge?`, `parent?`, `presentations` (what this window may switch to: the app's list) |
| `os_win` event | `{change: "presentation", wid, presentation, edge?}` when the mode changed (the app or the person) |

App-api: `bos.windows.open({..., presentation: "modal", parent})`, `bos.windows.present(wid, "sheet", {edge})`. The kit's
`WindowHandle` has `presentation`, `present(p, edge?)` and an `on("presentation")` listener. An app that needs 1.1 says so:
`"requires": [{"api": "bos.window", "version": "1.1.0"}]`.

The person switches from the window's menu (the layers icon in its bar), which lists `presentations`. The shell calls
`os_shell_win` with `os_win_set {wid, presentation, edge?}`: the OS's own call, under the same rules. That is the only
`os_win_set` the shell may make (no title, badge or bounds).

## Focus and D-pad (TV has no mouse)

Every presentation is usable with arrows, Enter and Back alone.

- **Initial focus**: a window that opens or changes to `modal`, `sheet` or `fullscreen` takes focus: its frame is focused and
  its box shows the focus ring (`data-focus-ring`). `overlay` never takes focus.
- **Focus trap** (`modal`, `sheet`): Tab, Shift+Tab and the arrows cycle through the window's own focusable parts (its bar
  buttons and its frame) and never leave it while it is up. The backdrop takes pointer presses and does nothing with them.
- **Back**: Esc, `GoBack` and `BrowserBack` close a `modal` or `sheet`, in the shell and in the page. The page gets the key
  first: its handler may `preventDefault()`; an unhandled Back is sent to the OS by app-api's `installDpad` (it closes the
  window when `backCloses(presentation)`), so a page needs no code of its own.
- **D-pad in a page**: `installDpad(root, {onBack})` from app-api moves focus between the page's focusable elements by
  direction (the nearest one in the arrow's direction, `spatialNext`), Enter presses the focused one, Back as above. The
  shell uses the same functions for its bar, so there is one rule.

## Platform views

The shell draws presentations in `PresentedWindow` (`crates/battalion-desktop/ui/src/PresentedWindow.tsx`). A platform that draws
them differently gets a sibling (`PresentedWindow.phone.tsx`, `.tv.tsx`) chosen at the top of `App.tsx` with the other
platform views, never an `if (tv)` inside a component. A phone has no OS windows yet (WM-2), so there is no phone sibling
today; it comes with phone windows.

## Rules kept

- Every window of every existing app is `window`, exactly as before; nothing here changes an app that does not opt in.
- No host-OS popups: every presentation is drawn by the shell with the kit.
- The test app is `examples/window-lab` (not in any catalog). Its README says how QA runs it.
