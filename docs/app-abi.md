# App ABI v1

An app is a library, not a program. This page is the whole contract between the OS's worker and the library.
The Rust form is `battalion_app_api::abi` (MPL-2.0); a library in any language that exports these C symbols works.

This `process` part is the OS's one generic sidecar capability (SVC-APP-1). The OS core is abstract and every tool is an
app, so an app that needs native code (an engine, Docker, SSH) ships it here, inside its own signed package. The OS links
none of it. The page reaches its sidecar at the url from `os_app_status`; the OS adds that url to the page's
`connect-src`, and the sidecar lets in only `uiOrigin`. The Services app and its engine (`services_engine.dll`,
[battalionos-services](https://github.com/SuperiorSoft-LLC/battalionos-services)) are the worked example.

```c
uint32_t battalion_abi_version(void);                 /* returns 1 */
int32_t  battalion_app_run(const char *context_json); /* blocks until the app ends; returns a code */
void     battalion_app_stop(void);                    /* asks run to return; called from another thread */
```

- **Package.** `app.json` -> `process.<target>.library` (`windows-x86_64` `.dll`, `macos-aarch64` `.dylib`, `linux-x86_64` `.so`),
  with the same `args`, `env`, `readyTimeoutMs`, `stopTimeoutMs` as before and optional `envScrub` (prefixes of the
  OS's own environment the app must not inherit; `BATTALION_*` is always removed). `exec` is refused with
  "process.<target>.exec is not allowed: an app ships a library ...".
- **Start.** The OS starts its own program as the app's worker (`<os> --bos-app-worker <library>`) as its child, puts it in
  its job, then hands it a handshake and the context on stdin. A worker started by hand has no handshake and refuses to run
  (exit code 2). The worker loads the library, checks `battalion_abi_version`, and calls `battalion_app_run` on a new
  thread (the app's own).
- **Context** (`run`'s argument, one JSON object, valid during the call): `contract`, `abi`, `appId`, `appVersion`,
  `appDir`, `stateDir`, `readyFile`, `tokenFile`, `args`, and `uiOrigin` (only for an app whose manifest has a `ui`: the origin of the app's page, `http://127.0.0.1:<port>`, the same value as `BATTALION_UI_ORIGIN`; the port is kept between runs and the app lets only this origin reach its socket). The contract environment (`BATTALION_*`) is also set in the worker.
- **Ready and health** are as in contract v1: write `readyFile` (loopback `url`), answer `GET health`.
- **Stop.** The OS closes the worker's stdin (also what happens when the OS itself ends). The worker calls
  `battalion_app_stop`; the app makes `run` return; the worker exits with `run`'s code. After `stopTimeoutMs` the OS ends the
  worker's job (the worker and everything the app started).
- **run returns by itself** = the app ended; the existing restart rules apply. A panic must not cross the ABI.
- **OS capabilities** (SVC-APP-2). The OS core is abstract, but it hands every app the same generic tools, each behind a
  manifest permission. A process part reaches them at `osUrl` (context) / `BATTALION_OS_URL` (loopback http):
  - every request carries `X-Battalion-App: <appId>` and `Authorization: Bearer <contents of tokenFile>` (the per-start token,
    from the OS's random source). A request with an `Origin` header or another `Host` is refused: pages use their frame calls.
  - `POST /v1/call` `{cmd, args}` answers `{ok: true, value}` or `{ok: false, code, error}` (codes: `auth`, `permission`,
    `bad-args`, `bad-name`, `unknown`, `locked`, `no-vault`, `not-found`, `wrong-kind`, `too-large`, `host-key-unknown`,
    `host-key-changed`, `auth-rejected`, `timeout`, `failed`; OS-GAP-NET-1: `origin`, `local-address`, `unreachable`, `busy`,
    `too-many`, `unavailable`).
  - `GET /v1/events?after=<seq>&waitMs=<ms>` long-polls `{seq, events: [{seq, kind, data}]}`: `session` `{locked}` (the OS
    session locked or unlocked), `keystore` `{exists, unlocked}`, `sources` (SOURCES-LIVE-1), `network` `{changed: true}` (an
    address came or went; try a sync now) and, for this app only, `schedule` `{name}`. `session.state` (no permission) answers
    `{locked, seq}`.
  - **The page reaches them too** (OS-GAP-NET-1): `keystore.*`, `net.*`, `schedule.*`, `tools.*` (OS-BIN-1) and `terminal.*` (BOS-TERM-1; not `ssh.*`) through the frame call
    `os_cap_call {cmd, args}` (docs/commands.md), with the same permission and the same per-app records: what the page puts in
    the keystore, the process part reads, and the reverse. The page hears `os_schedule` `{name}` and `os_network` as page
    events. In `@battalionos/app-api`: `bos.keystore`, `bos.net`, `bos.schedule`.
  - **`keystore.*`** (permission `keystore`): the app's own records in the OS keystore; it never sees the passphrase or a private
    key. `keystore.status`; `keystore.key {name, use: "sign"|"ssh"}` -> `{public}` (made on first use; one use per key);
    `keystore.public {name}`; `keystore.sign {name, data (base64), comment}` -> `{signature}` (minisign, prehashed `ED`);
    `keystore.ssh_sign {name, data}` -> `{signature}` (base64 SSH blob); `keystore.value_put {name, value}` /
    `value_get {name}` / `remove {name}`; `keystore.list`; `keystore.unlock_prompt {reason?}` (the OS shows its own sheet; hear
    the `keystore` event). Names: 1 to 128 of `A-Z a-z 0-9 . _ - /`; the OS scopes them to the app.
  - **`ssh.*`** (permission `ssh`): the OS's SSH transport with the app's own key (kept in the keystore, signing there).
    `ssh.key {key?}` -> `{public}`; `ssh.exec {host, port?, user, command, hostKey?, key?, stdin?, timeoutMs?}` ->
    `{status, stdout, stderr, truncated}` (base64); `ssh.tunnel_open {host, port?, user, hostKey?, key?, remoteHost, remotePort}`
    -> `{id, localPort}`; `ssh.tunnel_close {id}`; `ssh.tunnels`. Without `hostKey`, an unknown host key is refused with
    `host-key-unknown` and its fingerprint (show it, then call again with `hostKey`); the app's `known_hosts` is
    `<root>/ssh/<appId>/known_hosts`.
    **Files** (OS-CAPS-2, `bos.ssh` 1.1): `ssh.upload {..., file, path, mode?, timeoutMs?, id?}` -> `{path, bytes, id}` and
    `ssh.download {..., path, file, timeoutMs?, id?}` -> `{file, bytes, id}` stream a file between the server and the app's OWN
    folder (`file` is a relative path there: no drive, no `..`; never another app's or the person's file), never through memory
    or the call. The upload lands in `<path>.bos-part` (folders made), takes `mode` (`"600"`), is renamed over `<path>` and the
    server's byte count is checked; the download lands in `<file>.bos-part` and is renamed only when every byte came. The
    server needs a POSIX `sh` with `cat`, `wc`, `mkdir`, `mv` (no SFTP subsystem). `ssh.exec` takes `stdinFile` (a file of the
    app's folder streamed as stdin) instead of inline `stdin` (base64, `maxStdinBytes` 512 KiB). While bytes move, the app hears
    `ssh.progress` events `{id, op: "upload"|"download"|"exec", bytes, total, done, ok?}` (its own only).
  - **`net.*`** (permission `net.user-origins`): HTTP(S) requests the OS makes for the app, to origins the PERSON allowed at run
    time, so a server address someone types while using the app works without the server sending CORS headers and without the
    page's `connect-src` naming it. `net.request_origin {url, reason?}` -> `{origin, granted, localNet, insecure, asked}`: the OS
    shows its own prompt ("<app> wants to connect to <origin>"); a local network address (loopback, a private range, `localhost`,
    `*.local`, a one-label name) or a plain `http` origin carries a warning the person must tick before Allow works; the answer is
    kept per app until the person revokes it in Settings (or the app calls `net.forget_origin {origin}`); `net.origins` lists the
    app's own. `net.fetch {url, method?, headers?, body? | bodyBase64? | bodyFile?, timeoutMs?, as?: "text"|"base64", saveTo?}` ->
    `{status, statusText, headers (lowercase names), body | bodyBase64 | file + size, url}`: bytes go both ways as base64 (up to
    `maxRequestBytes` / `maxResponseBytes`, 32 MiB each); bigger bodies are files in the app's own folder, streamed (OS-CAPS-2,
    `bos.net` 1.2): `bodyFile` sends one as the request body, `saveTo` writes a 2xx answer's body to one (a non-2xx answer comes
    back as a body and leaves the file alone), each up to `maxFileBytes` (1 GiB); only to a granted origin (else `origin`); any status is an
    answer (a 412 too); redirects are not followed; no cookies are kept; `host`, `content-length` and hop-by-hop headers are
    refused; the OS resolves the name itself and refuses a local address for an origin granted as public (`local-address`, so a
    DNS answer cannot open the person's network). Methods: GET, HEAD, POST, PUT, PATCH, DELETE, OPTIONS.
  - **`schedule.*`** (permission `schedule`): the OS's one timer wakes the app. `schedule.every {minutes, name?}` (default name
    `default`; setting a name again replaces it) -> `{name, minutes}`; `schedule.cancel {name?}` -> `{cancelled}`;
    `schedule.list` -> `{schedules: [{name, minutes, nextInMs}]}`. A schedule lives while the OS runs (set it again when the app
    starts); a wake missed while the machine slept is one wake; a wake while the app's page is closed is not queued.
  - **`peer.*`** (permission `peers`; SITE-3, `bos.peers` 1.0.0; process part only): the computers the app's person paired
    (docs/pairing.md). `peer.list` -> `[{id, name, remoteName, side, status}]`; `peer.call {peer, cmd, args}` sends one call of
    the capability the manifest serves (`"peer": {"capability": "services", "call": "/peer/v1/call"}`; only that capability's
    command prefix) to the same app on that computer, behind that computer's grant. On the serving side the OS hands each call
    to `POST <process url><call>` `{cmd, args, peer, write}` with the app's per-start token (the `prepare` bearer), starting the
    app first if it is stopped; the app answers `{ok: true, value}` or `{ok: false, code, error}` and refuses its own changing
    calls when `write` is false.
  - **`terminal.*`** (permission `terminal`; BOS-TERM-1, `bos.terminal` 1.1.0: 1.1, OS-ENV-1, gives every session `BOS_APP_DATA`, `XDG_*` and the apps' `exports.env`, see [native-process.md](apps/native-process.md)): a command-line program (a CLI or a TUI) in a
    BattalionOS terminal window: the OS runs it on its own pseudo terminal (ConPTY on Windows, openpty on Linux and macOS) and
    draws it with xterm.js, so no outside console window opens. `terminal.open {command, args?, cwd?, title?, env?}` ->
    `{terminal, title}`: `command` is a bare name (found on the BattalionOS Path, then the PATH) or a full path; it gets
    `BOS_PATH`, the Path first on `PATH`, `TERM=xterm-256color`, `COLORTERM=truecolor`, the app's `env` (never `BATTALION_*`, `BOS_PATH` or `PATH`), and
    starts in `cwd` (default the person's home folder). `terminal.close {terminal}` -> `{closed}` ends one of the app's own.
    Closing the window ends the program and everything it started. From the page too. Declare `terminal` in
    `optionalPermissions` to keep installing on an older OS (the call is then `unknown`: fall back). os.json `terminal`:
    `maxSessions` 16, `backlogBytes` 262144, `cols` 100, `rows` 30, `maxCols` 1000, `maxRows` 500, `readChunk` 16384,
    `maxText` 4096, `maxArgs` 64.
  - **`tools.*`** (no permission; OS-BIN-1, `bos.tools`): the BattalionOS Path ([apps/path.md](apps/path.md)).
    `tools.find {name}` -> `{name, path, dir, app?, target?, shadowed, kind}` (`target`: the real file under `<home>/lib/<app>/`;
    `kind`: `cli` or `mcp`, an MCP server with `transport`, `command`, `args`, `env`), the tool a process the OS starts runs for that bare name (the
    first match on the Path), or `not_found`; `tools.list {kind?}` -> `{path: [folder...], tools: [...]}` (`kind: "mcp"`: every MCP server with what starts it). From the page too
    (`bos.tools` in `@battalionos/app-api`). Every process the OS starts (the worker, an install's `init`, and what they start)
    gets `BOS_PATH` (the Path, in PATH syntax) and has it in front of its `PATH`, so a tool runs by its bare name without asking.
  - **`optionalPermissions`** in the manifest: permissions the app uses when the OS offers them. An OS grants the ones it knows
    and ignores the rest (an OS from before SVC-APP-2 ignores the field and gives no `osUrl`), so one package installs on both;
    the app checks `osUrl` and falls back to its own way when it is absent.
  Numbers are os.json settings: `caps` (`maxBodyBytes` 48 MiB, `maxWaitMs`, `maxEvents`, `maxInflight`), `keystore`, `ssh`
  (`connectTimeoutMs`, `execTimeoutMs`, `maxExecTimeoutMs`, `maxOutputBytes`, `maxStdinBytes` 512 KiB, `maxTunnelsPerApp`,
  `maxTransferBytes` 4 GiB, `transferTimeoutMs` 1800000, `maxTransferTimeoutMs` 21600000, `progressEveryBytes` 1 MiB), `net`
  (`maxRequestBytes` 32 MiB, `maxResponseBytes` 32 MiB, `maxFileBytes` 1 GiB, `timeoutMs` 30000, `maxTimeoutMs` 120000, `promptTimeoutMs` 120000,
  `maxOriginsPerApp` 32, `denyCooldownMs` 60000, `maxInflightPerApp` 8), `schedule` (`minMinutes` 5, `maxMinutes` 1440,
  `maxPerApp` 8).
- **Ownership.** The worker is the OS's child. On Windows it is in a Job Object with KILL_ON_JOB_CLOSE: if the OS is killed,
  the worker and its grandchildren end with it. Elsewhere its stdin closes and its process group is ended on stop.

## Approvals reach every paired device (OS-APPROVE-REMOTE-1)

Every prompt the OS shows the person is one approval service, whatever asked for it: a personal app install or update, an
agent's write action on an app (`actions` with `"write": true` in app.json, including a Services plan that names a `preview`),
an app asking for a capability (`net.request_origin`), and any later kind. When the PC shows the prompt, the same request goes
to every paired phone ("Your PC" link, the same pinned TLS and the same off-home path as the phone's Armory) and shows there
as a notice and in the phone's approval sheet with the same text: the app, the agent, the title, the exact arguments and the
plan. Whichever device answers first wins; the other prompt closes live. An app gets this for free by declaring a write action
or a permission; it never draws its own Allow / Decline and adds no per-app code.

- **Signed and bound.** The phone signs each answer with its own OS device key (registered at pairing). The signature covers
  the device, the request id, the app, the action (or version), the hash of the exact arguments and plan (or the package
  sha256), the decision, the time and a nonce. The phone hashes what it shows again before it signs; the PC refuses any answer
  whose request, arguments or plan changed.
- **Expires.** A request offered to the phones expires (`pcRepo.approvalRequestTtlMs`, 12 hours; a prompt that waits a fixed
  time, such as a connection prompt, expires with it; a connection prompt offered to a phone waits at least
  `pcRepo.approvalWindowMs`, 1 hour, so it cannot time out before the phone sees it). The PC's own prompt keeps waiting.
- **Seen in time.** While an approval is pending the phone checks the PC every `pcRepo.fastNoticeSeconds` (60), then drops
  back to its normal period (`pcRepo.noticeMinutes`, 15). The first notice still arrives on the normal period.
- **Recorded.** `<home>/pc-repo/approvals-audit.jsonl` names the device that answered (or this PC), and what happened.
- **Switches.** Settings > Your phone: "Approve installs from this phone" and "Approve app requests from this phone", both on
  by default, also for a phone paired before this existed; either can be turned off per phone. os.json `pcRepo.remoteApprovals: false` turns every
  phone approval off. Only paired devices see requests; a revoked phone's queued answers are dropped.
- **Not routed:** the keystore unlock prompt (it asks for a passphrase, which never leaves the PC).

For OS code: a new prompt goes through `approval_offered` / `approval_answered_here` in the desktop host and an inbox event
names itself in `InboxEvent::approval_request`; `crates/battalion-desktop/tests/approvals_guard.rs` fails the build when a
prompt or an answer command bypasses them.

## Compatibility (APP-COMPAT-1)

The OS publishes a version for each API it offers, and the oldest version of it it still serves
(`battalion_app_api::compat::OS_APIS`; the desktop answers it in `os_catalog` as `os.apis`). An app names what it was built
against; the same rule judges a page app and an app with a Rust process part.

```json
"requires": [{ "api": "bos.page", "version": "1.0.0" }, { "api": "bos.keystore", "version": "1.0.0" }],
"engines": { "battalionos": ">=0.2.16 <0.4" }
```

| API | Covers | Permissions |
|---|---|---|
| `bos.page` | the page bridge: frame calls every page may make | none |
| `bos.store` | the app's key/value store (`os_store_*`) | none |
| `bos.actions` | actions offered to agents (`os_app_action_*`) | none |
| `bos.sidecar` | the process part: worker, ready file, health, prepare, capability server, events | none |
| `bos.process` | run a program | `process.spawn` |
| `bos.window` | the app's own windows; 1.1 (OS-WINMODE-1): presentations, a parent window, the presentation event ([apps/windows.md](apps/windows.md)) | `window` |
| `bos.files` | pickers and file calls | `files.user`, `files.read`, `files.write` |
| `bos.net` | network, links, sign-in windows; 1.1: allowed origins, OS fetch, network changes; 1.2: binary and file bodies, 32 MiB default caps | `network`, `login.window`, `net.user-origins` |
| `bos.notify` | notices | `notifications` |
| `bos.scan` | QR scan | `scan.code` |
| `bos.phone` | phone calls | `phone.call` |
| `bos.keystore` | `keystore.*`; 1.1: also from the page | `keystore` |
| `bos.schedule` | `schedule.*`, `os_schedule` events: the OS timer wakes the app | `schedule` |
| `bos.ssh` | `ssh.*`; 1.1: `ssh.upload` / `ssh.download`, `ssh.exec` `stdinFile`, `ssh.progress` events | `ssh` |
| `bos.terminal` | `terminal.*`: a CLI or TUI in a BattalionOS terminal window (BOS-TERM-1) | `terminal` |
| `bos.tools` | `tools.*`: the BattalionOS Path (find a tool by name, list them); manifest `cli` tools in the OS tools folder (OS-BIN-1) | none |
| `bos.armory` | `os_armory_*` (BattalionOS-signed apps only); 1.1 (ARMORY-PC-1): Your PC, `os_armory_pc_*` and the shell's Armory routes; 1.2 (OS-CATALOG-META-1): `os_catalog` entries carry `keywords` and `docs` | `armory.manage`, `armory.pc` |
| `bos.collections` | manifest `collections`: shared records in `Collections/<slug>`, synced between a paired PC and phone (PHONE-SYNC-LIVE-1) | none |
| `bos.sdk.<lib>` | an OS library at `/_bos/sdk/<lib>/<major>/` | none |

- **Compatible** = every required version lies in `[oldest, current]` of an API this OS has, and `engines.battalionos` (a
  semver range, npm spacing accepted, `||` for alternatives) holds. A prerelease OS build is judged as its release.
- **Needs**: a version above the current one, or an API the OS lacks, shows "Needs bos.net 2.0.0"; an engines range the OS is
  below shows "Needs BattalionOS ≥ x". A version below `oldest` needs a newer build of the app. Install and update are not
  offered; the Armory never starts a download it would refuse.
- `engines.battalionos` is judged against the version of the OS build the app runs on. The phone OS has its own version line
  (0.1.x) next to the desktop's (0.2.x), so a range like `>=0.2.20` refuses the app on every phone. Gate a feature both
  sides must have with `requires` (an API, for example `bos.collections`), not with `engines` (PHONE-SYNC-LIVE-1).
- **Legacy**: no `requires` and no `engines` = treated as compatible, shown with a muted "no compatibility info".
- The packer copies `requires` and `engines` into each feed, so an offered version is judged before any download; the
  installed manifest is checked again at install.
- The packer also writes `toolOnly` and `cli` (`[{name, kind}]`) into each feed platform entry; `os_catalog` serves this
  device's as the app's `toolOnly` and `cli` (null when the feed does not say, e.g. one packed before this).
- An API version moves like semver: a minor adds, a major breaks; `oldest` moves up only when an old major is no longer served.

## Shared collections (`collections` in app.json, COLL-SYNC-2)

The manifest field, and the file access it gives a page, are described in [apps/app-api.md](apps/app-api.md#shared-collections-collections-coll-sync-2). The schema is `crates/battalion-app-api/schemas/app.schema.json`.
