<!-- SPDX-License-Identifier: MPL-2.0 -->
# What an app must do to run remotely: nothing

An app is written as for any web host. It is opened on its own computer, from a paired computer through the link, or in a browser at a
server's address, and it can't tell which. If something works in one of the three and not in another, that is a fault of BattalionOS and
is fixed there, never in the app.

**One address.** Each app has an address (a web origin) of its own. Its page's files are there, and everything that isn't one of them is
answered by the app's own program: `/api/...`, a POST, a socket on `/ws`, a download, a page the program makes. `/` is the app's page.

| Opened | Its address |
|---|---|
| on its own computer, in BattalionOS | `http://127.0.0.1:<its port>` |
| in a browser at a server | `https://<app>--<person>.<server>` |
| on a paired computer, through the link | `https://peer-<pairing>--<app>--<person>.<that computer>` (`http://….localhost:<port>` on a PC) |

So these work as they're written, with no BattalionOS call, setting or path: addresses that start with `/`, `location.origin`, `fetch`, forms,
redirects (also to the full address), cookies (the program's and the page's), `localStorage`, IndexedDB, WebSocket, server-sent events,
uploads, downloads, service workers.

**What the program hears** is the same from everywhere: `Host` and `Origin` name the app's address on its own computer, so what compares
the two agrees. It hears its own cookies and none of the OS's.

**Who gets in.** The address alone lets nobody in; the address the desktop opens carries a one-time ticket that is traded for a cookie of that
address before the app's first script runs (`crates/battalion-server/src/apphost.rs`). It is over with the session on either computer, the
pairing, or the far computer's "Can open this desktop". One app can't read another's page data (`localStorage`, IndexedDB): they are
different origins, and a request from another origin is refused, also one a browser sends with cookies. At a server and through the link
each app has its own cookies too. On its own computer it doesn't: all apps are at `127.0.0.1`, and a browser doesn't keep cookies apart by
port, so one app's cookies are sent to the others and can be read there unless they are `HttpOnly`. At a server's own address the page's
files (not the program) can be read without signing in, as before.

## What still doesn't work

The same everywhere, also on the app's own computer:
- A script written into the page (`<script>…</script>`, `onclick="…"`) or loaded from another site, and `eval`: the page's policy lets only
  its own files and code the page makes itself (`blob:`) run. Calls to another site need `ui.connect` in the manifest.
- A page that the program makes keeps a cookie set by `document.cookie` only if it says `SameSite=None; Secure` itself: the app is shown in a
  frame. Cookies the program sets, and those of the page's own files, are taken care of.
- The browser's cookie rules apply to a frame: one that blocks other sites' cookies altogether doesn't send any with what a *service worker*
  asks. Chrome and Edge do by default (measured with 159).
- `/favicon.ico` is the OS's, and `/_bos/...` belongs to the OS.

Only when it's opened in a browser or through the link:
- An address the program writes into a page or an answer from `Host` (`http://127.0.0.1:…/x`) points at the computer the browser is on. In a
  `Location` it's put right. Write `/x`.
- `fetch(…, { credentials: "omit" })` to the app's own address is refused (401): the cookie is what lets it in. The program's address from
  `os_app_status` works without it.
- A service worker's script must be one of the page's files, not made by the program.
- Through the link, one request may carry at most `peers.tunnelMaxBodyBytes` (64 MiB) and needs a `Content-Length`; a computer's link carries
  `peers.tunnelMaxStreams` (32) connections at once, so an app with many open event streams uses them up.
- A program that is silent for `web.procCallMs` (10 minutes) is given up on. A socket isn't.
- Another program of the app on a port of its own is on the far computer, and the page can't reach it. Put it behind the app's own program.

Where an app gets no address of its own, and is a sandboxed page below a path as before (no cookies, no browser storage, no addresses that start
with `/`):
- a server without a wildcard DNS name (`web.appOrigins: sandbox`), or one opened at an IP address; it can't show a paired computer at all;
- either computer runs a BattalionOS from before this, or the near one has `web.linkAppHosts: false`;
- the app's and the person's ids are together longer than 42 characters (the whole name is one host label, so a server's wildcard
  certificate covers it).

An app that knows the path form (it takes its program's address from `os_app_status`) works in both.

## Why an address and not rewritten paths

1. Only what the OS can read can be rewritten. An address put together in JavaScript, in a socket or in an answer stays wrong.
2. Apps below paths of one host share its cookies, storage and workers. They had to be sandboxed, and a sandboxed page has none of these.
3. With an origin each, the browser itself keeps apps apart.
4. Nothing in the app's files or answers is changed for it.

## The test

`fixtures/ordinary-app` is a web app with no BattalionOS code in its page or its server. It isn't changed to make a test pass.
- In the normal test run: `crates/battalion-desktop/tests/remote_apps.rs` (its own computer) and `crates/battalion-server/tests/remote_apps.rs`
  (a server; the link; who its address lets in), all with one list of checks, `crates/battalion-server/tests/ordinary/mod.rs`.
- In a real browser, with the real desktop, also for any other app's package: `node scripts/remote-apps/run.mjs` (its first lines say how).
