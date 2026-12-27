# WEB-0: the browser version of BattalionOS (design)

Status: design only, 2026-12-11, base `os-user-roles-series` `023cfca`. No product code changed. Where this page and the code
disagree later, the code wins.

**The owner's words (2026-12-11).** "Next we build the web browser version of the app. We test it in a Docker container to make
sure it works, then connect to my real droplet. The server-side OS should operate just the same. We built it so the UI detaches,
or that is how it should work. We also get telemetry on how an app works on a cheap droplet, to understand how far we can push
our services. We have a runner, the OS, etc. The OS can technically act as a runner, but these should stay decoupled: a user
with AI agents may not want to spend their production site's resources on the harness. For simplicity keep the defaults for now."

**In one paragraph.** A new binary, `bos-server`, runs the same `battalion-host` core the desktop runs (supervisor, capability
server, module host, keystore, Files, users) on Linux with no Tauri and no window. In front of it sits a small gateway on the
same process: it serves the existing React shell and the app pages over HTTP, and carries the shell's `os_*` calls and the OS
events over one WebSocket, after a sign-in that names a `Principal` (`Transport::Remote`, password provider, never `auto`). The
shell's `os.ts` picks its transport at run time (Tauri IPC on the desktop, WebSocket in a browser); nothing else in the UI knows
which one it has. It ships as one Docker image whose home is one volume laid out as the per-user tree of USER-ROLES-0. The
same image runs on this PC under Docker Desktop and later on the owner's droplet, behind a TLS proxy; deploy targets are data. A
sampler records CPU, memory, disk, per-app and per-call cost into the home, shown to the owner in an OS view, never sent
anywhere. The Infantry runner stays a separate container; the OS never embeds it.

## 0. NO-REDO check

Searched: done and archived tickets (`infantry_archive` for browser, web version, headless, telemetry; `infantry_board`),
BattalionOS history (`git log --grep` for web, browser, headless, docker, server, remote, transport, detach, telemetry, metric),
`docs/`, and the code. **Nothing builds a browser version of the BattalionOS shell, a server binary for the OS, a WebSocket
transport for shell calls, web sign-in, an OS Docker image or telemetry.** What exists, and what this design builds on without
redoing it:

| Piece | Where | What it gives this design |
|---|---|---|
| DETACH-1 (ticket 4b0e880a, **backlog, never started**) | board | The same compass as a design ticket ("one call/subscribe bus (Tauri + WebSocket), headless core in Docker, browser test"). Not done, so no redo; **this page covers its whole phase 1** (inventory 1, neutral layer 1.3, one UI bus 1.1, headless Docker 4, browser test WEB-10, what cannot go remote 2.4, reuse 1.5, auth seam 3, tickets 8). Recommendation to the PM: close DETACH-1 as covered by WEB-0. Not touched here (scope). |
| USER-ROLES-0 + series (`a88b0fb` .. `023cfca`) | `docs/user-roles.md` section 5, `crates/battalion-host/src/principal.rs`, `auth.rs`, `paths.rs`, `usermgmt.rs` | `Principal { uid, role, rights, method }`; `Transport::{Local, Remote}` with `sign_in_auto` refused on `Remote`; `trait AuthProvider` with `auto` + `password` (argon2id under `keys/auth/<uid>/password`); `SystemPaths::as_user(uid)` (the per-user tree); `supervisor::Supervisors` keyed `(user, app)`; `caps::Caller.user`; `KeyVault::for_user`; `fs::open_for`. The browser version is the "one principal per connection" case that design reserved. |
| FS-REMOTE-0/1 (`docs/plans/FS-REMOTE-PLAN.md`, ticket 08ebea11) | `tools/fs-service/` (`bos-fs-service`, Dockerfile on a static musl scratch image, `check.sh`), `crates/battalion-fs` | The wire shape this design reuses (`POST /v1/call {cmd,args}` -> `{ok,result}` / `{ok:false,error:"... [code]",code}`, status by code, SSE watches over `fetch`), the first Rust-in-Docker image of the repo (`tools/fs-service/Dockerfile`, `compose.yaml`: loopback publish, read-only fs, `cap_drop: ALL`, token as a Docker secret), and remote file roots. It found "there is no browser build of the BattalionOS shell"; still true. |
| The bus (OS-MODULES-1, `docs/os-modules.md` section 3; MOD-HOSTCALL-1 `6a6a556`) | `crates/battalion-host/src/caps.rs` (`Capability`, `Dispatch`, `Events`), `hostcall.rs` (`HostBus`) | App and module calls already go through one JSON call table plus a seq'd event log. The gateway reuses `Dispatch` and `Events`; it adds no second bus. |
| Capability server | `caps.rs` `CapsServer::start` (tiny_http on `127.0.0.1:0`; `POST /v1/call`, `GET /v1/events?after=<seq>`; per-app token from `run/<id>/token`; `max_inflight`; refuses any `Origin`) | How an app's process part calls the OS. Runs unchanged inside `bos-server` (loopback inside the container); its contract is the one the gateway mirrors (1.5). |
| `Transport` / `auto` rule | `principal.rs` (decision 8.3 of USER-ROLES-0) | Already enforced in code; this design only feeds it `Remote`. |
| Headless probes | `modhost::probe` (test homes), `bos-app` (writes the inbox) | Prove the core runs with no GUI in tests. Not a server; not reused as one. |
| SIM-SERVER-2/3 (`73eb5ed`, `e305933`), CM-B4 (`5a9d804`), CM-SEC3 (`a3277f6`) | `battalion-ssh`; the Services engine in its own repo (`SuperiorSoft-LLC/battalionos-services`, Caddy edge `caddy.rs`, `docs/security/crypto-inventory.md` T6) | SSH to a fresh box, "Add server end to end" with Docker and a Caddy TLS edge, proven on a simulated server container. The droplet step (section 5) reuses this path rather than a new deploy tool. |
| Infantry runner (RUNNER-PAIR-1, RR-2 `2b56a2de`) | `agenthq-standalone` `docs/wiki/runner-quickstart.md`: `docker run ... -e INFANTRY_MODE=runner -p 8790:8790 -v infantry-runner:/data` | The runner is already its own container with its own link (`wss` + per-runner bearer). Section 7 keeps it that way. |
| Infantry AI's own web client (VERIFY 81edda4a) | `agenthq-standalone` `superiorSoftLibrary/infantryWeb` | The Infantry app (not the OS) already runs in a browser against a headless daemon. Prior art for the pattern; different repo and product, nothing shared in code. |

