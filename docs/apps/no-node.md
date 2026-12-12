# Build an app with no Node

A page app needs no Node, no npm and no build step. Three plain files and one Rust command make an installable,
signed `.bosapp`. Node with TypeScript and Vite ([Make your own app](make-your-own-app.md)) is the optional path for people
who want it; both give the same package.

| Piece | Where |
|---|---|
| The starter | `templates/plain-app`: `app.json`, `index.html`, `app.js`, `bos-frame.js` |
| The OS client | `bos-frame.js`: the frame transport of [`@battalionos/app-api`](app-api.md) as plain JavaScript. It is generated from `packages/app-api/src/transport.ts` (a test keeps it the same), so do not edit it |
| The packer | `bos-pack`, a command of the `battalion-host` crate: the OS's own package writer, beside the package check |

You need Rust (`cargo`) to build `bos-pack` once. Nothing else.

## 1. Copy the starter

```
cp -r templates/plain-app ../my-app
```

Edit `app.json` ([every field](create.md#every-field)): your own `id`, `name`, `publisher` and `version`. `index.html` is the
page (`ui.entry`). `app.js` makes one OS call on load and one per click:

```js
import { frameTransport } from "./bos-frame.js";
const os = frameTransport(window.parent, window, { timeoutMs: 10000 });
const clicks = await os.send("os_store_get", { key: "clicks" });   // the app's own store, no permission needed
await os.send("os_store_set", { key: "clicks", value: (clicks ?? 0) + 1 });
```

`os.send(cmd, args)` reaches any OS call of a page ([the table](app-api.md#calls); ask for its permission in `app.json`).
`os.listen(fn)` gets the OS's events. An answer the OS refuses rejects with its text.

## 2. Package and sign

From a checkout of this repository:

```
cargo build --release -p battalion-host --bin bos-pack           # once: target/release/bos-pack(.exe)
bos-pack --new-key C:\keys\my-app.key                            # once: your key (no password) and my-app.key.pub
bos-pack ../my-app --out ../my-app-out --key C:\keys\my-app.key --base-url https://example.org/my-app/0.1.0/
```

It writes the same files as the template's `package.mjs` ([section 4 there](make-your-own-app.md#4-package-and-sign)):
`<id>-<version>-windows-x86_64.bosapp`, `...-android-aarch64.bosapp` and `...-linux-x86_64.bosapp` (with a `.minisig` each), `feed.json`,
`catalog-entry.json` and `public.key`. Before it writes anything it checks `app.json` with the OS's own manifest check for
each platform, that `ui.entry` is in the folder, every file name with the unpack rules, and (for `android-*`) that the
folder holds no native code.

| Option | Default | |
|---|---|---|
| `--out <dir>` | `out` | Left out of the package when it is inside the app folder |
| `--key <file>` | none | A minisign secret key without a password (`--new-key`, or `minisign -G -W`). Without it, a **throwaway** key signs: fine for a local test, never to publish. A key with a password is refused |
| `--base-url <url>` | `file:` urls of `--out` | Where the files will be served; it goes into `feed.json` and `catalog-entry.json` |
| `--platforms <a,b>` | `windows-x86_64,android-aarch64,linux-x86_64` | One package per platform (the same page) |
| `--channel <name>` | `stable` | The channel name in `catalog-entry.json` |

Exit 0 = packed, 1 = refused (the reason on one line), 64 = bad use. Keep the key: every update must be signed with the key
the first install pinned ([package-and-sign.md](package-and-sign.md#the-author-key-and-the-signature)).

## 3. Install it

In BattalionOS: **Armory**, tab **Installed**, **Install from folder…**, then **Package file…**, and pick
`../my-app-out/<id>-<version>-windows-x86_64.bosapp`. The `.minisig` and `public.key` beside it are read. A key the OS does
not already trust asks first: **Unsigned local app: install it only if you built it.** Confirm, and the app is installed
and marked **Local**. Picking the `--out` folder, or the app folder itself (an unpacked app), works too.
Everything else (reinstall, update, publish) is as in [Make your own app](make-your-own-app.md#5-publish).
