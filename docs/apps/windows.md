# Window presentations (OS-WINMODE-1)

One OS window, several ways to show it. A window keeps its kind (`inline`, `float`, `native`, `fill`: where it lives,
WINDOW-MODEL-1) and gains a **presentation**: how the OS draws it. The same page works in every presentation; the OS picks
one per device, the app may ask for another, and the person can switch from the window's menu. The OS knows nothing about
any app: it reads only the app's `app.json` and the window's own record.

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
- `presentation`: the one it prefers. Must be in `presentations`. Refused at install otherwise (`ui.window: ...`).

## Device policy

A device has a form factor: `desktop`, `phone` or `tv`. The OS build gives it (the desktop is `desktop`); os.json
`windows.formFactor` (the setting `bos.windows.formFactor`) overrides it, so QA can try the TV rules on a PC.

| Form factor | Allows | Default order |
|---|---|---|
| `desktop` | all five | window, modal, sheet, overlay, fullscreen |
| `phone` | sheet, fullscreen, modal, overlay | fullscreen, sheet, modal, overlay |
| `tv` | fullscreen, modal, overlay | fullscreen, modal, overlay |

The presentation of a window opened without one: the app's preferred one if the device allows it, else the first of the
device's order that the app allows, else `window` (an app that allows nothing the device has keeps its own way). A request
(`os_win_open` or `os_win_set` with `presentation`) must be allowed by both the app and the device, or it is refused by
name (`... does not list 'modal'` / `... a tv does not show 'window'`). The policy is one pure function,
`battalion_app_api::presentation::resolve`; the shell only draws what the window record says.

## `bos.window` 1.1 (minor: everything is added)

| Call | New fields |
|---|---|
| `os_win_open` | `presentation?`, `edge?` (sheet), `parent?` (a wid of the same app: a modal or sheet over that window) |
| `os_win_set` | `presentation?`, `edge?`: switch an open window |
| `os_win_list` / `WindowInfo` | `presentation`, `edge?`, `parent?`, `presentations` (what this window may switch to on this device) |
| `os_win` event | `{change: "presentation", wid, presentation, edge?}` when the mode changed (the app or the person) |

App-api: `bos.windows.open({..., presentation: "modal", parent})`, `bos.windows.present(wid, "sheet", {edge})`. The kit's
`WindowHandle` has `presentation`, `present(p, edge?)` and an `on("presentation")` listener. An app that needs 1.1 says so:
`"requires": [{"api": "bos.window", "version": "1.1.0"}]`.

The person switches from the window's menu (the layers icon in its bar), which lists `presentations`. The shell calls
`os_shell_win` with `os_win_set {wid, presentation, edge?}`: the OS's own call, still under the same policy. That is the only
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

The shell draws presentations in `PresentedWindow` (`crates/battalion-desktop/ui/src/PresentedWindow.tsx`). A form factor that draws
them differently gets a sibling (`PresentedWindow.phone.tsx`, `.tv.tsx`) chosen at the top of `App.tsx` with the other
platform views, never an `if (tv)` inside a component. A phone has no OS windows yet (WM-2), so there is no phone sibling
today; it comes with phone windows.

## Rules kept

- Every window of every existing app is `window`, exactly as before; nothing here changes an app that does not opt in.
- No host-OS popups: every presentation is drawn by the shell with the kit.
- The test app is `examples/window-lab` (not in any catalog). Its README says how QA runs it.
