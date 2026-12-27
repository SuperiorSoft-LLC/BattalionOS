# Commands, events and tools

The full, frozen list is [docs/commands.md](../../commands.md); a guard test (`commands_frozen.rs`) keeps it in step with
the code. This page is a summary.

## How an app page calls the OS

A page runs in a frame at its own origin and posts `{bos: 1, cmd, args}` to its parent; the shell answers. The OS knows
the app from the frame itself, never from the message. Each call that needs a permission checks the installed
`app.json` at every call. Events arrive as `{bos: 1, event, ...}` messages.

| Group | Examples | Permission |
|---|---|---|
| The app itself | `os_app_status` (incl. its sidecar url), `os_app_health` | none |
| Own store | `os_store_get`, `os_store_set`, `os_store_delete`, `os_store_list` | none |
| Pickers | `os_pick_file`, `os_pick_folder` | `files.user` |
| Files | `os_fs_list`, `os_fs_stat`, `os_fs_read`, `os_fs_watch`; `os_fs_write`, `os_fs_mkdir`, ... | `files.read`, `files.write` |
| Links | `os_open_external` | `network` |
| Notices | `os_notify` | `notifications` |
| Sign-in | `os_login_window_open`, `os_login_window_close` | `login.window` |
| Phone | `os_scan_code`, `os_phone_call` | `scan.code`, `phone.call` |
| Open with | `os_open_with` | none; the app's `fileTypes` decide what it is offered |
| Agent actions | `os_app_action_take`, `os_app_action_done` | the app's `actions` |

Events a page hears include `os_sources_changed`, `os_session` (lock), `os_open_file`, `os_notify_click`,
`os_login_url`.

## Shell events

Emitted to every OS window: `os://app-state`, `os://armory-progress`, `os://app-updated`, `os://sources-changed`,
`os://keystore`, `os://keystore-request`, `os://session`, `os://personal-request`, `os://action-request`,
`os://os-update`, `os://first-run`.

## Command line

| Command | Does |
|---|---|
| `BattalionOS.exe --open <app id>` | Open an app (or hand the request to the running OS) |
| `bos-pack <folder> --out <dir> --key <file> --base-url <url>` | Package and sign an app ([Building apps](../building-apps.md)) |
| `bos-pack --new-key <file>` | Make a minisign key with no password |
| `bos-pack submit <folder> --release-dir <dir>` | Check and submit a catalog entry to battalionOS-apps |
| `bos-app personal <folder> --agent <name>` | An agent asks to install a personal app; the person approves in the OS |
| `bos-app sign <file> --name <what> --version <v> --agent <name>` | A release job asks for a signature; the owner allows it in Settings > Signing keys. The answer carries `result.signature` |
| `bos-app status <rid> --wait <s>` | Wait for that answer |
| `bos-app install / update / rollback / uninstall / open` | Headless installs, developer builds only |

`bos-app` prints one JSON line; exit 0 = approved or done, 2 = still waiting, 1 = declined, refused or failed, 64 = bad use.
`bos-pack`: exit 0 = packed, 1 = refused, 64 = bad use.

## Scripts

| Script | Does |
|---|---|
| `scripts/bos-dev.ps1` | A developer OS with apps from folders and live reload |
| `scripts/local-os-repo.ps1` | The local OS feed and app catalog ([local repo](../contributing/local-repo.md)) |
| `scripts/scan` | The publish scan |
| `packaging/release-os.ps1` | Build and sign the MSI and `latest.json` |
