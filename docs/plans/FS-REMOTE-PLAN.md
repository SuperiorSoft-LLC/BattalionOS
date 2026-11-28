# FS-REMOTE plan: a Docker-hosted file service as a second OS root

Status: plan + local spike (FS-REMOTE-0, 2026-11-28). FS-REMOTE-1 done: `crates/battalion-fs` (re-exported by
`battalion-host::fs`), `bos-fs-service` a workspace member on a static musl scratch image, `stat.display` root-relative
(`FS_SERVICE_LABEL/<rel>`), `os_fs_trash` refused with `unsupported` (501, delete-only), the transport codes in
`fs.schema.json`, HTTP tests in `tools/fs-service/tests/http.rs`, and `tools/fs-service/check.sh` (Docker) runs the spike script. The spike is `tools/fs-service/`. No release, no remote host and no
change to the OS, the Files app or app-api are made by this document. Where this page and the code disagree later, the code wins.

**The owner's point (2026-11-28).** "Maybe we can set something up from a docker to interface with. The browser will
probably need this ... For file directory." Earlier: the directory app should "navigate local and remote directories".

**In one paragraph.** A small Rust binary, `bos-fs-service`, serves ONE folder (a Docker volume) over HTTP. It answers the
same `os_fs_*` calls with the same results and the same `... [code]` refusals as the OS. It does this by calling
`battalion_host::fs::Fs::call` (the code the desktop shell runs), not by copying the rules. The OS mounts it as a second
**root**: every `os_fs_*` call gets an optional `root` id, and when it is left out the call goes to the local root as it does
today. Under the OS, the shell holds the token and makes the HTTP call, so a page never sees the token. In a plain browser
(no OS), app-api gets a third backend, `remote`, that calls the service directly. The spike passed 25 of 25 checks.

## 0. What exists today (verified 2026-11-28 on `battalion-os` eb15f40)

| Piece | Where | State |
|---|---|---|
| OS file API | `crates/battalion-host/src/fs.rs` (`Fs`, `FsError`, `Settings`, `check_rel`, `Watches`) | One OS root (`fs.root`, default `<home>/BattalionOS`). `Fs::with_root(root, os_home, settings)` and `Fs::call(cmd, args)` are pure library code. Linux works: `final_path` reads `/proc/self/fd`. `recycle()` refuses on non-Windows. |
| Shell side | `crates/battalion-desktop/src/commands.rs` `os_frame_fs` | Checks the permission (`files.read`/`files.write`), opens `Fs::open(&paths)` per call, maps an error to `format!("{e} [{}]", e.code())`. Watches are polled and sent as `os://frame-fs-changed`. |
| Contract | `crates/battalion-app-api/schemas/fs.schema.json`, [commands.md](../commands.md) | The calls, args, answers and the `FsErrorCode` enum. app-api's TS types are generated from it (`fs.gen.ts`). |
| app-api | `packages/app-api/src/` | `connect({backend: "auto" \| "os" \| "local"})`. `os` = `frameTransport` (postMessage to the shell). `local` = `localTransport` (an in-memory tree, a dev aid). `Transport` is one `send(cmd, args)` plus `listen(fn)`. Errors become typed classes from the `[code]` suffix (`errors.ts`). |
| Files app | `SuperiorSoft-LLC/battalionos-files` | `connect({local: {files: ...}})`. Breadcrumbs, details pane and toolbar. No sidebar, no root concept. |
| Path-escape tests | `crates/battalion-host/tests/fs.rs`, `fs_write.rs` | `..` in every position, absolute/drive/UNC/device names, links and junctions out, a folder swapped for a link after the check (TOCTOU), the OS home under the root. |

**What "the browser version" is today.** There is **no browser build of the BattalionOS shell**. The shell UI
(`crates/battalion-desktop/ui`, Vite) calls `__TAURI__.core.invoke` for everything, and `os.ts` throws "BattalionOS host not
available" without it. There is no PWA manifest and no service worker. What does run in a plain browser is **an app's page
on app-api's `local` backend**: the Files app under `pnpm dev`, with an in-memory tree that "touches nothing on your disk".
So, for this plan, "the browser version" means an app page (the Files app first) opened in a normal browser tab, with no OS
around it. That page is the client that cannot reach local disk, and it is the one that needs the service.