Overlap verdict: below "moderately close". DETACH-1 is the only real overlap and it was never started; WEB-0 absorbs it.

## 1. How detached the UI is today

Short answer: **app pages are detached; the shell and its command layer are not.** Paths are under `crates/battalion-desktop/`
unless named.

### 1.1 The UI side

| Piece | Today | Browser needs |
|---|---|---|
| Shell -> host | `ui/src/os.ts`: one `Os` interface (`os.ts:121`), one implementation `hostOs` (`os.ts:358`) over a `Tauri` shim (`os.ts:320`, `window.__TAURI__` from `tauri.conf.json` `withGlobalTauri`). About 118 `call(...)` and 30 `event.listen("os://...")`. The shell receives `os` as a prop (`ui/src/main.tsx:7`, `<App os={hostOs} />`); about 28 modules import `./os`. `package.json` has no `@tauri-apps/*` dependency. | **A second `Os` implementation**, `webOs`, over a WebSocket (calls + events), chosen in `main.tsx` at run time. This is the seam; screens do not change. |
| Other Tauri users in the UI | `ui/src/login.ts:113-119` (3 invokes), `ui/src/window.tsx` + `ui/src/nativeWindow.ts:44-71` (pop-out windows), `ui/src/terminal.tsx` (terminal window), window drag/resize through `getCurrentWindow()` (`os.ts:332`) | login page over HTTP; pop-outs become in-page floats (or a browser tab later); terminal becomes an in-page panel |
| App pages | Already a pluggable transport: `packages/app-api/src/transport.ts` (`Transport {send, listen}`), `index.ts:39-49` picks `frameTransport` (postMessage to the shell), `remoteTransport` (`remote.ts`, HTTP `/v1/call` + SSE, files only, for the fs-service) or `localTransport` (dev). In the shell each app is an `<iframe>` (`AppFrames.tsx:28`, `FloatWindows.tsx:207`), and `ui/src/frames.ts:117` `answer()` routes frame messages to `os`. | Nothing new for app code: an app inside the browser shell keeps `frameTransport`; the shell's `answer()` forwards to `webOs` instead of Tauri |
| App origins | Desktop: one loopback page server per app, `http://127.0.0.1:<port>` (`src/serve.rs`, `ui-ports/<id>`). Android: `http://<id>.bos.localhost` (`src/host.rs:342-360`). | A server cannot give a port per app; it uses a host name per (user, app), the Android pattern extended with the user (1.4, 9.2) |
| Notifications, clipboard | OS notices already arrive as `os://os-notice` events drawn by the shell (`events.rs`, `frame_calls.rs`); no native toast. Clipboard: only the iframe `allow="clipboard-read; clipboard-write"` (`AppFrames.tsx:36`). | Nothing: both already work in a page |

### 1.2 The host side: what is tied to Tauri, Windows or WebView2

| Feature | Where | On the server |
|---|---|---|
| Command dispatch | `src/main.rs:173-324` `generate_handler!`: **150 commands** (140 `#[tauri::command]` in `commands.rs`, 10 in `sync_cmds.rs`); `commands.rs` has 153 `tauri::` references and 43 `.emit`. Pure logic already split out: `access.rs`, `frame_calls.rs`, `win_calls.rs`, `windows.rs` ("no Tauri"). `lib.rs:28-35` gates `commands` behind the `gui` feature. | Move the bodies behind `ShellApi` (1.3, WEB-1); emits become `Events` |
| WebView2 | `webview2.rs` (runtime fallback, `main.rs:53`), `native_tauri.rs:225` (`SetMemoryUsageTargetLevel`), `:324-336` (`K32GetProcessMemoryInfo`, used by `lowmem.rs`) | not used |
| Native windows | `os_window.rs:22-33` (`WebviewWindowBuilder`), `native_tauri.rs` (`win-<app>-<n>`), `terminal_win.rs`, login window. The window model (`windows.rs`, `win_calls.rs`) is Tauri-free | in-page windows; window model reused |
| File dialogs | `rfd` at `commands.rs:279,299,2787` | the shell's picker over Files + upload/download (WEB-6) |
| Open in default app | `open::that_detached` (`commands.rs:310`) | download instead |
| Tray | `front.rs`, `tray_apps.rs` | none |
| Single instance | `tauri-plugin-single-instance` (`main.rs:122`), `WM_COPYDATA` in `instance.rs` | `home_guard`/`os.lock` keeps one server per home |
| Session lock / Remote Desktop | `session_lock.rs:57,82` (`WTSRegisterSessionNotification`) | none; the BattalionOS `SessionLock` (login) still applies |
| Self-update / MSI | `auto_update.rs`, `os_updater.rs`, `osupdate.rs`, `update_helper.rs` (`msiexec.exe`), endpoints in `tauri.conf.json` | refused; the server updates by image tag (5) |
| Windows APIs in the host crate | `windows-sys` Storage_FileSystem, UI_Shell (recycle bin), ToolHelp, Console; `cfg(windows)` mostly in `battalion-host/src/process.rs` (10 blocks) and `job.rs` (4) | Linux branches needed in `process.rs`/`job.rs` (WEB-9); recycle already refuses off Windows |
| Portable already | keystore (`battalion-keystore`: Argon2id + XChaCha20, no DPAPI), terminal (`portable-pty`, ConPTY or openpty), `Fs`, `Dispatch`/`CapsServer` (`POST /v1/call`, `GET /v1/events?after=<seq>&waitMs=`, bearer per app, refuses any `Origin`), `HostBus`, `principal.rs`, `auth.rs` | used as is |

No headless binary, no WebSocket or HTTP framework (no axum/hyper server/warp/tungstenite; only `tiny_http`), no `sysinfo`.

### 1.3 The transport-neutral layer (what WEB-1 builds)

`battalion-host::shell::ShellApi`: `call(&ShellCtx { principal, label, transport }, cmd, args) -> Result<Value, ShellError>` and
`events() -> &Events`. It holds the bodies of the shell commands that need no window; `access::authorize_os` (USER-ROLES-0 3.2)
runs inside it, so both adapters get the same checks. Adapters: the Tauri command (one line each) and the gateway (2.2).
Window, dialog, tray, updater and WebView2 commands stay in `battalion-desktop` on an explicit desktop-only list.

### 1.4 App windows in a browser

