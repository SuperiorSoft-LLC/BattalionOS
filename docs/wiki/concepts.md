# Concepts

## The core and the apps

BattalionOS is split in two, and the line never moves:

| | The core (BattalionOS) | An app |
|---|---|---|
| What it is | A framework: shell, app host, Armory engine, generic OS capabilities | A feature: a file manager, a server dashboard, an agent board |
| Knows about the other? | No. The core names no app. | Yes. It asks the core for tools through its manifest. |
| Ships as | The OS installer (MSI, APK) | A signed `.bosapp` package from a catalog |
| Updated by | The OS's own signed feed | The Armory |

The core manages apps with its own parts only:

| Crate | Role |
|---|---|
| `battalion-app-api` | The contract an app and the OS speak: `app.json`, the catalog and feed formats, the C ABI. |
| `battalion-host` | The app manager: store, supervisor, page runner, the Armory engine, the capability server. |
| `battalion-desktop` | The BattalionOS window on Windows. |
| `battalion-android` | The same shell as an Android app. |
| `battalion-keystore`, `battalion-ssh`, `battalion-fs` | Generic tools the OS hands to apps: the vault, the SSH client, file roots. |

A guard test (`crates/battalion-host/tests/line.rs`) fails the build if an OS crate depends on an app's plugin host or
SDK. Apps may have plugins of their own; the OS never sees or manages them.

### When the core changes

Only to close a **generic** gap. If an app needs something only the OS can provide, the OS adds one tool that any app
can use, behind a permission. Example: the keystore and SSH transport were added as OS capabilities so that any app
needing keys or SSH reaches them the same way, rather than each app embedding its own.

## An app has up to two parts

Both are declared in the app's manifest, `app.json` ([Building apps](building-apps.md)):

- **A page** (`ui`): web files in the package. The OS shows them in a frame inside its window, each app at its own
  origin, under a Content-Security-Policy.
- **A process part** (`process.<platform>`): a native **library** per platform (`.dll`, `.so`, `.dylib`). This is the
  app's **sidecar**.

An app needs at least one of the two for the platform it runs on, or command-line tools (`cli`): a
[tool-only package](../apps/path.md#tool-only-packages) has no window and no process. A **page-only** app runs everywhere, including on a
phone.

## Sidecars: the one generic process capability

An app that needs native code (an engine, Docker, a database, a server) ships it as its process part, inside its own
signed package. The OS links none of it.

- The package names a **library**, never a program: `process.<platform>.exec` is refused.
- The OS starts **its own worker program** as the app's child, loads the library and calls its `run` on the app's own
  thread ([the ABI](../app-abi.md): `battalion_abi_version`, `battalion_app_run`, `battalion_app_stop`).
- On Windows the worker is in a **Job Object** with kill-on-close: if the OS is killed, the worker and everything it
  started end with it.
- The worker gets the app's own state folder, a per-start token, and an environment with every `BATTALION_*` variable
  removed. It gets no OS secrets.
- The sidecar writes a ready file with its loopback url and answers `GET health`. The OS adds that url to the page's
  `connect-src`, and the sidecar lets in only the page's origin (`uiOrigin`).
- The supervisor probes health, restarts a dead or hung app with backoff, and gives up after a limit
  (os.json `supervisor`).

## Permissions

An app's page and sidecar get nothing by default except the app's own key/value store and its badge. Every other
tool is granted by a **permission** in `app.json`:

- `permissions`: required. An unknown name refuses the manifest, so a typo never silently grants nothing.
- `optionalPermissions`: used when the OS offers them. An OS grants the ones it knows and ignores the rest, so one
  package installs on older and newer OS versions alike.
- **Privileged** permissions (`armory.manage`) may only be held by an app signed with the OS publisher key. Any other
  app asking for one is refused at install, on every install path.

Every call checks the permission again against the installed manifest. The full list:
[Permissions and capabilities](reference/capabilities.md).

## OS capabilities

A sidecar reaches the OS's tools through a loopback endpoint, `osUrl` in its run context (`BATTALION_OS_URL`):

- every request carries `X-Battalion-App: <app id>` and `Authorization: Bearer <per-start token>`;
- a request with an `Origin` header is refused: pages use their own frame calls instead;
- `POST /v1/call {cmd, args}` runs a capability, `GET /v1/events` long-polls OS events (session lock, keystore state,
  source changes).

The capability server is `crates/battalion-host/src/caps.rs`. Pages reach the OS by `postMessage` to the shell
([commands](reference/commands.md)); the client library is `@battalionos/app-api` (`packages/app-api`).

## The keystore

One passphrase-sealed vault per BattalionOS home, at `<home>/vault/` (`crates/battalion-keystore`). It is an OS tool,
not any app's.

- Created and unlocked **only in the shell's own sheet**. An app that needs it open calls `keystore.unlock_prompt`, and
  the OS shows its sheet naming the app.
- Argon2id for the passphrase; records sealed with XChaCha20-Poly1305. Nothing goes to Windows Credential Manager,
  DPAPI, `~/.ssh` or an ssh-agent.
- **Keys are operations only.** An app asks for a named ed25519 key with one use (`sign` for minisign signatures, or
  `ssh`) and gets the public half. It can ask the vault to sign; it never sees key bytes or the passphrase.
- Each app sees only its own records; names are scoped to the app by the OS.
- Locks after `keystore.lockAfterMs` of no use (default 30 minutes) and when the OS session locks (Win+L), or on
  **Lock now**.

Permission: `keystore`.

## SSH

SSH is part of the OS (`crates/battalion-ssh`): no `ssh.exe`, no `~/.ssh`, no agent. An app with the `ssh` permission
can run a command (`ssh.exec`) or open a tunnel (`ssh.tunnel_open`) with **its own key**, kept and used in the keystore.

- Host keys are trust-on-first-use, per app (`<home>/ssh/<app id>/known_hosts`). An unknown key is refused with its
  fingerprint so the app can show it and ask; a changed key is a hard stop.
- Output, stdin, timeouts and tunnels per app are bounded by os.json `ssh`.

## Sources, live

Where apps come from is one merged view owned by the OS: remote catalogs (os.json `armory.sources`), each paired PC,
the local repos and their linked folders, and the feed of each installed app. The OS notices changes **by itself**
(`crates/battalion-host/src/armory/sources.rs`, `crates/battalion-desktop/src/sources.rs`):

| Change | Noticed by |
|---|---|
| os.json edited, a local repo added or republished | a file watch on the desktop, plus a rescan timer |
| a remote catalog or an installed app's feed updated | a conditional poll (ETag / If-Modified-Since) with jitter |

Reads also happen at start, after the machine resumes, and when the network comes back. A broken answer never replaces
the last good copy. On a change, every window and app hears one event, `os_sources_changed`, and the Armory's lists and
"update available" marks refresh without anything open. Timing is in os.json `armory` ([settings](reference/settings.md)).

## Files

The OS has one root folder for apps' file calls (os.json `fs.root`; by default a `BattalionOS Files` folder). Apps
with `files.read` / `files.write` list, read, watch and write under it; `files.user` gives only the system pickers.
