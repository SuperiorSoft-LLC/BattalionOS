# Window Lab (example, OS-WINMODE-1)

A test app for the window presentations of [docs/apps/windows.md](../../docs/apps/windows.md): `window`, `modal`, `sheet`,
`fullscreen` and `overlay`, switching between them, a modal opened over a window, a desktop modal, sheets, fullscreen, an
overlay, and D-pad focus (arrows, Enter, Esc / Back). It is in no catalog; no existing app uses presentations.

```
pnpm install      # links ../../packages/app-api
pnpm test         # the lab's choices (no OS needed)
pnpm build        # dist-app/ = app.json + ui/
```

QA in BattalionOS: Armory > Installed > **Install from folder...**, pick `examples/window-lab/dist-app` (it is unsigned: agree to
install it). Start **Window Lab**; it opens as a window inside the desktop.

1. **Show this window as**: each button switches the lab's own window. The layers button in the window's bar (the window's
   menu) does the same for the person. `Allowed here` lists what this device allows.
2. **Open a child**: a modal over the lab (dims only the lab, which then takes no clicks), a modal over the desktop, a bottom
   sheet over the lab, a side sheet, a fullscreen view, an overlay (bottom-right, above everything, nothing blocked), a plain window.
3. **Keys** (no mouse): Tab stays inside a modal or sheet; arrows move focus between buttons; Enter presses; Esc closes a modal or
   sheet (from the page or from its bar), and does nothing to a window, a fullscreen view or an overlay.
4. **Who decides**: the lab's manifest prefers `window`, so it opens as a window on every device; each child opens in the mode its
   button asks for. The OS never changes a mode by device type; it refuses only what the device cannot draw, with the reason.
