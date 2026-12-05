# BattalionOS on a phone

The Android app (`crates/battalion-android`, Tauri 2) **is the OS**: the same shell, the same Armory engine, the same
app states as on the desktop. What differs is only what a phone has. Install: [Install > Android](install.md#android).

## Apps on a phone are page-only

A phone runs app **pages** only. To run on Android an app needs a `ui`, no `init`, and a feed entry for
`android-aarch64` (every Android device, the x86_64 emulator included, takes that one entry, because the package holds
no native code).

The Armory's `pagesOnly` setting is on for Android. After unpacking and before installing, it refuses an app with
`init` and any file whose first bytes say it is native code (ELF, dex, JAR/APK, DLL/EXE, Mach-O, Java classes), judged
by content, never by name. `process.spawn` is never granted on a phone.

## One process per open app

Each open app's page runs in its **own Android process slot**, not in the shell's window
(`gen/android/.../SlotHub.kt`, `AppSlot.kt`):

- A fixed pool of 4 slot activities, each its own process. The OS gives a slot to an app while it is open and ends the
  slot's process before it serves another app.
- Each slot has its own WebView data folder, so an app's cookies and storage are its own.
- Pages are served by the slot itself at `http://<app-id>.bos.localhost/`, with the same rules and
  Content-Security-Policy as the desktop page server. No loopback port is opened.
- **Settings > Apps open at once** sets how many slots may be in use (1 to 4). When all are busy, the slot used longest
  ago is closed and the shell says so.

## Platform views

The shell picks its layout from the platform it runs on: one shell, a phone layout and a desktop layout. A shell view
that a person answers (the agent-action approval, the keystore sheet) has a **phone sibling**: the same state and the
same rules, drawn for a touch screen (`crates/battalion-desktop/ui/src/App.tsx`). On a phone: one tap opens an icon,
back closes the Armory and then returns an open app to the desktop, and the layout keeps clear of system bars, the
cutout and the keyboard.

App pages see the same calls on both platforms. On a phone the OS runs them with Android:

| Call | On a phone |
|---|---|
| `os_pick_file` / `os_pick_folder` | the system document picker; returns a `content://` address |
| `os_open_external` | an Android intent |
| `os_notify` | a notification channel per app |
| `os_scan_code` (`scan.code`) | the system code scanner; the page gets only the text, never the camera |
| `os_phone_call` (`phone.call`) | the OS's own confirm sheet first, always |

## Pairing with your PC

In the desktop's **Settings > Your phone** you can share the PC's **My apps** repo with paired phones, read-only, over
HTTPS (`crates/battalion-host/src/armory/pcrepo/`). It is off by default.

- Pair by scanning a QR code. The phone pins the PC's certificate from the code; there is no CA.
- On: the share listens on loopback only; LAN is a separate opt-in that drops peers outside private, link-local and
  Tailscale ranges.
- On the phone, the PC appears as an Armory source, **Your PC**. Its apps install through the usual checks, signed with
  the PC's pinned key.
- Optional: send the PC's notices to the phone, and approve personal-app installs from the phone (each answer signed by
  the phone's own device key).
- Revoke a phone at any time; its connections close at once.

## Updates

The Android OS updates itself from its own feed. Android shows its own confirm; your apps and their data are kept.

## Planned

- **Device link** (planned): a generic, app-scoped channel over the existing pairing. Any app could post a request to a
  paired device; the phone shows it, signs the answer with its device key, and the OS hands the signed answer back to
  that app only, without reading the payload. It would be gated by a permission and audited by the OS.
