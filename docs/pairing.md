# Pairing two BattalionOS installs (PAIR series)

Status: design OK'd by the owner 2026-12-13 with the recommended defaults (section 5); PAIR-1 is built (section 6), PAIR-2 is built (section 7), PAIR-3 is built (section 8). Written
as PAIR-0 (Infantry ticket b0949977, read at `battalion-os-integrate` 0751304), brought into this repo by PAIR-1 and checked
against `web-series` 0198039: every file below exists there. Where this page and the code disagree, the code wins.

**Owner direction 2026-12-13: a generic link, files first.** The peer link carries **any** OS capability call, each one
checked against **per-device grants** on the side that serves it. Files (`os_fs_*`) is the only capability turned on in this
series. It is built so a **desktop switcher** (open a paired OS as its own desktop) can come later on the same link and
grants. Each OS keeps its own apps; nothing syncs apps.

**Owner direction.** "Baby steps first with pairing OSs and connecting the directories." Each install stays its own OS.
Nothing is merged: a paired OS shows up in Files as **its own computer** you can browse. App sync, app-data sync and the
CMS are out of scope.

**In one paragraph.** A paired OS becomes one more **file root** (FS-REMOTE-2 `Roots`), of kind `peer`. Its calls travel
over **one WebSocket that either side can send calls on**, opened by the OS that can reach the other one (the PC dials
the server; a server cannot dial a PC behind NAT). The socket lands on the **gateway** both desktop (Browser access) and
`bos-server` already run, on a new route that takes a pairing secret instead of a browser cookie. Pairing reuses the
phone pairing code and device store. On the far side, a peer's call runs as the person who paired, on **that person's
own Files only**, through the same `ShellApi` path rules as a browser session. Files needs almost no change: its sidebar
already lists roots with a status dot and Retry, and copy between roots already works.

## 1. What exists, and which piece does what

| Existing piece | Where (BattalionOS) | Role in pairing |
|---|---|---|
| Phone pairing (PCREPO-2/8) | `crates/battalion-host/src/pairing.rs` (shared: `PairCodes`, secret format and hashing), `crates/battalion-host/src/armory/pcrepo/pairing.rs` (`Devices`, phone only), `crates/battalion-host/src/armory/pcrepo/tls.rs` (`CertPin`, `PinnedVerifier`) | **Reused**: the one-time code (80 bits, `XXXX-XXXX-XXXX-XXXX`, spent by the first try, rate limited, TTL), the `id.secret` bearer with only `sha256(secret)` stored, revoke. PAIR-1 moved the code and the secret rules into the shared `crate::pairing` module (the phone module re-exports them; phone behaviour and texts unchanged). The pin type is kept for a later PC-as-listener step (Q3). |
| Gateway (WEB-2) + Browser access (UNIFY-WEB-1) | `crates/battalion-server/src/gateway.rs`, `crates/battalion-server/src/ws.rs`; `crates/battalion-desktop/src/browser_access.rs` | **The listener.** New routes `POST /v1/peer/pair` and `GET /v1/peer` (WebSocket). The frame shape is the existing `/v1/ws` one (`{id,cmd,args}` -> `{id,ok,value}` / `{id,ok:false,code,error}`, events `{event,seq,payload}`), used in both directions. |
| `Transport::Remote`, `ShellApi::call`, `caller_path` / `open_for(user_paths)` | `crates/battalion-host/src/shell/cmds.rs`, `crates/battalion-host/src/fs.rs` | **The far side's rules.** A peer call is `Remote`, runs as the pairing person, and resolves paths in that person's Files exactly like the gateway's `/v1/files` and `caller_path` (SEC-ARMORY-PATH) do. No new path code. |
| FS-REMOTE roots (FS-REMOTE-2/3/5, UNIFY-5) | `crates/battalion-host/src/roots.rs`, `crates/battalion-host/src/shell/frame_fs.rs`, `crates/battalion-server/src/files.rs`, Files app sidebar | **The near side.** A `Peer` root has the same `call(cmd,args)` / `watch` as `Remote`, so `os_fs_*`, `os_fs_roots`, cross-root copy, upload/download chunking and the Files sidebar work unchanged. |
| Grants (PAIR-1) | `crates/battalion-host/src/peers.rs` (`CAPABILITIES`, `Grant`, `allows`) | **Per peer, per capability**: what the *other* computer may do *here* (`{on, write}`). The dispatcher (PAIR-2) asks `Peers::allows(peer, cmd)` before running any call; a command no capability covers is `unsupported`, one whose capability is off (or a changing call with `write` off) is `permission`. Only `files` (prefix `os_fs_`, changing calls = `battalion_fs::WRITE_COMMANDS`) is available; a new capability is one more `CAPABILITIES` row, listed `available: false` until its ticket. ACCESS-1 (backlog d3d40f03), the one fs choke point, narrows `files` further when it lands. |
| Not used | `bos-fs-service` container; dial-home (`battalion-services-api/dialhome.rs`) | The fs-service serves one folder with its own token and needs the server to reach the PC. Dial-home relays through WebServices: right for PC to PC across the internet later, too heavy for step 1. |