App pages are served by the gateway at `http://<app>--<uid>.<host>` (on this PC `*.localhost`, which browsers resolve to
loopback with no DNS; the Android build already uses `<id>.bos.localhost`). Each (user, app) is its own origin, so browser
storage is never shared between people or apps, and the session cookie (host-only on `<host>`) never reaches an app page.
REMOTE-APPS-1: at that address the app's own program answers what is no file of its page, also for a paired computer's apps
(`web.linkAppHosts`, on by default; [remote-apps.md](remote-apps.md)).
Without a wildcard DNS record (droplet, until the owner adds one) the fallback `appOrigins: "sandbox"` serves them under
`<host>/apps/<uid>/<app>/` inside an iframe with `sandbox="allow-scripts allow-forms"` (an opaque origin, no storage); an app
whose manifest needs browser storage is then refused with a message, not run unsafely.

### 1.5 Reuse vs our own adapter

`tauri-invoke-http`, `tauri-awesome-rpc`, `tauri-plugin-dev-invoke` all expose `invoke` of a **running Tauri app**. The server
has no Tauri, so none fits; our adapter is the gateway over `ShellApi`. The wire format is not new: it mirrors the
`CapsServer` contract (`POST /v1/call` `{cmd,args}` -> `{ok:true,value}` / `{ok:false,code,error}`; events by `seq`). Note:
the fs-service answers `result` where `CapsServer` answers `value`; the gateway follows `CapsServer` (the OS bus) and leaves the
fs-service as built (out of scope).

## 2. The server-side OS

### 2.1 Options considered

| Option | What | Verdict |
|---|---|---|
| A. **`bos-server`**: a new binary crate linking `battalion-host`, with an HTTP + WebSocket gateway | Same core, no Tauri, Linux | **Chosen.** Smallest thing that runs "just the same": the core is already a library; only the shell commands need to leave `battalion-desktop` (1.3). |
| B. Expose Tauri's `invoke` over HTTP (`tauri-invoke-http`, `tauri-awesome-rpc`, `tauri-plugin-dev-invoke`) | Run the desktop app on the server, call it remotely | Rejected. Needs the Tauri runtime on the server (webkit2gtk, a display or Xvfb), one window per server, and it couples the browser to Tauri's IPC, the opposite of detaching. |
| C. Stream the desktop (VNC/RDP/WebRTC of a real window) | Pixels to the browser | Rejected. Expensive on a cheap droplet (the telemetry goal), one user per screen, no per-user principal. |

### 2.2 Process layout

```
container bos-os  (image bos-server:<version>)
 └─ bos-server                       one process, PID 1 under tini
     ├─ gateway        0.0.0.0:8080  HTTP: shell bundle, app pages, /v1/login, /v1/call, /v1/upload, /v1/files, /v1/health
     │                               WS:   /v1/ws  (calls + events, one Principal per connection)
     ├─ host core      battalion-host: ShellApi (1.3), Dispatch + Events, HostBus + modules (wasmtime), Users, Session table
     ├─ CapsServer     127.0.0.1:<random>  (app process parts only; never published)
     ├─ telemetry      sampler thread (section 6)
     └─ Supervisors    per (user, app) process parts, children of bos-server
          ├─ users/owner/run/<app>/...   e.g. an app's Linux process part
          └─ users/<uid>/run/<app>/...
```

- One process, not a gateway plus a core over IPC: one fewer hop and one fewer thing to keep alive. The split stays possible
  because the gateway only talks to `ShellApi`, `Dispatch` and `Events` (the contracts), never to internals.
- `instance.rs` / `home_guard.rs` keep "one OS per home": one `bos-server` per volume.
- Port `8080` inside the container is a setting (`web.listen`, default `127.0.0.1:8080`; the image sets `0.0.0.0:8080`), never
  18990/8787/8797/8798.

### 2.3 Home layout

The volume is `BATTALION_HOME=/data`, laid out exactly as USER-ROLES-0 section 2.1: system rows at the root (`installed.json`,
`apps/`, `modules/`, `etc/users.json`, `keys/`, `logs/`, `state/`), person rows under `users/<uid>/` (`data/`, `vault/`, `Files/`,
`run/`, `sync/`, `state/windows/`). New rows, all system:

| Path | What |
|---|---|
| `etc/web.json` | not a new file: the `web.*` and `telemetry.*` sections live in `os.json` like every other section |
| `state/web-sessions.json` | hashed session ids (never the raw id), uid, created, last seen, client IP hash; survives a restart (`web.sessionsPersist`, default on) |
| `telemetry/` | samples and rollups (section 6) |
| `run/setup-token` | the one-time first-run token (3.5); deleted when used |

The owner's Files root on a server is `users/owner/Files` (a migrated home) or `<home>/BattalionOS` (unmigrated); a server home
starts migrated (`etc/users.json` written at first run), so every person, the owner included, is under `users/`.

### 2.4 What works headless, what is desktop-only

The detailed list is in section 1; the classes:

- **Works the same** (pure `battalion-host`): Armory installs and updates of apps (packages are system-wide), modules, Files
  (`Fs` already runs on Linux: `final_path` reads `/proc/self/fd`), collections and sync, keystore (argon2id unlock), schedule,
  `net.` grants, users and roles, approvals and notices, app actions, personal apps (`bos-app --home /data`).
- **Works with a browser stand-in**: app windows (iframes in the page, 1.4), file pickers (the shell's own picker over Files),
  open/save of a local file (upload/download routes), notifications (in-page notices; Web Notifications later), clipboard
  (the browser's async clipboard API, user gesture only).
- **Refused on the server, listed by a capability query** (`os_platform` answers `{platform:"server", features:[...]}` so the
  shell hides what it cannot do; no device if-statements in screens): the OS self-update (`osupdate`, MSI; the server updates
  by image tag, section 5), Windows recycle bin (`recycle()` already refuses off Windows), WebView2 profiles, Windows session
  lock, tray, Open With native apps, PC link / phone pairing to this machine (later, owner question 6), local developer repos,
  remote desktop. `terminal.` on a server is a shell on the server: refused unless the person holds `os.terminal` (new right,
  owner only by default).
- **App process parts**: a package's process part runs only if the package carries a `linux-x64` build (`bos-pack` already
  knows platform names, BOS-PACK-PLATFORMS-1 `f46a9a1`). An app without one opens page-only and the shell says "this app's
  background part is not available on this server". Page-only apps (Calendar, Files, Blog pages) work.
- **The apps' linux-x86_64 packages** (WEB-APPS-1): every core app is page-only, so its linux package is the same zip as
  the Windows one; what was missing was the package itself (the apps' `scripts/package.mjs` and `scripts/local-os-repo.ps1`
  packed Windows only). Now the apps' packers default to `windows-x86_64,android-aarch64,linux-x86_64` (as the template and
  `bos-pack` do), `local-os-repo.ps1` adds `linux-x86_64` for every app with a page, and
  `packaging/server/build-linux-apps.sh <out>` builds each app of `packaging/server/linux-apps.json` in a node container
  from its commit (`git archive`, the checkout is only read), packs `linux-x86_64`, checks each signature and writes a
  `file:` `catalog.json` for a test server (`armory.sources: ["file:///apps/catalog.json"]`, the out folder mounted at
  `/apps`). The key comes from `BOS_APP_SIGNING_KEY` only; without it, a throwaway key (local test only).
  Three server gaps that kept the apps from opening were closed with it: the gateway answers `os_open_app_window` (the
  desktop's command raises its native window; in a browser it checks the app and says `os://app-open` to the caller's
  shell, `battalion-server/src/apps.rs` `open`); `bos-server --bundled <dir>` installs the image's carried apps at every
  start and the server trusts the OS publisher key of `tauri.conf.json` (before, the bundled Armory was never installed and
  could not hold `armory.manage`); and the shell no longer calls the Armory app broken when an OS update call ends with the
  coded `[not_available]` of a host without an updater (`osUpdateSafe.ts`).

