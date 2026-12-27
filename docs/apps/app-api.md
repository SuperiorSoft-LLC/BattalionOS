# @battalionos/app-api

The typed client a BattalionOS app's page uses (`packages/app-api`, MPL-2.0). One promise per OS call, typed errors, and a
local backend so a page runs in a plain browser without the OS. No framework dependency. Not on npm yet: use it from this
repository (the template links it). A walkthrough: [Make your own app](make-your-own-app.md).

## Connect

```ts
import { connect } from "@battalionos/app-api";
const bos = connect();                // { backend: "auto" | "os" | "local" | "remote", timeoutMs = 30000, local, remote }
bos.backend;                          // "os" in an OS frame, "local" in a plain browser, "remote" on a file service
```

Under the OS the page talks over the frame bridge: it posts `{bos: 1, id, cmd, args}` to its parent and gets
`{bos: 1, id, ok, result | error}`; events come as `{bos: 1, event, ...}` ([commands.md](../commands.md#the-page-in-a-frame-bos-17)).
The shell answers only the frame's own app, so a page never acts for another app. `createBos(transport)` takes any
`Transport` (`send`, `listen`) for another runtime.

## Calls

| Client | OS call | Permission |
|---|---|---|
| `bos.fs.list(path?, {cursor?, limit?})`, `bos.fs.listAll(path?)` | `os_fs_list` (listAll follows `cursor`) | `files.read` |
| `bos.fs.stat(path?)` | `os_fs_stat` | `files.read` |
| `bos.fs.read(path, {offset?, length?, as?})`, `readText(path)`, `readBytes(path)` | `os_fs_read` (readText/readBytes read every chunk) | `files.read` |
| `bos.fs.watch(path, fn)` -> `stop()` | `os_fs_watch`, `os_fs_changed` events, `os_fs_unwatch` | `files.read` |
| `bos.fs.roots({retry?})` -> `FsRoot[]` | `os_fs_roots` (`local` first; a remote root's url and token stay with the OS; PAIR-3: a paired computer is `kind: "peer"` with a `status`, `retry` reconnects it) | `files.read` |
| `bos.fs.onRootStatus(fn)` -> `off()` | `os_fs_root_status` events (PAIR-3): a peer root went online, offline, ... (after the page listed roots) | `files.read` |
| `bos.fs.root(id)` -> `FsApi` | every call above with `root: id` (`"local"` = the OS root, sent without `root`) | as the call |
| `bos.fs.write(path, data, {as?, overwrite?, append?})`, `writeText`, `writeBytes`, `appendText` | `os_fs_write` | `files.write` |
| `bos.fs.copy(from, to, {toRoot?, job?, onProgress?})`, `rename(from, to, {...})` | `os_fs_copy` / `os_fs_rename`; with another `toRoot` the OS copies (or moves) between roots in chunks (FS-REMOTE-3) | `files.write` |
| `bos.fs.cancel(job)` | `os_fs_cancel` (FS-REMOTE-3): stops a running cross-root job, which then fails with `cancelled` | `files.write` |
| `bos.fs.mkdir`, `rename`, `copy`, `trash`, `delete(path, {recursive?})` | `os_fs_mkdir`, `os_fs_rename`, `os_fs_copy`, `os_fs_trash`, `os_fs_delete` | `files.write` |
| `bos.call("os_fs_roots")` | `os_fs_roots` (FS-REMOTE-2): `[{id, label, kind: "local" \| "remote" \| "peer", writable, trash, status?}]`, local first | `files.read` |
| `bos.store.get(key)`, `set(key, value)`, `delete(key)`, `list(prefix?)` | `os_store_*` (the app's own store) | none |
| `bos.notify(title, text?, {tag?, route?})` | `os_notify` | `notifications` |
| `bos.badge(count?, text?)` | `os_badge` | none |
| `bos.phoneCall(number, {label?, onBehalfOf?})` | `os_phone_call` (PHONE-1, phone only; the OS confirms every call) | `phone.call` |
| `bos.windows.open/close/minimize/restore/maximize/focus/snap/set/list`, `onEvent` | `os_win_*`, `os_win` events | `window` |
| `bos.pickFolder(title?)`, `bos.pickFile(title?)` | `os_pick_folder`, `os_pick_file` | `files.user` |
| `bos.openExternal(url)` | `os_open_external` | `network` |
| `bos.openWith(path, appId?)` | `os_open_with` (OPEN-WITH-1): another app opens the file; the person chooses unless `appId` or a default decides | none |
| `bos.onOpenFile(fn)` -> `off()` | `os_open_file_take` at start and on each `os_open_file` event: every file handed to this app, once | none (a one-file read grant when the app lacks `files.read`) |
| `bos.keystore.getText/putText/get/put/remove/list/status`, `unlockPrompt(reason?)`, `ensureUnlocked(reason?)`, `onChange(fn)` | `os_cap_call` `keystore.*` (OS-GAP-NET-1): the app's own records in the OS keystore, the same its process part reaches; unlock only in the OS sheet; `os_keystore` events | `keystore` |
| `bos.net.requestOrigin(url, reason?)`, `origins()`, `forgetOrigin(origin)` | `os_cap_call` `net.request_origin` / `net.origins` / `net.forget_origin`: the OS asks the person to allow one origin for this app (waits for the answer) | `net.user-origins` |
| `bos.net.fetch({url, method?, headers?, body?, bodyBase64?, timeoutMs?, as?})`, `bos.net.fetcher()` | `os_cap_call` `net.fetch`: the OS makes the request to an allowed origin (no CORS needed); `fetcher()` is a `fetch`-shaped function over it | `net.user-origins` |
| `bos.net.onNetworkChange(fn)` | `os_network` events: the network changed (try a sync now) | none |
| `bos.schedule.every(minutes, name?)`, `cancel(name?)`, `list()`, `onWake(fn)` | `os_cap_call` `schedule.*` and `os_schedule` events: the OS's one timer wakes the app | `schedule` |
| `bos.call(cmd, args)`, `bos.onEvent(fn)` | any call / every event (a newer call this client does not wrap) | |

Paths are relative to the OS root folder, `/`-separated; `..`, absolute paths and links out are refused.
FS-REMOTE-2: every `os_fs_*` call takes an optional `root` id (`FsRootId`); missing or `"local"` is the OS root, unchanged. A
remote root is configured by the person in `os.json` and called by the OS, which keeps its token: the page only ever names the
id. Pass it with `bos.fs.root(id)` (FS-REMOTE-5); a remote watch's `os_fs_changed`
carries `root`. Remote refusals use the same codes, plus `unauthorized`, `unreachable` and `unsupported` (a remote root has no
trash). See [commands.md](../commands.md#file-roots-fs-remote-2).
FS-REMOTE-3: `bos.fs.root("nas").copy("a", "b", {toRoot: "local", onProgress})` copies from a remote root to the OS root
(`rename` moves: the source is deleted only after the copy is in place and checked). `onProgress` gets `FsProgressEvent`s
(`entries`, `totalEntries`, `bytes`, `totalBytes`); a `job` id is made up when you give none. `appendText(path, text)` (or
`write(..., {append: true})`) adds at the end of a file on any root. See
[commands.md](../commands.md#copy-and-move-between-roots-append-fs-remote-3).
The full argument and result tables: [commands.md](../commands.md#file-calls-of-a-page-in-a-frame-fs-api-1).

On an Android phone (FS-API-AND-1) a page's file calls follow the same rules as on the desktop (PHONE-PARITY-1): `files.read` /
`files.write` reach the OS root, which on a phone is the OS app's own storage (`<app data>/BattalionOS`); a file handed over by
open-with is readable through its one-file grant; an app without those permissions still reaches its declared collections
(`Collections/<slug>/`, read or readwrite as declared). A change inside a collection is also marked for its sync round with the
paired PC (COLL-SYNC-12). `os_store_*` works the same as on the desktop; `os_fs_trash` is refused (use
`os_fs_delete`). See the Android table in [commands.md](../commands.md).

OS-GAP-NET-1: declare `keystore`, `net.user-origins` and `schedule` in `optionalPermissions` to keep installing on an older OS
(it ignores them); the calls then answer `not_available` (or `permission`) and the app falls back to its own way. In a plain
browser (the local backend) they answer `not_available` too. Arguments, limits and codes: [app-abi.md](../app-abi.md) "OS
capabilities".

## Shared collections (`collections`, COLL-SYNC-2)

`app.json` may declare the shared collections the app uses:

```json
"collections": {
  "<slug>": { "title": "Things", "access": "readwrite", "sync": false, "definition": "things.collection.json" }
}
```

- `<slug>`: 1 to 64 of `a-z`, `0-9`, `-`. It names `Collections/<slug>/` under the OS root; apps that name the same slug share it.
- `title` (required, 1 to 80 characters): the install and update prompts show "Uses: <title>".
- `access` (required): `read` or `readwrite`.
- `sync` (default `false`): the app would like the collection on the person's other devices. This version of the OS records it and syncs nothing.
- `definition` (optional): a JSON file in the package, written as `Collections/<slug>/collection.json` when none is kept. Never replaced.
- Any other key is refused.

**Access.** Without `files.read` / `files.write`, the page's `os_fs_*` calls work only under `Collections/<slug>/` for its slugs,
writes only with `readwrite`, on the local root only, and never through a link. Anything else is refused `[permission]`.
`mkdir` of `Collections` and of `Collections/<slug>` is allowed on the way to the records (on a read-only collection only when
the folder is there, answering `exists`); the collection folder itself cannot be written over, renamed, trashed or deleted.
An app that holds `files.read` or `files.write` keeps that access to the whole root. Removing an app deletes no collection.
An OS from before this field ignores it, so set `engines.battalionos` when the app depends on it.

## Errors

Every rejected call throws a `BosError` (`code`, `call`, `message`). The OS ends a refusal with its code (`... [not_found]`);
the client maps it:

| Class | `code` | When |
|---|---|---|
| `PermissionError` (`permission`) | `permission` | `app.json` lacks the permission the call needs |
| `LeavesRootError` | `leaves_root` | a path out of the OS root |
| `NotFoundError` | `not_found` | no such file or folder |
| `ExistsError` | `exists` | the name is taken |
| `TooLargeError` | `too_large` | over a limit (`fs.writeMaxBytes`, `store.maxBytes`, ...) |
| `BadArgsError` | `bad_args` | wrong or missing arguments |
| `NotAvailableError` | `not_available` | not served on this device, this OS, or the local backend |
| `TimeoutError` | `timeout` | no answer in `timeoutMs` |
| `UnauthorizedError` | `unauthorized` | a file service refused the token (FS-REMOTE-4) |
| `UnreachableError` | `unreachable` | a file service cannot be reached: down, wrong url, or the page's origin is not allowed |
| `BosError` | the OS's code | any other (`not_a_folder`, `not_text`, `not_empty`, `is_root`, `io`, ...). `private`: a folder the person hides from apps; show its message, it says where to change that |

## Types and schemas

The types are generated from the contract's JSON schemas, `crates/battalion-app-api/schemas/fs.schema.json`,
`store.schema.json`, `open.schema.json` and `window.schema.json` (the WM-5 pattern): `FsEntry`, `FsList`, `FsStat`, `FsRead`,
`FsChangedEvent`, `FsRoot`, `StoreFile`, `OpenWithResult`, `OpenFileEvent`, `FileType`, `WindowSpec`, `WinEvent`, ... Other languages generate from the same files. `test/gen.test.ts` fails when a
generated file is stale; regenerate with `UPDATE_GEN=1 pnpm vitest run test/gen.test.ts`. A Rust test
(`crates/battalion-host/tests/appstore.rs`, `tests/openwith.rs`) checks that the schemas name exactly the calls and codes the host
serves.

## The local backend

`connect()` in a plain browser, or `createBos(localTransport(opts))`: an in-memory file tree (`files: {path: text}`) and
store (kept in `storage`, e.g. `localStorage`, under `storageKey`), with the OS's result shapes and refusal codes. It is for
development: smaller limits, no links, and the native calls (pickers, windows, open external) are `NotAvailableError`.

## Running your app in a browser

FS-REMOTE-4. An app page runs in a plain browser (`pnpm dev`, no OS frame) on one of two backends:

- **local** (default): the in-memory tree above. Nothing leaves the page.
- **remote**: a file service (`tools/fs-service`, `bos-fs-service`, e.g. in Docker) and its one root folder.

```ts
import { connect, loadRemote, saveRemote } from "@battalionos/app-api";
const bos = connect({ remote: { url: "http://127.0.0.1:47310", token, storage: localStorage, storageKey: "my-app" } });
bos.backend;                          // "remote" (an OS frame still wins: under the OS this is "os")
await bos.fs.roots();                 // [{id: "remote", label: "Remote", kind: "remote", writable: true, trash: false}]
saveRemote({ url, token }, { remember: true });   // only when the person ticks "Remember on this device"
loadRemote();                         // the remembered {url, token}, or null
```

- Files go to the service: `POST /v1/call` per `os_fs_*` call, and a watch is a `POST /v1/watch` event stream (closing it is
  the unwatch). Results and refusals are the OS's (the service runs the same `battalion-fs` code), so the typed errors are
  the same; a wrong token is `UnauthorizedError`, a service that cannot be reached is `UnreachableError`. `trash` is
  `unsupported` (delete only), and a copy to another root needs the OS (`no_root`).
- The store is the page's own (`storage`, else memory), as on the local backend. `notify` and `badge` do nothing. Every other
  OS call (windows, pickers, open with, open external) is a `NotAvailableError`: "the page is not in the OS".
- The token is kept in memory. `saveRemote(..., {remember: true})` writes url and token to `localStorage`; with
  `remember: false` it removes them. Never put a token in the page's url.
- The service must allow the page's origin: `FS_SERVICE_ORIGINS` (exact match: `http://127.0.0.1:5173` is not
  `http://localhost:5173`). Otherwise the browser hides the answer and the call is `UnreachableError`.

Try it: `tools/fs-service/try-browser.sh` builds and starts the container `fs-remote-try-browser` on `127.0.0.1:<free
port>` with the Files (5173) and Writer (5174) dev origins allowed, and prints the url and token. Start Files or Writer with
`pnpm dev` and paste them into its "Connect to a file service" form. `--stop` removes the container; `--reset` also its
volume.