## 2. What the owner sees

1. **On the server** (any OS the other one can reach: `bos-server`, or a desktop with Browser access on): Settings >
   **Paired computers** > **Pair a computer**. A sheet shows a link `battalion://peer?v=1&e=<https url>&k=<code>&n=<this computer's name>`, the
   code in large type, a QR and a countdown ("Expires in 10:00", Cancel).
2. **On the PC**: Settings > Paired computers > **Add a computer** (also offered in Files' existing "Connect…" dialog as
   "Another BattalionOS computer"). Paste the link, or the address and code. A confirm sheet: "Pair with **droplet-1**
   (https://os.example.com)? You will see its Files as your account there; it will see **your** Files. [Allow changes:
   on] [Pair] [Cancel]".
3. Both sides now list the other: name, status dot (Online / Offline, last seen), Allow changes switch, **Unpair**. The
   server shows a notice "**anthony-pc** paired".
4. **Files** on each side: the sidebar shows "This device", the existing remote folders, then each paired computer with
   a computer icon and status. Click to browse; breadcrumbs start at its name. Open, copy, paste, drag between roots and
   delete work as on a remote folder today. An offline computer is greyed with "Offline · Retry"; a click answers at once.

## 3. The link and the security model

- **Who dials.** The OS that added the link (the PC) dials `wss://<server>/v1/peer` with `Authorization: Bearer
  <peerId>.<secret>` and keeps the socket open (back-off reconnect, `peers.reconnectMaxMs`). The socket carries calls
  **both ways**, so the server browses the PC with no open port on the PC. A browser cannot use the route: a request
  carrying any `Origin` is refused, and the bearer is never a cookie.
- **Keys.** The listener stores `sha256(secret)` only (`<home>/peers/peers.json`: id, name, uid, access, pairedAt,
  lastSeen). The dialer keeps the secret in the host secret store (`keyvault.rs`), never in `os.json`, never in an answer,
  error or event, never in a page (the FS-REMOTE "page never holds a token" rule). The listener is checked by TLS: a real
  certificate behind the existing Caddy edge. `http://` is allowed only on loopback (the same rule as `roots.rs`
  `check_url`), which is what the two-sandbox test uses.
- **Default reach.** A peer call runs as **the person who paired on that side**, `Transport::Remote`, label `peer:<id>`,
  and may run only the calls its grants allow. In this series that is the `os_fs_*` file commands on that person's own
  Files (`root` forced to `local`). Nothing else: no apps, no settings, no terminal, no other person's Files, and no hop to
  that OS's own remote roots or peers (owner decision 4). The `files` grant's `write` off ("Allow changes" off) makes the
  changing commands answer `permission`. Rights: pairing needs the right `os.peers.manage`, owner only by default (role
  data, not code). A pairing and its peer root are listed only for the person who paired.