## 3. Auth for the browser

### 3.1 Rules (from USER-ROLES-0, now concrete)

1. Every gateway connection is `Transport::Remote`, including `localhost` through Docker's port forward (the container sees the
   bridge address, not loopback). So the Docker test exercises the real sign-in path.
2. `auto` is never accepted on `Remote` (already in `principal.rs`). `os_login_guest` stays local-only.
3. `bos-server` refuses to start with `web.listen` on a non-loopback address while `login.enabled` is off. The image turns
   login on at first run (3.5), so this never trips in the normal path.
4. One `Principal` per WebSocket connection, resolved at the upgrade from the session cookie and re-checked on every call
   (a suspended or removed user's sockets are closed by `usermgmt` through the session table).

### 3.2 Providers

- **Now:** the shipped `password` provider (`auth.rs`), unchanged. `login.minPasswordChars` (default 8) applies.
- **Next (owner default 6):** `superiorsoft`, another `AuthProvider` + `Credential` kind: an OIDC authorization-code flow
  against the SuperiorSoft account service (WS-CORE-1, private `webservices` repo), mapping account id -> `UserId`, plan -> role.
  The provider is a module or a closed-source plugin, never OS core. The gateway needs only two generic routes for any
  redirect-based provider: `GET /v1/auth/<provider>/start` and `GET /v1/auth/<provider>/callback`, dispatched by provider id.
  WEB-3 builds the routes with the `password` provider only; nothing in them names SuperiorSoft.

### 3.3 Sessions, cookies, CSRF

| Concern | Decision |
|---|---|
| Session id | 256-bit random, sent once as cookie `bos_sid`; stored hashed (SHA-256) in `state/web-sessions.json` |
| Cookie | `HttpOnly; SameSite=Strict; Path=/`, **no `Domain`** (host-only, so app subdomains in 1.4 never receive it); `Secure` unless the host is `localhost` (`web.cookieSecure`: `auto`) |
| Lifetime | idle `web.sessionIdleMs` (default 12 h), absolute `web.sessionMaxMs` (default 7 d); sign-out deletes the row and closes that session's sockets |
| CSRF on POST | `SameSite=Strict` + an `Origin` check against `web.publicOrigins` (default: the origin the first-run setup was completed on) + a per-session `X-BOS-CSRF` header (token returned by `/v1/login`, kept in memory by the shell) |
| WebSocket hijack (CSWSH) | upgrade refused unless `Origin` is in `web.publicOrigins`; the cookie alone is never enough |
| Login abuse | `web.loginMaxPerMin` (default 5) per (client IP, uid), exponential back-off, one log line per refusal; no user enumeration (same answer and timing for unknown user and wrong password: argon2 runs on a dummy hash) |
| Locked session | the existing `SessionLock`: a locked session's calls answer `[locked]`, the shell shows the login page over the desktop |
| App pages | never hold the session: an app frame talks to the shell by `postMessage` (as today: app-api `frameTransport`, shell `frames.ts`), the shell relays over its socket with the app's identity attached by the shell, never by the page |

### 3.4 TLS termination

`bos-server` speaks plain HTTP and never terminates TLS: a proxy in front does (Caddy, already the Services edge, T6 in
`docs/security/crypto-inventory.md`; ACME certificates, HTTP->HTTPS). The gateway trusts `X-Forwarded-For` / `-Proto` only from
`web.trustedProxies` (default empty = trust nothing, use the socket address) and from the addresses in the file
`web.trustedProxiesFile` (or `BOS_TRUSTED_PROXIES_FILE`), one a line, read again at each request: a front in a container changes its
address. Both take exact addresses only, never a range. On this PC (section 4) there is no proxy and no
TLS: `http://localhost:<port>` is a secure context in browsers, which is enough for the test.

### 3.5 First run with nobody to type a password

"Keep the defaults" and "never `auto` on Remote" meet here. SETUP-2: there is no setup token and no setup link. On a fresh
volume `bos-server` migrates the home layout, turns login on, and marks the setup as waiting (`run/setup-waiting`, no secret in
it). On every start until the account exists the log says `first run: open http://<host>:<port>/ to create your account` (the
address is `BOS_PUBLIC_URL` when set, else the listen address). Opening the server shows ONE screen, "Create your account": a
user name of the person's choice, a password and its confirmation, nothing else. Submitting (`POST /v1/setup` `{user,
password}`) gives the OS owner that sign-in name and the password (the `password` provider), records the visiting origin as the
first entry of `web.publicOrigins`, and signs the person straight in. The first account made owns the server: `/v1/setup` is
accepted only while the owner has no sign-in method, so every later call is refused. Later sign-ins use exactly that name
(compared without case); the internal id `owner` is never shown or asked for, and is not a way in once a name is chosen
(`users.json` `login`). A home set up before SETUP-1 has no `login`, so its owner still signs in as `owner`.

**A server other people can reach gets its account at deploy, never from the create screen.** Whoever opens a waiting server
first owns it, so a server reachable from the internet (or any shared network) must not start without an account. The deploy
(the desktop client / Services deploy, or `docker run`) passes the owner's name and password:
`BOS_OWNER_USER=<name>` and `BOS_OWNER_PASSWORD_FILE=/run/secrets/owner` (a Docker secret file: its first line is the password,
read once, never logged). The account then exists before the server listens, and the create screen never appears.
`BOS_OWNER_PASSWORD_FILE` alone sets the password of the internal `owner` (who then signs in as `owner`). No default password
exists.

## 4. Docker

**Docker on this PC (checked 2026-12-11, nothing installed or started):** Docker Desktop is installed
(`C:\Program Files\Docker\Docker\resources\bin\docker.exe`, client 29.1.3, contexts `default` and `desktop-linux`), the engine
was **not running** at the check (`dockerDesktopLinuxEngine` pipe missing), WSL distros `Ubuntu-20.04` and `docker-desktop`
stopped. The implementing tickets start Docker Desktop when they need it (allowed for agents) and never touch other
containers or volumes.

### 4.1 Image

`packaging/server/Dockerfile`, multi-stage, built from the repo root:

1. `node:<lts>-slim`: `pnpm install --frozen-lockfile` and `vite build` of `crates/battalion-desktop/ui` (the web entry, 1.4).
2. `rust:<pinned>-bookworm`: `cargo build --release -p battalion-server` (wasmtime and aws-lc-rs need a C toolchain; bookworm is
   simpler than musl here, unlike the fs-service's scratch image).
3. `debian:bookworm-slim` + `tini` + `ca-certificates`: `/usr/local/bin/bos-server`, `/usr/local/bin/bos-app`,
   `/usr/share/bos/ui` (the bundle), the bundled apps and modules of `packaging/bundled-apps.json` / `first-run.json` fetched at
   build time with their signatures checked (the same chain as the MSI). Runs as a non-root user `bos` (uid 10001).

Tag `bos-server:<os version>` (immutable) plus `:dev` for local builds. `HEALTHCHECK` = `GET /v1/health` (answers
`{ok, version, uptimeMs}`, no auth, no data).

### 4.2 Volumes and ports

| Item | Value |
|---|---|
| Home | named volume `bos-web-home` -> `/data` (`BATTALION_HOME`) |
| Port | container `8080` -> host `127.0.0.1:18080` for the local test (`-p 127.0.0.1:18080:8080`: bound to loopback on the PC, still `Remote` inside); never 18990/8787/8797/8798 |
| Limits for the cheap-droplet rehearsal | `--memory 1g --cpus 1` (a $6 droplet), and a second run at `--memory 512m` |

### 4.3 Run and test on this PC

```
docker build -f packaging/server/Dockerfile -t bos-server:dev .
docker run -d --name bos-web-test -p 127.0.0.1:18080:8080 -v bos-web-home:/data --memory 1g --cpus 1 bos-server:dev
# open http://localhost:18080/, create your account, use the OS (no link, no token)
```

The image starts `bos-server --first-run` (WEB-FIX-10): on a fresh volume the owner has no password, so the server waits for
it with login on and logs `bos-server: first run: open http://localhost:8080/ to create your account` (with `-p <port>:8080`
the printed port is the container's; `-e BOS_PUBLIC_URL=http://localhost:<port>` prints the host's). After the setup, and on
every later start of the same volume, it starts normally and prints no first-run line. For a server others can reach, pass the
account at deploy instead (3.5): `-e BOS_OWNER_USER=<name> -e BOS_OWNER_PASSWORD_FILE=/run/secrets/owner` with the secret
mounted.

