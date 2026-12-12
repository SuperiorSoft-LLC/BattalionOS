# Permissions and capabilities

Truth: `crates/battalion-app-api/src/manifest.rs` (the names), `crates/battalion-host/src/caps.rs` (the capability
server), [docs/app-abi.md](../../app-abi.md), [docs/commands.md](../../commands.md).

## Manifest permissions

An app asks for these in `app.json` `permissions` (required) or `optionalPermissions` (granted when this OS knows them).
An unknown name in `permissions` refuses the manifest.

| Permission | Gives | Notes |
|---|---|---|
| (none) | The app's own key/value store (`os_store_*`), its taskbar badge | Always available |
| `files.user` | The system file and folder pickers | On a phone: the document picker |
| `files.read` | List, stat, read and watch under the OS root folder (`fs.root`) | Does not grant the pickers |
| `files.write` | Write, mkdir, rename, copy, trash and delete under the OS root | Does not grant `files.read` |
| `network` | Open `http`, `https` and `mailto` links in the system browser | |
| `window` | More windows of the app's own | |
| `login.window` | A sign-in window whose addresses are reported to the page | Not served on a phone yet |
| `notifications` | Notices (inside BattalionOS on the desktop; a channel per app on a phone) | |
| `scan.code` | Scan a QR code; the page gets only the text | Phone only |
| `phone.call` | Place a call after the OS's own confirm sheet | Phone only |
| `process.spawn` | Start a program | Never granted on a phone |
| `keystore` | The sidecar's own keys and values in the OS keystore | Process part, via `osUrl` |
| `ssh` | The OS's SSH transport with the app's own key | Process part, via `osUrl` |
| `armory.manage` | The Armory engine | **Privileged**: only an app signed with the OS publisher key |

`services.manage` is retired: an app that still names it loads, and it grants nothing.

## OS capabilities (process part)

A sidecar reaches these at `osUrl` (run context) / `BATTALION_OS_URL`, loopback HTTP:

- Headers: `X-Battalion-App: <app id>`, `Authorization: Bearer <contents of tokenFile>` (a per-start token). A request with
  an `Origin` header or another `Host` is refused.
- `POST /v1/call {cmd, args}` answers `{ok: true, value}` or `{ok: false, code, error}`.
- `GET /v1/events?after=<seq>&waitMs=<ms>` long-polls `{seq, events: [{seq, kind, data}]}`. Kinds: `session` (the OS
  session locked or unlocked), `keystore` (exists, unlocked), `sources` (where apps come from changed).

| Call | Permission | Does |
|---|---|---|
| `session.state` | none | `{locked, seq}` |
| `keystore.status` | `keystore` | Whether the vault exists and is unlocked |
| `keystore.key {name, use}` | `keystore` | Make (on first use) or read a key with one use, `sign` or `ssh`; returns `{public}` |
| `keystore.public {name}` | `keystore` | The public half |
| `keystore.sign {name, data, comment}` | `keystore` | A minisign signature |
| `keystore.ssh_sign {name, data}` | `keystore` | An SSH signature blob |
| `keystore.value_put` / `value_get` / `remove` | `keystore` | The app's own small secrets |
| `keystore.list` | `keystore` | The app's own record names |
| `keystore.unlock_prompt {reason?}` | `keystore` | The OS shows its unlock sheet naming the app |
| `ssh.key {key?}` | `ssh` | The app's SSH public key |
| `ssh.exec {host, port?, user, command, hostKey?, key?, stdin?, timeoutMs?}` | `ssh` | `{status, stdout, stderr, truncated}` (base64) |
| `ssh.tunnel_open {host, port?, user, hostKey?, key?, remoteHost, remotePort}` | `ssh` | `{id, localPort}` |
| `ssh.tunnel_close {id}`, `ssh.tunnels` | `ssh` | Close one, list the app's tunnels |

Error codes: `auth`, `permission`, `bad-args`, `bad-name`, `unknown`, `locked`, `no-vault`, `not-found`, `wrong-kind`,
`too-large`, `host-key-unknown`, `host-key-changed`, `auth-rejected`, `timeout`, `failed`.

Key and value names: 1 to 128 of `A-Z a-z 0-9 . _ - /`, scoped to the app by the OS.

## The run context

What `battalion_app_run` receives (one JSON object): `contract`, `abi`, `appId`, `appVersion`, `appDir`, `stateDir`,
`readyFile`, `tokenFile`, `args`, `uiOrigin` (when the app has a page), `osUrl`. The same values are in `BATTALION_*`
environment variables of the worker.