- **Revoke.** Unpair on either side deletes the record and closes the socket at once; the dialer also deletes its
  secret and sends `bye` so the other side drops it. If the other side is offline it stays listed as "Unpaired by you,
  waiting" until it reconnects and is refused (401), and then it shows "Unpaired by the other computer".
- **Offline, no hang.** Root status comes from the link table in memory, never a probe, so `os_fs_roots` never waits.
  No live link = `unreachable` at once. A live link times out per call (`peers.callTimeoutMs`, default 30 s like roots).
  A ping every `peers.pingMs` (15 s); two missed = offline, and pending calls fail with `unreachable`.

**Trade-offs recorded.** (A) One two-way socket on the gateway (**chosen**): works through NAT, reuses the gateway's
listener, TLS edge and frame shape. (B) Each OS runs an HTTPS listener and both dial: needs the PC reachable from the
server (NAT, firewall), so it fails the main case. (C) A `bos-fs-service` per machine: a second process and token, one
folder rather than the person's Files, and the same reachability problem. (D) Relay through WebServices dial-home:
works anywhere, but adds a third party and an account to a local feature; it can come later as another way to carry the
same socket. Listener on the gateway rather than the phone-pairing HTTPS server: that server does not run on `bos-server`,
and pinning breaks behind Caddy.

**Expensive to reverse.** (1) The `/v1/peer` wire and the `battalion://peer` link: OSs of different versions must keep
talking, so `hello` carries `v` from day one. (2) "A peer acts as the pairing person, on their Files only": widening it
later is a policy change, and narrowing it breaks what people already rely on. (3) "The peer secret never reaches a
page": once apps held it, it could not be taken back. (4) `kind: "peer"` in `os_fs_roots` becomes part of the app
contract (additive; apps that do not know it treat it as remote).

## 4. Smallest build plan

| Ticket | Size | What |
|---|---|---|
| PAIR-1 | M | **Built.** Host: shared `pairing` module (moved from pcrepo, phone tests unchanged), `peers.json` store, settings `peers.*`, right `os.peers.manage`, the generic grant model (files only), commands `os_peer_pair_start`/`_cancel`, `os_peer_add`, `os_peer_list`, `os_peer_set {name, grants}`, `os_peer_remove` (commands.md, capabilities, commands_frozen). |
| PAIR-2 | M | **Built** (section 7). The link: gateway `POST /v1/peer/pair` and `GET /v1/peer`; the two-way frame dispatcher; dialer (reconnect, ping, bye); the far side's principal; every call through `Peers::allows`. |
| PAIR-3 | S | **Built** (section 8). `Peer` root in `Roots` (call and watch over the link, status from the link table, per-person listing); `/v1/files` and upload over a peer root. |
| PAIR-4 | M | UI: shell Settings > Paired computers (sheets above); Files app (battalionos-files): computer icon for `kind: "peer"` and "Another BattalionOS computer" in Connect. |
| PAIR-QA | S | One real-window run, section 5. |

**Tests.** Automated: two `ShellApi` hosts and an in-process gateway on port 0 (temp homes on C:): pair; list/read/write
both directions; wrong, spent or expired code; revoked bearer refused and its socket closed; `Origin` refused; a path
that leaves the root, another person's Files, `root` other than `local`, and a non-file command all refused; Allow
changes off; kill the listener and see `os_fs_roots` answer `unreachable` within one ping window and a call fail with
no wait; secret absent from `os.json`, answers and events. Real window (PAIR-QA): the desktop QA build on a sandbox home
plus `devloop-bos` (`packaging/server/devloop.sh`, Docker on `127.0.0.1`), both sandboxed, never the owner's home and
never D:. Browse, open and copy each way; stop the container and see Offline with no hang; unpair from each side.

## 5. Owner questions (default in brackets). Answered 2026-12-13: every default, as written