Overlap check: no done or archived ticket, commit (`git log --grep` for fs-remote, remote root, fs-service, roots) or code adds
a remote file service, a second root or an HTTP backend for app-api.

## 1. The file service (contract first)

### 1.1 Wire contract: `/v1`

The service mirrors the frame bridge `{cmd, args}` instead of inventing REST verbs, so one schema describes both and the
app-api transport becomes about 40 lines.

| Request | Answer |
|---|---|
| `POST /v1/call` `{"cmd": "os_fs_<x>", "args": {...}}` | `200 {"ok": true, "result": <the same value the OS answers>}` |
| | `4xx/5xx {"ok": false, "error": "<text> [<code>]", "code": "<FsErrorCode or a transport code>"}` |
| `POST /v1/watch` `{"path": "..."}` | `200 text/event-stream`: `event: ready` `{watch}`, then `data: {watch, path, change}` per change, and `: ping` each poll. Closing the stream is the unwatch. |
| `OPTIONS *` | the CORS preflight, answered only for a listed origin |

- Commands: `os_fs_list`, `os_fs_stat`, `os_fs_read`, `os_fs_write`, `os_fs_mkdir`, `os_fs_rename`, `os_fs_copy`, `os_fs_trash`,
  `os_fs_delete` (the args of [commands.md](../commands.md#file-calls-write-side-fs-api-2)). `os_fs_watch`/`os_fs_unwatch` on
  `/v1/call` are refused with a pointer to `/v1/watch`.
- Status by code: `bad_path`/`bad_args`/`not_text` 400, `unauthorized` 401, `leaves_root`/`origin` 403, `not_found`/`no_route`
  404, `not_a_folder`/`not_a_file`/`exists`/`not_empty`/`is_root` 409, `too_large` 413, `too_many_watches`/`busy` 429, else 500.
- Transport codes added to the schema: `unauthorized`, `origin`, `busy`, `no_route`, and for the client `unreachable`.
- Why SSE over `fetch` and not `EventSource`: `EventSource` cannot send an `Authorization` header, and putting the token in a
  query string leaks it into logs. A `fetch` body stream reads the same `text/event-stream`. Why not a WebSocket: watches are
  one-way, SSE goes through proxies as plain HTTP, and the client stays small.

**Trade-off recorded.** RPC mirror (chosen) vs REST per verb (`GET /files/<path>`, `PUT`, `DELETE`). REST gets HTTP caching
and range requests for free, but it is a second contract that has to be kept equal to the OS's, and every path would need URL
decoding, a new class of escape bugs. Large downloads that want ranges can get a later `GET /v1/raw` beside the RPC.

### 1.2 The binary

`tools/fs-service/src/main.rs` (spike). It wraps `Fs::with_root("/data", None, settings)` and adds only what a transport needs:

- **Auth:** `Authorization: Bearer <token>` on every route, health included. There is no anonymous route. The token comes
  from `FS_SERVICE_TOKEN_FILE` (a Docker secret) or `FS_SERVICE_TOKEN`, must be at least 32 characters, and is compared in
  constant time. The service refuses to start without one.
- **Bind:** `FS_SERVICE_BIND`. The binary's default is `127.0.0.1:8080`. In the image it is `0.0.0.0:8080` inside the
  container's own network namespace, and compose publishes it **only** as `127.0.0.1:<port>`. The spike's host listener was
  `127.0.0.1:47310` (checked with `netstat`).
- **Limits:** the OS `fs` settings, as `FS_SERVICE_SETTINGS` JSON (the same camelCase keys as `os.json`). The request body cap
  is derived from `writeMaxBytes` (×4/3 for base64, plus 64 KiB of JSON) and is checked against `Content-Length` before
  reading, then again while reading. `FS_SERVICE_MAX_CONNS` (default 32) caps the requests in flight, watch streams included.
  `watchMax` caps the open streams.
- **Container:** a non-root user (uid 10001), read-only root filesystem, `cap_drop: ALL`, `no-new-privileges`. Only `/data`
  can be written.

**Reuse decision (expensive to reverse? no).** The spike depends on all of `battalion-host`, so the image also builds
`ureq`, `zip` and `libloading`, which the service never uses (image 115 MB on debian-slim). Ticket FS-REMOTE-1 moves `fs.rs`
into a small `battalion-fs` crate that `battalion-host` re-exports, so the shell's code doesn't change, and the service gets a
static musl build on a scratch/distroless image.

### 1.3 Gaps the spike found

1. **`os_fs_stat.display` leaks the server's real path** (`/data/spike/hello.txt`). The service must rewrite `display` to
   `<root label>/<rel>`. The OS already treats `display` as text to show, never as an address.
2. **Trash:** `recycle()` refuses on Linux (`io`). A remote root either has its own `.bos-trash/` inside the volume (restore =
   rename back) or reports `trash: false` in `os_fs_roots` so the Files app offers only delete, with its confirm. Recommended:
   `trash: false` first, `.bos-trash` later only if the owner wants undo on remote.
3. **tiny_http holds back small streamed chunks** (an 8 KiB chunk buffer), so SSE events never arrived. Fixed in the spike by
   writing the stream to the raw socket with `Connection: close` and a flush after each event.
4. **Watch is poll-based** (`fs.watchPollMs`), one poll loop per stream. That is fine for one person. inotify is a later
   optimisation behind the same wire.
5. **Copy across roots** cannot happen inside one service. The OS does it as chunked read and write (section 2.3).

## 2. Roots in the OS ("local" plus remote ones)

### 2.1 Contract

- Every `os_fs_*` call takes an optional **`root`** argument (a string id). If it is missing, `null` or `"local"`, the call goes
  to the local OS root, which is exactly today's behaviour. **No current app changes.** Paths stay relative to the root they
  name, under the same `check_rel` rules.
- A new read call **`os_fs_roots`** (`files.read`) answers
  `[{id, label, kind: "local" | "remote", writable, trash, status: "ok" | "unreachable" | "unauthorized"}]`, local first.
- Events: `os_fs_changed` gains `root`.
- `os_fs_copy` gains optional `toRoot` (default: the source's root).
- Root ids match `^[a-z0-9][a-z0-9-]{0,31}$`. `local` is reserved.

**Trade-off recorded.** A `root` argument (chosen) vs a path prefix such as `remote:/docs/a.txt`. A prefix breaks the path
rules (`:` is refused on purpose, it is the Windows stream marker), and every app's path code would have to learn to split it.
A second alternative, one client object per root (`bos.fs.root("nas")`), is offered as **sugar** over the argument in app-api,
not as the contract.

**Expensive to reverse:** the `root` argument name and its default meaning ("missing = local") become part of the public app
contract the moment one stranger's app ships against it. Changing them later breaks published apps. That is why the default
is "unchanged" and the argument is additive.

### 2.2 Configuration and the token

- `os.json` `{"fs": {"remotes": [{"id": "nas", "label": "Home NAS", "url": "http://127.0.0.1:47310"}]}}`, set from OS
  Settings ("Add a remote folder": URL + token + a "Test" button that calls `os_fs_list` on `""`).
- **The token is never in `os.json` and never reaches a page.** The host keeps it in the OS secret store (Windows Credential
  Manager on desktop; Android Keystore later). The shell makes the HTTP call (`ureq`, already a dependency) and gives the
  page only the result. Permissions stay `files.read`/`files.write`: adding a remote in OS Settings is the person's consent,
  the same way choosing `fs.root` is.
- **Expensive to reverse:** "the page never holds a remote token". If pages ever got tokens, every installed app would become
  a credential holder, and that cannot be taken back from apps already shipped.
- An `http://` URL is allowed only for loopback. Anything else must be `https://`. Off loopback is out of scope here
  (no firewall changes); a remote host gets its own ticket and TLS.

### 2.3 Host routing

`battalion-host::fs` gets a `Roots` registry. `local` is today's `Fs`. A remote root is a `RemoteFs` with the same
`call(cmd, args)` signature, which posts `/v1/call` and turns a refusal back into the same `FsError` code. So `os_frame_fs`
keeps one code path: resolve `root`, then call. A copy across roots is done by the host: `stat`, then `read` in chunks of
`readMaxBytes`, then `write` (first chunk `overwrite: false`, then append, which needs a `mode: "append"` write: FS-REMOTE-3),
capped by `copyMaxEntries`. Remote watches are one SSE stream per watch, opened by the host and re-sent as `os_fs_changed` with
`root`.

### 2.4 The Files app

A left **sidebar** lists `bos.fs.roots()`: "This device" first, then each remote with its status dot. The current folder
becomes `{root, path}`, and breadcrumbs start with the root's label. Drag between roots is a cross-root copy (move = copy +
delete, with the existing confirm). A root with `trash: false` shows only "Delete…". An `unreachable` root greys out with a
"Retry" button. On the local backend (`pnpm dev`) the sidebar shows one root, so nothing changes for a developer.

## 3. The browser version

A page in a plain browser has no shell to proxy through. app-api gets a third backend:

```ts
connect({ backend: "remote", remote: { url: "http://127.0.0.1:47310", token: () => getToken() } });
// auto stays: OS when in a frame, else local. remote is chosen explicitly (or by ?bos-remote=<url> in dev).
```

- `remoteTransport` implements `Transport.send` as `fetch(url + "/v1/call", {method: "POST", headers: {Authorization}, body})`.
  It turns `{ok: false, error}` into a rejection with the same `... [code]` text, so `toError` makes the same typed errors.
  `os_fs_watch` opens a `fetch` stream on `/v1/watch` and re-emits `os_fs_changed` events through `listen`. `os_fs_unwatch`
  aborts that stream.
- In this backend, `os_fs_roots` answers one root (the service). The rest of the OS calls (`os_win_*`, `os_notify`, ...) are
  refused with `not_served`, like the local backend refuses them today.
- **Token in the browser:** the person pastes it once, and it is kept in `sessionStorage` by default (gone when the tab
  closes). A "remember on this device" box moves it to `localStorage`. It is a setting with a default and an off switch, never
  hard-coded. Later (FS-REMOTE-5) the service can swap a long-lived token for short-lived ones through `/v1/session`.
- **CORS:** the service answers only origins in `FS_SERVICE_ORIGINS`. The spike's default is the Files app dev server,
  `http://127.0.0.1:5173`. There is no `*` and no credentials mode. A request from an origin not on the list gets 403 with no
  `Access-Control-Allow-Origin`, so the page cannot even read the refusal.

## 4. Security summary

| Threat | Answer | Proof |
|---|---|---|
| Path escape (`..`, absolute, drive, UNC, device names, NUL, newline) | `check_rel`, the same code as the OS | 39 forms × read/list/write all refused (spike) and `tests/fs.rs` |
| A link planted in the volume pointing out | open, then check the handle's real path (`/proc/self/fd`) | links to `/etc`, `/etc/passwd`, a read through one and a write through one all give `leaves_root`; an inside link is followed |
| No or wrong token | 401 on every route, constant-time compare, refuses to start without a 32+ char token | spike |
| Another web origin | CORS allow-list, 403 without the CORS header | spike |
| Huge body or too many streams | body cap from `writeMaxBytes` (413), `FS_SERVICE_MAX_CONNS`, `watchMax` | 23 MiB body gives 413 (spike) |
| Exposure off the machine | published on `127.0.0.1` only. TLS is required for anything non-loopback (a later ticket) | `netstat`: `127.0.0.1:47310 LISTENING` only |
| Token leak | Docker secret file, gitignored `tools/fs-service/secrets/`. Under the OS, kept in the host's secret store and never sent to a page | design |
| Container break-out surface | non-root, read-only rootfs, `cap_drop: ALL`, `no-new-privileges` | compose file |
| Server path leak | `display` must be rewritten | gap 1.3.1, FS-REMOTE-1 |

## 5. Spike results (2026-11-28, local only)

Built with `docker compose -p fs-remote-spike -f tools/fs-service/compose.yaml up -d --build` (image `fs-remote-spike-fs:dev`,
container `fs-remote-spike-fs`, volume `fs-remote-spike-data`, port `127.0.0.1:47310`). Checked with curl and
`python -I tools/fs-service/spike-test.py http://127.0.0.1:47310 tools/fs-service/secrets/token fs-remote-spike-fs`:

- curl: `os_fs_write` gave `{"ok":true,"result":{"size":9}}`, `os_fs_list` gave the entry, `os_fs_read` gave the text back,
  `../etc/passwd` gave 400 `path refused: '..' is not allowed [bad_path]`, and no token gave 401 `[unauthorized]`.
- Script: **25/25 PASS**. Auth (2), origin (2), mkdir, write, `overwrite: false` gives `exists`, read, list, stat, copy, rename,
  delete, `not_found`, root delete refused, watch on `/v1/call` refused, 39 escape paths, `../../etc/passwd`, 4 links out, the
  inside link, 413 body cap, SSE watch (`ready`, then `created` for a new file).
- First run: 21/25. Three failures came from the test assuming `os_fs_write` refuses to overwrite by default (the OS
  default is `overwrite: true`; the test was wrong). The fourth was the SSE buffering in gap 1.3.3, fixed in the binary.
- Then `docker compose ... down -v` and `docker rmi fs-remote-spike-fs:dev`. That removed only the spike's container, network,
  volume and image. No other container or volume was touched.

## 6. Implementation tickets (in order)

1. **FS-REMOTE-1: `battalion-fs` crate + the service for real.** Move `fs.rs` into `crates/battalion-fs` (re-exported by
   `battalion-host`, so the shell is unchanged). Make `tools/fs-service` a workspace member, rewrite `display` to root-relative,
   add the transport codes to `fs.schema.json`, add `/v1` to commands.md, and use a static musl image. Tests: the existing fs
   tests, plus Rust integration tests of the HTTP layer (auth, CORS, caps, error to status) and the spike script in CI.
2. **FS-REMOTE-2: roots in the host.** `os_fs_roots`, the optional `root` arg on every call, `RemoteFs` over `ureq`,
   `fs.remotes` in `os.json`, the token in the OS secret store, and remote watches re-sent with `root`. A missing `root` is
   byte-for-byte today's behaviour (the old tests unchanged).
3. **FS-REMOTE-3: cross-root copy and append.** `os_fs_write` `mode: "append"`, and `os_fs_copy {toRoot}` done by the host in
   `readMaxBytes` chunks and capped by `copyMaxEntries`. `trash: false` for remote roots.
4. **FS-REMOTE-4: app-api remote backend.** `remoteTransport`, `connect({backend: "remote"})`, the `root` arg and
   `bos.fs.roots()` / `bos.fs.root(id)` in the client, and the token in `sessionStorage` (opt-in `localStorage`). Tests: vitest
   against a stub `fetch`, plus one run against the spike container.
5. **FS-REMOTE-5: Files app sidebar.** Roots in a sidebar, `{root, path}` navigation, cross-root drag, unreachable/retry, and
   "Add a remote folder" in OS Settings (URL + token + Test).
6. **FS-REMOTE-6 (later, owner call): off-loopback hosting.** TLS, short-lived session tokens (`/v1/session`), and per-token
   read-only scope. Only after the owner decides where the remote service will be hosted.

## 7. Owner questions

1. **Where is "remote"?** The spike is a container on the same PC. Is the target a container on this PC (so the browser has
   files), a NAS or droplet (real remote, which needs TLS and FS-REMOTE-6), or both? The plan works for both. Only ticket 6
   depends on the answer.
2. **Trash on remote roots:** delete-only with a confirm (recommended first), or a `.bos-trash` folder in the volume?
3. **A browser build of the BattalionOS shell itself** (desktop, taskbar, windows in a tab) does not exist. This plan only
   serves app pages in a browser. Is a hosted shell wanted? It would be its own epic.