`packaging/server/check.sh` (the `tools/fs-service/check.sh` pattern) runs build, start, health, sign-in, one shell call over
the socket, one app call, the owner's upload and download (byte-equal), stop, and the plain `docker run` above on a fresh
volume (no link or token in the log, the setup with a chosen user name signs in, a second setup refused, sign out, sign in by
that name, `owner` refused, a restart with no first-run line, then a `BOS_OWNER_USER` deploy with no create screen;
`CHECK_FIRST_RUN_ONLY=1` runs only that part); container names `bos-web-*` (or `BOS_CHECK_NAME`), its
own volumes, removed at the end. The E2E (WEB-10) drives a real
browser with Playwright.

**Load run (WEB-FIX-11).** The default image has no load driver. `docker build -f packaging/server/Dockerfile --target load
-t bos-server:load .` builds the same image plus `bos-server load` (feature `load`): a test image, never shipped or tagged
with a version. `CHECK_LOAD=1 packaging/server/check.sh` builds it as `<tag>-load`, starts it like the shipped image
(`--memory`/`--cpus` of the check, HEALTHCHECK on), runs `docker exec <c> bos-server load --users $BOS_CHECK_LOAD_USERS
--duration $BOS_CHECK_LOAD_DURATION` inside it (the driver's own test home and gateway, in the same cgroup as the server),
and times `GET /v1/health` of the server once a second for the whole run. It reports the probes' p50/p95/max and checks that
every probe answered 200, the HEALTHCHECK is still healthy with a failing streak of 0, and the container was not OOM-killed.
Example: `CHECK_LOAD=1 BOS_CHECK_LOAD_DURATION=10m BOS_CHECK_MEMORY=1g BOS_CHECK_CPUS=1 packaging/server/check.sh`.

### 4.4 Testing a change (DEV-LOOP-1)

Never rebuild the whole image to test one change. ONE long-lived test server, container `devloop-bos` at
`http://127.0.0.1:8820` (volume `devloop-bos-data`), already holds the OS, the shell UI and the six apps. A ticket builds ONLY
the piece it changed, from its own checkout, and swaps that piece in with `packaging/server/devloop.sh`:

| Changed | Command | What happens | Measured (DEV-LOOP-1) |
|---|---|---|---|
| (once) | `devloop.sh up` | starts `devloop-bos` from the dev image (`DEVLOOP_IMAGE`, default `setup1-bos-server:dev`) and the cached app packages (`.qa-build/linux-apps-cache`); a no-op while it runs | 2s |
| shell UI | `devloop.sh ui` | `vite build --mode web` of this checkout, copied into the bind-mounted web root; reload the page | 18s first, 3s after |
| bos-server (Rust core) | `devloop.sh core` | the sources go to a cached builder container (`devloop-bos-builder`, cargo registry and target in volumes), `cargo build --release -p battalion-server --features wasm` for linux, the binary is swapped and only the process restarts (the container, its volume and the signed-in apps stay) | 230s the first time (cold cache), 2-3s build + 5s swap after |
| an OS module | `devloop.sh module <id>` | builds `modules/<id>` (wasm32), signs it with the dev key, drops it into `<home>/modules/<id>/<next version>/`; the running OS swaps it in live (`modules.watchMs`), no restart | 1-7s build + 1-2s swap |
| an app | `devloop.sh app <file.bosapp>` | installs that package through the Armory (`os_install_from_folder` from the owner's Files), live; apps are never rebuilt here, only when the ticket changes the app's own repo | 4s |

`devloop.sh status` shows what serves (binary, health, module versions); `devloop.sh down` removes the containers and keeps the
volumes. Sign in as `owner` with the password in `.qa-build/devloop/run/owner-password` (random, written once, never printed);
`packaging/server/devloop-call.mjs <url> <password file> <cmd> [args]` makes one shell call as the owner. Run `core` once before
the first `module`: the image's binary loads no module file. A build with feature `wasm` (dev only, never the shipped image)
trusts the OS publisher key compiled into it for modules, which in a dev build is the dev key; the shipped server still loads no
module file. A module that declares permissions also needs `modules.grant` before it serves (section 14.3 of os-modules.md).

What can be swapped without a core build today: the shell UI (files), the five module slots `notices.`, `openwith.`,
`schedule.`, `sync.`, `pcnotices.` (each has a wasm build under `modules/` and a compiled-in version), and apps. The `catalog.`
and `pcqueue.` slots are swap points with no wasm build yet: a change there is a `core`. Everything else (the bus, the loader, trust,
the updater, the file and network gates, the Armory install engine, processes, the gateway) is the core: `devloop.sh core`.

## 5. Droplet

### 5.1 Deploy steps are data

The steps never change per host; the host does. A deploy target is one record (in the Services app's server list when that
path is taken, else `deploy/targets/<name>.json` in the owner's home, never in the repo):

```json
{
  "name": "owner-droplet",
  "host": "<ip or name>", "sshUser": "<user>", "sshPort": 22, "sshKeyRef": "keystore:<ref>",
  "image": "ghcr.io/superiorsoft-llc/bos-server", "tag": "<os version>", "previousTag": null,
  "container": "bos-os", "volume": "bos-home", "publicHost": "<os.example.com>",
  "tls": "acme", "acmeEmailRef": "keystore:<ref>",
  "limits": { "memory": "1g", "cpus": "1" },
  "appOrigins": "subdomain"
}
```

Steps (each idempotent, each a call over `battalion-ssh`, the same path SIM-SERVER-3 and CM-B4 proved on a simulated server):
1. check: SSH reachable, Docker present (install only with the owner's yes, as CM-B4 does), free disk >= `BOS_MIN_FREE_GB`.
2. back up: `tar` of the volume to `/var/backups/bos/<ts>.tar.zst` (kept `deploy.keepBackups`, default 3).
3. pull `image:tag`; run it with the volume, limits, `127.0.0.1:8080` only.
4. edge: the Caddy site `publicHost` -> `127.0.0.1:8080` (WebSocket passes through Caddy by default), ACME.
5. verify: `GET https://<publicHost>/v1/health` answers the new version; then `previousTag = old tag` is written back.

Stack-agnostic: nothing in the steps names Kotlin, Rust or the droplet vendor; "droplet" is just an SSH host.

### 5.2 What the owner must supply

- The droplet's address and an SSH key for it (already in the keystore if the Services app manages it).
- A DNS `A` record for `publicHost`; for per-app origins (1.4) also a wildcard `*.<publicHost>` record and a DNS API token for
  the wildcard certificate (DNS-01). Without them `appOrigins` falls back to `sandbox` (1.4).
- An email for ACME (optional with Caddy).
- Ports 80 and 443 open on the droplet firewall.
- The owner's user name and password: the deploy passes them as `BOS_OWNER_USER` and `BOS_OWNER_PASSWORD_FILE` (3.5), so a
  public server never shows the create screen.

### 5.3 Rollback

Images are immutable by tag and the home is backed up before every deploy. Rollback = run `previousTag` on the same volume;
if the new version migrated the home (forward-only, like UR-2), restore the step-2 backup first. A home records the highest
version that wrote it (`state/home-version`), and an older image refuses a newer home with a clear message instead of
corrupting it.

## 6. Telemetry

Purpose: learn how far a cheap droplet goes (owner: "how far we can push our services").

### 6.1 What is measured

| Group | Measures | Source |
|---|---|---|
| Host | CPU % (total, steal), load 1/5/15, RAM used/available, swap, disk used/free of `/data`, disk read/write bytes, network in/out bytes | `sysinfo` crate; on Linux also the container's cgroup limits (`/sys/fs/cgroup/memory.max`, `cpu.max`) so numbers read against the limit, not the droplet |
| Per process | `bos-server` and each app process part, keyed `(user, app)`: CPU %, RSS, threads, open files, restarts | `sysinfo` by PID from `Supervisors` |
| Per call | each shell command and capability prefix: count, errors by code, latency p50/p95/p99 | timers in the gateway and `Dispatch::call` |
| Per request | HTTP route (static, `/v1/call`, upload, download): count, bytes, latency; WebSocket: open connections, messages/s | gateway |
| People | signed-in sessions, active users (last 5 min) | session table (counts only) |
| Modules | wasm fuel used, time per call | `HostBus` |

### 6.2 Where it is stored

- A sampler thread every `telemetry.sampleMs` (default 10000) adds to an in-memory minute bucket; one line per minute is
  appended to `telemetry/<yyyy-mm-dd>.jsonl` (histograms as fixed buckets, not raw samples).
- Retention `telemetry.retainDays` (default 14) and a size cap `telemetry.maxMb` (default 50); the oldest day goes first.
- Cost: one thread, one small write a minute. The cheapest choice is the default (`LimitsGuard` spirit: every number is a
  named setting).

### 6.3 Owner-visible view

- `telemetry.*` capability (`telemetry.now`, `telemetry.range {from,to,group}`), right `os.telemetry.read` (owner and admin).
- A "System" view in Settings (or a small bundled app, owner question 4) with the charts: CPU and RAM against the limit,
  per-app cost table, call latency, users. The same view works on the desktop (the sampler runs there too, off by default).
- `GET /v1/metrics` (Prometheus text) for an external scraper: off (`telemetry.prometheus`, default off), admin session or a
  bearer from the keystore.
- A load driver for the "how far" question: `bos-server load --users N --duration 10m` (a test tool in the same binary,
  dev-only feature) signs in N test users against a test home and replays a call mix; the report is the telemetry of that run.

### 6.4 Privacy defaults

On by default on the server, off on the desktop. Stored only in the home; never sent anywhere (no phone-home, no vendor). No
request bodies, no file names or paths, no call arguments, no IP addresses (a salted hash for rate limits only). Per-user
numbers are visible only to holders of `os.telemetry.read`. `telemetry.enabled=false` stops the sampler and deletes nothing;
"Clear telemetry" deletes the folder.

## 7. Runner vs OS

- **Default layout: separate.** The OS container (`bos-os`) and the Infantry runner container (`infantry-runner`, port 8790,
  its own volume) never share a container or an image. On the droplet the default is **the OS only**; agents run on the owner's
  PC or on another box. The owner's reason holds: an agent harness (Claude Code, opencode, builds) is bursty in CPU and RAM and
  would starve a production site.
- **The only link** is the existing runner link: the Infantry orchestrator pairs with a runner by endpoint + bearer
  (RUNNER-PAIR-1). The OS does not import runner code and the runner does not import OS code. If the Infantry AI app runs as an
  app inside the OS, it reaches runners over that same link like any other client.
- **Co-locating later (opt-in):** a second container on the same droplet, `infantry-runner`, with hard cgroup limits
  (`--cpus 0.5 --memory 768m`, data in the target record like 5.1) so it cannot take the site's share. The OS's telemetry sees
  host-level pressure (CPU steal, available RAM) and its own processes; the runner's own numbers stay the runner's.
- **Why not "the OS is a runner"**: it would put agent CLIs, their credentials and their child processes inside the OS's
  process tree and home, mixing the site's trust boundary with the agents'. Decoupled now is cheap; untangling later is not.

## 8. Ticket breakdown

Order: WEB-1 -> WEB-2 -> WEB-3 -> (WEB-4, WEB-5, WEB-6, WEB-7, WEB-9 in parallel lanes) -> WEB-8 -> WEB-10 -> WEB-11 (owner gate).
Every ticket: one Gradle/cargo build at a time, test ports 0, never 18990/8787/8797/8798, no D:.

**WEB-1 ShellApi: the shell's commands leave Tauri.**
Goal: every `os_*` command that does not need a window runs through one transport-neutral table in `battalion-host`.
Steps: add `battalion-host::shell` with `ShellApi::call(&ShellCtx { principal, label, transport }, cmd, args) -> Result<Value,
ShellError>` and `ShellApi::events()`; move the bodies of the neutral commands from `battalion-desktop/src/commands.rs` behind it
(no behaviour change); each Tauri command becomes a one-line adapter; desktop-only commands go on an explicit list with the
reason (1.2). Done when: the desktop builds and behaves as before; a guard test fails if a Tauri command is neither in the table
nor on the desktop-only list. Tests: the new guard; existing `battalion-desktop` and `battalion-host` tests of the moved
commands (`access`, `fs`, users/login tests); `cargo check -p battalion-desktop`.

**WEB-2 `bos-server` and the gateway.**
Goal: the core runs on Linux with no Tauri, serving HTTP and one WebSocket.
Steps: new crate `crates/battalion-server` (binary `bos-server`); start the host core (Paths, Supervisors, CapsServer, HostBus,
modules) as the desktop does, minus windows; gateway with static files, `/v1/health`, `/v1/call`, `/v1/ws` (frames `{id,cmd,args}`
-> `{id,ok,value}` / `{id,ok:false,code,error}`; events `{event,seq,payload}`, resume with `since` from `Events`); refuse a non-loopback
`web.listen` with login off; `web.*` settings named. Done when: on Linux (WSL or the container), with a loopback-only login-off start (sign-in is
WEB-3), a client calls `os_fs_list` over the socket and receives a pushed event. Tests: new HTTP/WS
integration tests on port 0 (call, error code mapping, event resume, refusal of non-loopback with login off); `LimitsGuard`-style
check on new numbers.

**WEB-3 Web sign-in.**
Goal: browsers sign in as a `Principal` on `Transport::Remote`.
Steps: `/v1/login`, `/v1/logout`, `/v1/session`; session table (3.3), cookie, CSRF header, `Origin` checks on POST and upgrade,
rate limit, no enumeration; first-run setup token and `BOS_OWNER_PASSWORD_FILE` (3.5); provider routes generic by id (3.2);
user removal/suspension closes sockets. Done when: a wrong origin, a missing CSRF header, `auto` and a guest sign-in on
Remote are all refused; the owner signs in with the token-set password. Tests: new auth tests (each refusal, lifetime, lock,
rate limit, timing-equal unknown user); existing `auth.rs` / `principal.rs` tests.

**WEB-4 The shell in a browser.**
Goal: the same React shell runs on Tauri or WebSocket, picked at run time.
Steps: a second implementation of the existing `Os` interface (`ui/src/os.ts:121`), `webOs`, over the WebSocket (calls,
events, reconnect with resume by `seq`), picked in `main.tsx` when `window.__TAURI__` is absent; the other direct Tauri uses
(`login.ts`, `window.tsx`/`nativeWindow.ts`, `terminal.tsx`, `getCurrentWindow()`) move behind `Os` (1.1); a web build in
`vite.config.ts`; `login.html` works over HTTP (sign-in, setup token); screens ask `os_platform` and hide refused features. Done when:
the shell loads from `bos-server`, signs in, shows the desktop and the Armory list. Tests: vitest for `webOs` (a mocked socket:
call, error code, event, reconnect), a guard that no file except `os.ts` touches `__TAURI__`; the existing shell vitest suite of touched files.

**WEB-5 App windows in a browser.**
Goal: apps open inside the page with per-(user, app) storage isolation.
Steps: app windows are already iframes in the shell (`AppFrames.tsx`, `FloatWindows.tsx`); pop-outs (`nativeWindow.ts`) become
in-page floats on `server`; the gateway serves app pages on `<app>--<uid>.<host>` (`appOrigins: subdomain`; `*.localhost` needs no DNS on this PC) or, without wildcard DNS,
`sandbox` (an opaque-origin iframe, no storage; apps that declare storage are refused with a message); app-api keeps
`frameTransport`; the shell's `frames.ts` `answer()` relays to `webOs` and attaches the app id. Done when: Calendar opens, creates an
event, and the event pushed from the core appears; two users' Calendar storage is separate. Tests: gateway origin routing
tests (wrong user/app host refused, cookie never sent to app hosts), frame relay vitest, existing `frames.ts` tests.
As built: `crates/battalion-server/src/apps.rs` answers `os_app_page` (only the gateway knows the host the browser used) and
serves app hosts and `/apps/<uid>/<app>/` with the desktop's page-file rules, now shared in `battalion_host::pagefiles`. The
setting is `web.appOrigins` (`auto`: subdomain on a loopback name, else sandbox). A page that keeps browser data says so with
the manifest's `ui.storage`. A person who may not see an app (UR-5B private install) gets no host for it. On `server`, `webOs`
has no pop-out and no `shellWin*` calls (the window manager is still in `battalion-desktop`), so every app view is drawn in the
page's app area. Draggable floats for `windowed` apps on the server need the window manager moved to `battalion-host` (a later
ticket).

**WEB-6 Files in a browser.**
Goal: open, save, upload and download without native dialogs.
Steps (UNIFY-5: both routes also take `root=<id>`, a remote `fs.roots` entry, moved in chunks through its `os_fs_*` calls): `POST /v1/upload` (streamed into the person's Files, `fs.maxUploadMb` setting), `GET /v1/files/<path>` (download,
`Content-Disposition`), the shell's picker (the existing `PickSheet` over Files) replaces OS file dialogs on `server`;
FS-REMOTE roots keep working. Done when: a file uploaded in the browser shows in Files and downloads byte-equal. Tests: route
tests (path escape refusals reuse the `fs` cases, size limit), picker vitest.

**WEB-7 Telemetry.**
Goal: section 6.
Steps: sampler, minute rollups, retention and cap, `telemetry.*` capability and right, the System view, Prometheus off by
default, `bos-server load`. Done when: a 10-minute load run in the container shows CPU/RAM against the cgroup limit, per-app
cost and call latency in the view. Tests: rollup and retention unit tests, capability permission tests, a no-PII test (no path,
argument or IP in a written line).

*Built (WEB-7).* `battalion-host/src/telemetry/` is the one sampler (`Telemetry::of(paths)`, the thread, minute rollups, retention, `range`, `clear`, Prometheus text); `probe.rs` reads `/proc` and the cgroup files on Linux (other systems answer no host numbers; calls, routes and people still count). The shell times every command by name (`ShellApi::call`) and the gateway every request by route class (`gateway.rs`, never a path). Rights: `os.telemetry.read` (owner, admin) reads; `os.settings` switches and clears (`os_telemetry_get/range/set/clear`, capability `telemetry.now/range` for the shell's own caller). Settings > System is `SystemSettings.tsx`. `bos-server load --users N --duration 10m` needs a build with `--features load`. `GET /v1/metrics` answers a signed-in person with `os.telemetry.read`; the keystore bearer is not built yet. A desktop and a server start the same sampler: `start(false)` / `start(true)`.

**WEB-8 The Docker image.**
Goal: section 4.
Steps: `packaging/server/Dockerfile`, `.dockerignore`, `check.sh`, health check, non-root user, signature-checked bundled apps,
`state/home-version` guard. Done when: `check.sh` passes on this PC under Docker Desktop with `--memory 1g --cpus 1`. Tests:
`check.sh` only (scoped); the fs-service `check.sh` is not run.

**WEB-9 Linux process parts.**
Goal: apps with a background part run on the server.
Steps: the supervisor picks the package's `linux-x64` process part; a clear "not available on this server" state for apps
without one; Windows-only `cfg` paths in the supervisor and `appenv` get their Linux branch. Done when: the demo app
(`fixtures/demo-app`) runs its process part in the container and calls the OS through `CapsServer`. Tests: supervisor tests,
demo-app test.

**WEB-10 QA: end to end in Docker (one ticket).**
Goal: prove the browser version works, in a real browser (Playwright), against the container from WEB-8.
Checks: fresh volume -> setup token -> owner password; sign out/in; `auto` and guest refused; open Calendar, create an event, see
it pushed live; upload and download a file; a second user cannot see the owner's apps' data or Files; restart the container,
the session and data survive; telemetry view shows the run; 512 MB run recorded. Report: each check PASS/FAIL with
screenshots shown via `infantry_chat_image`. No code changes; bugs found become bug tickets.

**WEB-11 Droplet (gated on the owner's go and the items in 5.2).**
Goal: the same image on the owner's droplet.
Steps: the target record (5.1), deploy via the Services server path, Caddy TLS, verify, a rollback drill to `previousTag`, a
24-hour telemetry baseline at idle and one `load` run, a short report "how far it goes" (users and apps per droplet size).
Done when: `https://<publicHost>` signs the owner in and the rollback drill passes.

## 9. Decisions expensive to reverse

1. **The `/v1` wire contract** (`{cmd,args}` calls, `{ok,value}` / `{ok:false,code,error}`, events by `seq`). App process
   parts (`CapsServer`), the browser and later the phone share it; changing it means changing every client at once. Mirrored
   from `CapsServer` so the OS has one contract, not two.
2. **App origins `<app>--<uid>.<host>`.** A browser's storage is keyed by origin: changing the scheme later orphans every
   user's in-browser app data. Chosen because it is the only scheme that isolates users and apps without per-app ports.
3. **The shell commands' home in `battalion-host`** (WEB-1). Once the browser depends on `ShellApi`, putting commands back in
   the Tauri crate is a regression for both clients. Cheap to do now, while there is one client.
4. **TLS outside the process.** Keeps the server small; moving TLS in later is possible but adds certificate management to core.
5. **Runner never inside the OS.** Merging later is easy; splitting a merged one is not.

Cheap to reverse (not listed above): the base image, the telemetry file format, session lifetimes, the sampler interval.

## 10. Owner questions (the default in brackets; work proceeds on it)

1. The droplet deploy: through the Services app's server management (CM-B4 path) or a separate small deploy script? [Services
   app path, if its catalog can run a given image; else a script that reads the same target record]
2. Per-app origins on the droplet need a wildcard DNS record and a DNS API token. Supply them, or start with `sandbox` (apps
   that need browser storage refused)? [start with `subdomain` locally (`*.localhost`), `sandbox` on the droplet until the
   wildcard is set]
3. Session length in the browser? [12 h idle, 7 days maximum]
4. Telemetry view: a Settings section or a small bundled "System" app? [Settings section]
5. Telemetry on the desktop too? [sampler available, off by default on the desktop, on for the server]
6. Phone pairing and PC link against the server OS? [not now; desktop only]
7. A shell (`terminal.`) on the server for the owner? [refused unless `os.terminal`, which only the owner holds, and off until
   the owner turns it on]
8. Droplet size for the first telemetry baseline? [the owner's existing droplet as is; the container limited to 1 GB / 1 CPU]
9. Close DETACH-1 (4b0e880a) as covered by this design? [yes]