1. What a new pairing may do: [read and write the pairing person's own Files] or read-only first.
2. Who may pair: [owner only, the `os.peers.manage` right can be given later] or every user for their own Files.
3. PC to PC on a LAN, or a server that dials the PC: [not in step 1; next step adds pinned TLS on the desktop listener,
   reusing the phone pairing certificate] or include it now (+1 ticket, M).
4. Chaining (reach the other OS's own remote folders or its peers): [no].
5. Name shown for a computer: [the other OS's device name, renamable on your side].
6. Code lifetime: [10 minutes, the same default as the phone code, as setting `peers.pairCodeTtlMs`].

**Later, on the same link: the desktop switcher.** Opening a paired OS as its own desktop is one more capability row (the
shell's window and app calls), off by default and turned on per device in its grants. The link, the bearer and the grant
check do not change; the paired OS still runs its own apps (nothing is copied or synced).

## 6. What PAIR-1 built (code: `crates/battalion-host/src/peers.rs`, `crates/battalion-host/src/pairing.rs`)

- **Store.** `<home>/peers/peers.json` `{schema: 1, peers: [{id, name, remoteName, side, uid, url?, hash?, alg?, grants,
  pairedAt, lastSeen?}]}`. `side` is `listener` (it showed the code; keeps `sha256(secret)`, `alg: sha256`) or `dialer` (it
  entered the code; keeps the listener's `url`). Both sides use the id the listener made (`p` + 11 symbols).
- **Secrets.** The listener writes only the hash. The dialer puts the secret in the pairing person's keyvault, OS scope
  `os/peers/<id>` (`KeyVault::os_scope`; no app reaches it), never in `os.json`, `peers.json`, an answer or an event.
  `os_peer_add` refuses with `no_vault` / `locked` **before** it sends the one-try code.
- **Settings** (`os.json` `peers`): `pairCodeTtlMs` 600000, `pairAttemptsPerMinute` 5, `callTimeoutMs` 30000, `pingMs`
  15000, `reconnectMaxMs` 60000 (the last two are for PAIR-2), `publicUrl` (the address put in the link), `name` (empty = the
  device name).
- **Link.** `battalion://peer?v=1&e=<listener url>&k=<code>&n=<listener name>` (`n` is optional: it lets the confirm say "Pair with <name> (<url>)?" before pairing; an address-and-code add shows the address, and the name after). `e` is `https://...`, or `http://` on 127.0.0.1 / [::1] only.
  A link with a newer `v` is `unsupported` ("update this computer").
- **Commands** (all shell-only, right `os.peers.manage`; docs/commands.md): `os_peer_pair_start {url?}`,
  `os_peer_pair_cancel`, `os_peer_add {link | url+code, allowWrite?}`, `os_peer_list`, `os_peer_set {id, name?, grants?}`,
  `os_peer_remove {id}`.
- **For PAIR-2** (host API, tested): `Peers::accept(code, remoteName, now)` is the body of `POST /v1/peer/pair` (answer
  `{v: 1, id, secret, name}`; a refusal `{error}` with `PairError::peer_message`, 401, or 429 for `TooMany`);
  `Peers::authenticate(bearer)` checks `GET /v1/peer`'s `Authorization: Bearer <id>.<secret>` (listener records only);
  `Peers::dialer_bearer(vault, id)` gives the dialer its bearer; `Peers::allows(id, cmd)` gates every call; the peer's `uid`
  is the principal its calls run as. Open point for PAIR-2: the dialer reads its secret from the keyvault, which locks
  (`keystore.lockAfterMs`); a link that must come back after a restart or a lock needs the secret read while unlocked and
  held in memory for the link's life, or an owner call on where an always-on secret lives.

## 7. What PAIR-2 built (code: `crates/battalion-host/src/peerlink.rs`, `crates/battalion-server/src/peer.rs`)

- **Routes** (the gateway: bos-server and the desktop's Browser access run the same one). Machine to machine: a request that
  carries any `Origin` is refused (403), no cookie is read.
  - `POST /v1/peer/pair` `{v, code, name}` -> `{v: 1, id, secret, name}` (`Peers::accept`: every try spends the code). A
    refusal is `{ok: false, code, error}` with `PairError::peer_message`: 401 (`sign_in`), 429 (`rate_limited`) for too many tries.
  - `GET /v1/peer`, `Authorization: Bearer <id>.<secret>` -> the link's WebSocket (`Peers::authenticate`, listener records
    only). An unknown bearer is 401: the dialer marks the pairing `unpaired` and stops.
- **The socket** carries calls **both ways**, opened only by the dialer. Text frames: `{hello: {v: 1, name}}` from each end
  first; a call `{id, cmd, args}` (ids are per direction), its answer `{id, ok: true, value}` / `{id, ok: false, code, error}`;
  `{bye: true}` when that end unpaired. A newer side keeps speaking v1.
- **Serving a call** (`peerlink::serve_call`): `Peers::allows` first; then `root` / `toRoot` other than `local` is refused
  (`permission`, no chaining), and so is anything no capability covers (`unsupported`: peers, settings, apps, terminal);
  then it runs as the person who paired on this side (`Transport::Remote`), on **their own Files** (`fs::open_for` of their
  scoped home: a path that leaves the root is refused there). A person no longer in the registry, or no longer holding
  `os.peers.manage`, is refused. `os_fs_roots`, `os_fs_watch` / `_unwatch` and `os_fs_cancel` answer `unsupported` until
  PAIR-3 (a watch needs events over the link; listing roots would chain).
- **Liveness** (`peerlink::Links`, in memory): a WebSocket ping every `peers.pingMs`; no frame for two pings = offline, and the
  calls waiting on it fail `unreachable`. No live link: `Links::call` answers `unreachable` at once; on a live link it waits at
  most `peers.callTimeoutMs` (`timeout`). Unpair on either side (`os_peer_remove`) sends `bye` and closes the socket at once.
  A gateway that stops (Browser access off) closes the sockets it accepted without `bye`; the dialer retries.
  `Links::reconnect(id)` drops a socket without unpairing (for PAIR-3's Retry).
- **The dialer** (started at boot: `ShellApi::start_peer_links`, and at once after `os_peer_add`): one thread per dialer
  pairing, backoff from `peers.reconnectMinMs` doubling to `peers.reconnectMaxMs`. `https` over TLS with the web roots,
  `http` only on loopback.
- **The secret after a restart (PM default for PAIR-1's open point; owner may change it).** The dialer reads its secret from
  the pairing person's keyvault only while it is unlocked, then keeps it in memory for the life of the process. After a
  restart the link waits with status `locked` until that person unlocks their keystore. Nothing stores it anywhere else.
- **Settings** added to `peers`: `reconnectMinMs` 1000, `pollMs` 50 (a link's read wait), `maxCallsPerLink` 16,
  `maxFrameBytes` 16 MiB.
- **For PAIR-3**: a `Peer` root calls `ShellCore::peer_links.call(id, cmd, args)` (errors are `peerlink::CallError`, the
  far side's code and text) and takes its status from `peer_links.status(id)` / `is_online(id)`; watch over the link and a
  status event for the Files sidebar are still to build.

## 8. What PAIR-3 built (code: `crates/battalion-host/src/roots.rs` `Peer`, `crates/battalion-host/src/peerlink.rs`)

- **The root.** `Roots::with_peers(peers, links, uid)` adds the person's own pairings (only theirs) as roots of `kind: "peer"`
  after the remote ones: `id` = the pairing id, `label` = the name on this side (`os_peer_set {name}` renames it), `trash: false`,
  `status` from `Links::status` (memory, never a probe), `writable` from the far side's hello. `Target::Peer`; `Peer::call` goes
  through `Links::call` (no link: `unreachable` at once, with a `locked` / `unpaired` text when that is why). The far side's
  refusals keep their code when a page knows it (`fs.schema.json` `FsErrorCode`), else `io`, with its text.
- **Used by** `os_frame_fs` (every `os_fs_*` with `root`), the cross-root copy and move (`xfer::End for Peer`, so `os_fs_cancel`
  of the calling host stops it), and the gateway's `/v1/files` and `/v1/upload` (`?root=`).
- **Watch over the link.** The far side serves `os_fs_watch` / `os_fs_unwatch` on the pairing person's Files (a watch table per
  socket, looked at every `fs.watchPollMs` of that person, gone when the socket closes) and sends each change as
  `{event: "fs", payload: {watch, path, change}}`; the near side hands it on as `os://frame-fs-changed` with `root`. `os_fs_roots`
  and `os_fs_cancel` stay `unsupported` across the link (no chaining; a cancel belongs to the host that runs the copy).
- **Grants on the near side.** The hello now carries `files: {write}` (what the other computer may do here) and is sent again when
  `os_peer_set` changes the grants; the other side shows it as `writable`. `v` stays 1 (the field is additive; an older side ignores it).
- **Status and Retry.** `Links::on_status` is told every real change; the shell sends `os://frame-fs-changed` `{id, root, status}` to
  the apps of that person that listed roots (frames get `os_fs_root_status`; `bos.fs.onRootStatus`). Retry is
  `os_fs_roots {retry: <id>}` (no new command): `Links::reconnect` drops a live socket, and a dialer waiting out its backoff dials
  at once.
- **Tests**: `crates/battalion-server/tests/peer.rs` (6 more): the root in Files both ways (browse, read, copy, move, write,
  delete), per-person listing, changes off on the far side (writes refused, `writable` false), a watch across, offline (event,
  `unreachable` at once) and Retry, `/v1/files` and `/v1/upload` over a peer root.
- **For PAIR-4** (UI): Files (battalionos-files) draws `kind: "peer"` with a computer icon and `status` (greyed "Offline · Retry"
  calling `bos.fs.roots({retry: id})`, `bos.fs.onRootStatus` to update at once), a read-only badge when `writable` is false, and
  "Another BattalionOS computer" in Connect; shell Settings > Paired computers (section 2). Not built here: a watch does not survive
  a reconnect (the page opens it again on the `online` status event), and the near side does not cancel a same-root copy running on
  the far side.

## 9. What PAIR-4 built (UI only; no new OS command)

- **Shell, Settings > Paired computers** (`crates/battalion-desktop/ui/src/PeersSettings.tsx`, `peers.ts`; desktop, browser and
  phone, the same section of the Settings sheet). The pairings with a status dot (Online, Offline, Connecting, Keystore locked,
  Unpaired on the other side) and "Last seen"; **Pair a computer** (`os_peer_pair_start`: the link, the code in large type, a QR of
  the link (else of the code) and the countdown; Cancel = `os_peer_pair_cancel`; the sheet closes when the other side pairs);
  **Add a computer** (paste the link, or the address and code, then a confirm "Pair with <address>?" with Allow changes on, Pair =
  `os_peer_add`); a locked or missing keystore, a refused code and an unreachable address are said in plain words. Rename and
  Allow changes (`grants.files.write`) are `os_peer_set`; Unpair asks first, then `os_peer_remove`. A person without
  `os.peers.manage` sees "Only the owner of this computer pairs it with other computers." The list is read again every 5 s.
- **Files** (battalionos-files, branch `pair-4`): a peer root is a computer with its status; offline is greyed "Offline · Retry"
  (`bos.fs.roots({retry})`); `bos.fs.onRootStatus` updates it at once and the open folder is listed and watched again on `online`;
  a read-only badge when `writable` is false; "Connect…" > "Another BattalionOS computer" points to Settings > Paired computers
  (an app cannot open shell Settings; that would need a new command).
- **Tests**: `crates/battalion-desktop/ui/test/pair-4.test.ts`; battalionos-files `test/peer.test.ts`.

## PAIR-FU follow-ups (from PAIR-QA)

- **Unpair on the other side.** On `bye` the **listener** drops its record at once (Settings and Files, with its grants). Only a
  dialer keeps the row, as "Unpaired on the other side" (it got `bye`, or its bearer was refused with 401), so the person sees
  why and removes it.
- **Last seen.** Any frame or pong of a live link marks the record seen (memory); the file is written at most every
  `peers.lastSeenSaveMs` (60000). A row shows "Online now" while online, else "Last seen <relative>".
