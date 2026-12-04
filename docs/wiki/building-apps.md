# Building apps

An app is a folder with an `app.json`, a page, and (optionally) a native library. You package it as a signed
`.bosapp`, describe it in a feed, and list it in a catalog. This page is the map; each step links to the full
reference in `docs/apps/`.

## Pick a starter

| Starter | Needs | For |
|---|---|---|
| `templates/plain-app` | nothing but `bos-pack` (Rust, to build it once) | Plain HTML and JS. `bos-frame.js` is the OS client. ([no-node.md](../apps/no-node.md)) |
| `templates/page-app` | Node 22+, pnpm | React, TypeScript, Vite, with the typed client `@battalionos/app-api`. ([make-your-own-app.md](../apps/make-your-own-app.md)) |

Both produce the same package. A page app holds no native code, so one page runs on Windows and Android.

## The manifest: app.json

```json
{
  "manifest": 1,
  "id": "my-app",
  "name": "My App",
  "version": "0.1.0",
  "publisher": "My Co",
  "license": "Apache-2.0",
  "contract": { "min": 1, "max": 1 },
  "ui": { "entry": "ui/index.html" },
  "permissions": ["notifications"]
}
```

The main fields (every field: [create.md](../apps/create.md); truth: `crates/battalion-app-api/src/manifest.rs`):

| Field | Meaning |
|---|---|
| `id` | `a-z`, `0-9`, `-`, 2 to 63 characters. Names the app's folders and catalog entry. |
| `version` | `major.minor.patch`; must match the feed. |
| `contract` | The contract range the app speaks. The OS speaks contract `1`. |
| `minOs` | The lowest BattalionOS version. |
| `ui` | The page: `entry`, optional `window` (mode `fill`, `windowed` or `external`; size, min size, chrome), `connect` (extra CSP sources). |
| `process.<platform>` | The sidecar library per platform, with `args`, `env`, `envScrub`, `readyTimeoutMs`, `stopTimeoutMs`. |
| `state` | `schema` (data layout version) and an optional own data folder per OS. |
| `permissions`, `optionalPermissions` | What the app may ask the OS for ([list](reference/capabilities.md)). |
| `fileTypes` | Files the app opens, offered in the OS's "Open with" chooser. |
| `actions` | Actions an agent may ask the app to run; a `write` action runs only after the person approves it. |
| `init`, `cli` | A program run once at install; helper programs the app ships. The OS never starts `cli` programs. Not on a phone. |

Unknown fields are ignored, so a newer manifest still loads on an older OS. Every path must stay inside the package.

## The page

The page talks to the OS by `postMessage` to its parent frame; the client wraps it:

```js
import { frameTransport } from "./bos-frame.js";
const os = frameTransport(window.parent, window, { timeoutMs: 10000 });
const clicks = await os.send("os_store_get", { key: "clicks" });   // the app's own store, no permission needed
await os.send("os_store_set", { key: "clicks", value: (clicks ?? 0) + 1 });
```

The OS knows which app asked from the frame itself, never from the message. Calls: [app-api.md](../apps/app-api.md),
[commands](reference/commands.md).

## A sidecar (process part)

For native code, build a library that exports the three ABI symbols ([app-abi.md](../app-abi.md)):

```c
uint32_t battalion_abi_version(void);                 /* returns 1 */
int32_t  battalion_app_run(const char *context_json); /* blocks until the app ends */
void     battalion_app_stop(void);                    /* asks run to return */
```

`run` gets a JSON context: `appId`, `appVersion`, `appDir`, `stateDir`, `readyFile`, `tokenFile`, `args`, `uiOrigin`
and `osUrl`. Write the ready file with your loopback url, answer `GET health`, and let in only `uiOrigin`. The Rust form
is `battalion_app_api::abi`; any language that exports the C symbols works.

## Develop with live reload

A developer build of the OS (cargo feature `dev`; never a release) runs an app straight from its folder:

```powershell
scripts/bos-dev.ps1 -App C:\work\my-app -AppUrl http://127.0.0.1:5173
```

Your page's dev server hot-reloads inside the OS window; a rebuilt library restarts only that app. The dev OS uses its
own data folder and identity, so it runs beside an installed BattalionOS without touching it.
([create.md](../apps/create.md#develop-with-live-reload))

## Package and sign: bos-pack

```
cargo build --release -p battalion-host --bin bos-pack
bos-pack --new-key my-app.key                                   # once; keep it safe
bos-pack ./my-app --out ./my-app-out --key my-app.key --base-url https://example.org/my-app/0.1.0/
```

It writes one `.bosapp` per platform (default `windows-x86_64,android-aarch64`) with a `.minisig` each, `feed.json`,
`catalog-entry.json` and `public.key`. It checks `app.json` with the OS's own manifest check first. Without `--key`, a
**throwaway** key signs: fine to test locally, never to publish. The Node template's `pnpm package` writes the same
files and reads the key from `BOS_APP_SIGNING_KEY` only.

**Keep your key.** Every update must be signed with the key the first install pinned. Losing it means installed copies
can only be removed and installed again.

## Test locally

- **Install from folder:** Armory > Installed > Install from folder… (or Package file…). The same checks as a catalog
  install run; an unknown key asks first, and the app is marked **Local**. Install again with a higher `version` to
  test an update and rollback.
- **A local repo:** to test your catalog entry itself (list, install, update), add a folder holding `catalog.json` in
  Armory > Local repos. See [the local repo](contributing/local-repo.md).

## Publish to a catalog

Upload the `bos-pack` output where `--base-url` points (a GitHub release works). Then add the entry to a catalog. For
the public catalog, one command checks everything and opens the pull request on
[battalionOS-apps](https://github.com/SuperiorSoft-LLC/battalionOS-apps):

```
bos-pack submit ./my-app --release-dir ./my-app-out [--summary "..."] [--dry-run]
```

It checks the entry with the catalog's rules (a privileged permission is refused), verifies every package as the Armory
would, and opens the pull request with `gh`. Without `gh`, or with `--dry-run`, it prints the steps. It never reads
your secret key. ([package-and-sign.md](../apps/package-and-sign.md#submitting-to-the-public-catalog))

## Example

[The Services app](services.md) is a complete app with a sidecar, in its own repository.
