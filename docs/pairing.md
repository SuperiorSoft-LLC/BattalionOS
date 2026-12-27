# Pairing two BattalionOS installs (PAIR series)

Status: design OK'd by the owner 2026-12-13 with the recommended defaults (section 5); PAIR-1 is built (section 6), PAIR-2 is built (section 7), PAIR-3 is built (section 8), SWITCH-1 is built (section 10). Written
as PAIR-0 (Infantry ticket b0949977, read at `battalion-os-integrate` 0751304), brought into this repo by PAIR-1 and checked
against `web-series` 0198039: every file below exists there. Where this page and the code disagree, the code wins.

**Owner direction 2026-12-13: a generic link, files first.** The peer link carries **any** OS capability call, each one
checked against **per-device grants** on the side that serves it. Files (`os_fs_*`) is the only capability turned on in this
series. The **desktop switcher** (open a paired OS as its own desktop) came later on the same link and grants: sections 10
(SWITCH-1, directly) and 12 (SWITCH-2, through the link). Each OS keeps its own apps; nothing syncs apps.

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
  secret and sends `bye` so the other side drops it. If the other side is offline it cannot be told: one that dials is refused (401)
  at its next try and shows "Unpaired on the other side"; one that listens keeps its row until it is unpaired there too. Section 10
  says when the desktops opened there end.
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

**Since built, on the same link: the desktop switcher.** Opening a paired OS as its own desktop is one more capability row
(`desktop`), on unless turned off per pairing: section 10, and section 12 for a computer with no reachable address. The link, the
bearer and the grant check did not change; the paired OS still runs its own apps (nothing is copied or synced).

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

## 10. SWITCH-1: open a paired computer's own desktop (the direct case)

**Owner decision 2026-12-13.** "Have something to toggle between OS desktops, and their Armory etc." and "I'd rather keep them
separate." So the switch opens the **other computer's own real desktop** (its Armory, apps, Files, Settings), signed in as the
person who paired there. Nothing of the two OSes is mixed into one desktop; each keeps its own app set.

- **What the owner sees.** Start > **Computers** (shown once a computer is paired, for a person who holds `os.peers.manage`): "This
  computer" (checked) and each paired computer with its status dot from the link table (never a probe). Picking an online computer
  opens its desktop full-screen inside this window, with **Back to <this computer>** always on top. This desktop keeps running
  underneath; Back shows it again at once. A computer that cannot be opened is greyed with why: "Offline", "Unlock your keystore to
  connect", "Unpaired on the other side", or **"Not reachable directly yet"** (this side does not dial it; SWITCH-2, section 12, now
  opens that one through the link). The same on the
  desktop and in the browser shell; on a phone the view is full-screen like every phone view (no floating window).
- **The grant.** A new capability row, `desktop` (`os_desktop_*`, no changing calls), in `peers::CAPABILITIES`. On a server it is
  **on unless turned off** (a pairing made before SWITCH-1 has no row for it), because only a person who holds `os.peers.manage` (the
  owner by default) pairs, and the desktop opened is theirs. On a desktop or phone it is **off until turned on** (section 15). Settings > Paired computers shows it per pairing as
  **Can open this desktop** (`os_peer_set {grants: {desktop: {on}}}`). Off: the other computer's open answers `permission`, said in
  plain words ("turn on Can open this desktop on <it>").
- **The ticket.** The near side's `os_peer_open {id}` calls `os_desktop_ticket` over the pairing link. The far side checks the grant
  (`Peers::allows`) and the person (`principal_of`: still in the registry, still holding `os.peers.manage`), then mints a **one-time
  ticket** for that person (`Peers::mint_desktop_ticket`: 32 random symbols, only its SHA-256 kept, in memory, `peers.desktopTicketTtlMs`
  60 s, at most `peers.maxDesktopTickets` 16 alive). The near side answers `{url: "<far url>/?ticket=<ticket>", name, expiresAt}`.
  No password is typed and the pairing secret never reaches a page (the ticket is not the secret, and is spent on first use).
- **The trade.** The far gateway's `GET /?ticket=<ticket>` (`signin::desktop_ticket`) spends the ticket on its first try (right,
  wrong or expired) and, when it was right and alive, opens a normal web session for the person it was minted for (method `peer`) and
  redirects to `/`. A wrong, spent or expired ticket shows a short page ("already used or has expired"), signs nobody in and counts
  toward the sign-in rate limit. With login off on the far side the session decides only which window may show the desktop.
- **The cookie.** The desktop is a frame of another site, where a `SameSite=Strict` cookie is never sent. A ticket's session cookie is
  `bos_sid=…; HttpOnly; Secure; SameSite=None; Partitioned; Path=/`: kept only under the near computer's site (CHIPS), so no other
  site's page can use it; the CSRF token and the Origin check still guard every change. Browsers treat `http://127.0.0.1` as secure
  for this, so the loopback test works.
- **An opening ends (PAIR-FIX-1).** The far desktop tells the window around it how it went (`ui/src/remoteReady.ts`, one `postMessage`:
  `ready`, `sign_in`, `address`); the near view believes only its own frame at the address it opened. No `ready` within 10 s: a plain
  message with **Try again** (a new ticket) and **Back to this computer**. `tellsState` in the ticket answer marks a computer that
  does this; an older one gets a note above its desktop instead, since nobody can say whether it is up.
- **Not the desktop's bridge (PAIR-FIX-1).** WebView2 gives Tauri's scripts to every frame, so in the Windows app the far page took
  itself for the desktop and never loaded. The desktop removes the bridge's name in frames (`src/frame_guard.js`) and a framed page
  never uses it (`os.ts` `bridge`): updating either computer is enough. Tauri refuses a frame's calls by origin in any case. The
  desktop's own pages refuse to be framed (`frame-ancestors 'self'`, and `framedByStranger` draws nothing). The far frame is
  sandboxed: it cannot navigate the window, and it is not given clipboard reading (Ctrl+V works).
- **Localhost (PAIR-FIX-1).** `localhost`, `127.0.0.1` and `[::1]` with one scheme and port are one server (sign-in, socket), and a
  link for `http://localhost:<port>` names `http://127.0.0.1:<port>`. Plain http to any other address stays refused.
- **Its apps (PAIR-FIX-1).** An app page says who may frame it (`frame-ancestors`), and the near window is one of its framers. When the
  near computer asks for the ticket it names the origin of its own page (`os_desktop_ticket {page}`, over the link only; it knows it
  itself, the page is not asked). The far side takes exactly one of these and refuses anything else (`peers::page_origin`: parsed,
  rebuilt, and equal to what came in):
  - `http://tauri.localhost` (the desktop app on Windows, Android), `tauri://localhost` (on Linux, macOS);
  - `https://<name or IPv4>[:port]` (a server's page);
  - `http://localhost[:port]`, `http://127.0.0.1[:port]` (a server on the same machine).

  It is kept with the session the ticket opens (`sessions::Row.opener`). That session's `os_app_page` answers an address with
  `bos-in=<token>`, made from the session and the app; the app host adds the origin to that page's header while the session lives and
  is not locked, the pairing exists and its `desktop` switch is on. Any other session or address gets the server's own origins only.
  An app that moves its own frame to a second page loses the field and is not shown there.
  The session itself ends with the pairing too: unpairing that computer, or turning its `desktop` switch off, signs out every session
  it opened here (also through the link) and closes their connections within `web.revalidateMs`; turning it on again needs a new
  opening. Through the link (section 12) the near computer names its window the same way.
- **Signing out on the near computer (SESSION-END-2)** ends what that session opened on the far one, through the link or at the far
  computer's own address, also a ticket not used yet. On the near computer's own screen, where there is no browser session, another
  person signing in there does it; the same person unlocking does not.
  - The near side writes down each opening (`<home>/peers/openings.json`: the SHA-256 of the ticket, the pairing, the person, the hash of
    their session; never the ticket) and at the sign-out sends those names over the link: `os_desktop_end {openings}`. The far side ends
    the sessions that came from those tickets **of that pairing**; a name it does not know, or another pairing's, ends nothing.
  - If the far computer is offline, it is told at the next contact. Until then its session there stays as it was. An opening is kept for
    `peers.openingKeepMs` (8 days, longer than a session lives) and dropped with the pairing.
  - Both computers need this version: an older far one does not know the call and keeps the session until it ends by itself.
  - Unpairing on the near side while the far one is offline cannot be told any more. The far side ends those sessions by itself
    `peers.openerLostMs` (1 hour) after it last heard from the near one, however busy they are (SEC-REVIEW-2); to end them at once, unpair
    there too. A far computer that **dials** ends them as soon as it hears `bye` or its next dial is refused (401), though it keeps the
    pairing's row as "Unpaired on the other side". An older far one keeps them until they run out (7 days at most).
- **Sessions from before LAND-4** that a paired computer opened do not name their pairing, so nothing above could end them. They are
  ended once, at the first start of a server that has SESSION-END-2 (`sessions.rs`); the desktop then asks to be opened again.
- **Who may frame the server's own pages (TUNNEL-APPS-1).** The desktop, sign-in and unlock pages, and every `/v1` answer, carry
  `frame-ancestors 'self'`, plus the one window named above when the request is of a session that window opened (`signin::framers`,
  read from the session at each request; a locked one counts, its window shows the unlock page). Before anyone is signed in that window
  needs to show one thing: a line of text saying that the one-time link was not good, or that the session is over (`signin::ticket_page`).
  Any page may frame that text, since nobody's window is known yet: it has nothing to press or type in. A browser that asks for a page
  for a frame while signed out gets that text too, never the sign-in form; the near window then offers **Try again**. With login off
  the ticket still opens a session, only so that the window is known.
  A near computer from before PAIR-FIX-1 names no window, so it cannot show an updated server's desktop. PAIR-NOW-1: its frame then
  says so (`signin::outdated_page`): "Update BattalionOS on <computer> first, then open this again.", with a Back button. That page signs
  nobody in, any page may frame it, and through the link (where the window is known) it is not needed.
  `packaging/server/pair-versions.spec.mjs` opens one version's server from another version's desktop page.
- **Direct only** (SWITCH-1 alone; with SWITCH-2, section 12, the rest opens through the link). The near side must reach the far side's address: that is the pairing's `url`, known only on the side that dials
  (`side: dialer`). `os_peer_list` marks it `direct: true`. The listener side has no address for the other computer (a PC behind NAT):
  `os_peer_open` answered `not_reachable`; now it does so only while this computer's own Browser access is off.
- **Tests.** `crates/battalion-server/tests/switch.rs` (two homes, a real far gateway with login on): a ticket minted over the link
  trades once for a session of the person who paired (cookie flags, `/v1/session` user and method), never reused, a made-up one
  refused, expiry, the grant off and on again, `not_reachable` on the listener side, `not_found`, `unreachable` with no link, and a
  ticket minted for another person signs in only that person (and nobody once they are gone). `peers.rs` unit tests: the grant
  default and the ticket's single use, expiry and cap. `crates/battalion-desktop/ui/test/switch-1.test.ts`: the menu, switch and back,
  the refusal words, the Settings switch, the call.

**The plan for SWITCH-2 (a computer behind NAT, no reachable URL), as written before it was built; section 12 is what exists.** The near side cannot open the far address, so the far desktop's HTTP and
its `/v1/ws` socket must travel over the peer socket the far side already holds open: (1) a `desktop` capability call that relays one
HTTP request (method, path, headers, body chunks) to the far gateway's own routes, run as the ticket's session, and a stream of
`{event: "ws"}` frames for the page's socket; (2) a near-side local route (`/v1/peer/<id>/desktop/...` on this computer's own gateway or
the desktop's local server) that serves the frame from that relay, so the page's origin is this computer's and the far cookie never
crosses; (3) back-pressure and a per-link cap on relayed bytes (`peers.maxFrameBytes` already bounds a frame); (4) the far listener
side then also offers "Open its desktop" in the menu. The grant, the ticket and the trade stay as they are.

### A paired computer that runs an older BattalionOS

A computer answers a command it does not know with `unsupported` and the text `<cmd> cannot be called by a paired computer`
(`peers::not_callable`). The calling side's link layer (`peerlink::Links::call`) turns exactly that answer into "that computer runs
an older BattalionOS that cannot do this yet. Update BattalionOS on it, then try again", so every command over a link says the same
(the desktop, setup, Files, an app's `peer.call` such as Services); the code stays `unsupported`. Start > Computers names the
computer. Any other refusal is kept as it came. A server cannot be updated over the link yet.

## 11. SITE-3: the `services` capability (served by an app)

- **Row.** `peers::CAPABILITIES` has `services` (prefix `os_services_`, `by_app: true`), off for every pairing until the serving
  side turns it on (`os_peer_set {id, grants: {services: {on, write}}}`; pairing is owner only, so is this). The OS checks `on`
  only; `write` travels with each call and the app refuses its own changing calls.
- **Serving side.** `peerlink::serve_call` hands an app-served call to the installed app whose manifest declares
  `peer.capability` (`peerlink::app_serving`), run for the person who paired (`Supervisors::for_user`), started if stopped:
  `Supervisor::peer_call` = `POST <process url><peer.call>` `{cmd, args, peer, write}` with the per-start token. No app = 
  `not_available` ("no app on this computer serves services"). The app's refusal keeps its code. The app's answer must come
  within `peers.callTimeoutMs` less 2 s.
- **Calling side.** The app's process part sends its capability's calls with `peer.call {peer, cmd, args}` (caps prefix
  `peer.`, permission `peers`, `bos.peers` 1.0.0): only its person's pairings, only commands of the capability its own manifest
  serves; `peer.list` lists the pairings and their link status. Pages do not get `peer.*`.
- **Tests.** `crates/battalion-server/tests/peer.rs` `services_is_off_until_granted_and_is_served_by_an_app`; `peers.rs`
  `site3_tests`; `manifest.rs` `site3_tests`.


## 12. SWITCH-2: open a computer that has no reachable address, through the link

**The case.** The owner's PC sits behind a home router and dials the server (it is the pairing's **dialer**); the server has no
address for the PC. SWITCH-1 left it greyed "Not reachable directly yet". Now the server's Start > Computers shows it with
**"Opens through the link"** and opens it like any other: the PC's own desktop full-screen with **Back to <this computer>**. The two
OSes stay separate; nothing else changes for the owner. Code: `crates/battalion-host/src/peertunnel.rs` (the streams, flow control,
the near sign-in), `crates/battalion-host/src/peerlink.rs` (the frames on the link), `crates/battalion-server/src/tunnel.rs` (the
gateway's two halves).

- **How it travels.** The **near** side (the one showing the desktop, the listener) serves the far desktop on its own gateway at a
  host of its own, `http(s)://peer-<id>.<host>` (the same subdomain scheme as app hosts: `*.localhost` on a PC, a wildcard DNS name
  on a server). Each browser connection to that host becomes one **stream** over the pairing socket the far side already holds open
  (the listener cannot dial the dialer). The far side opens a loopback connection to its OWN gateway for it and pipes the bytes both
  ways, so the page, its assets, `/v1/call` and the page's `/v1/ws` socket all work unchanged: the far gateway sees an ordinary
  request. Frames: `{"tun": "open" | "ready" | "ack" | "end" | "reset", "sid", "o"}` text frames and binary
  `[o][sid u32][bytes]` frames beside the call frames (`v` stays 1: an older side ignores them, and its `os_desktop_ticket` answer
  carries no `gateway`).
- **Limits** (`peers` settings, all named): `tunnelMaxStreams` 32 streams per link each way (`busy` past it), `tunnelWindowBytes`
  1 MiB in flight per stream before the other end acks what it wrote (a slow browser never fills the far side's memory),
  `tunnelChunkBytes` 64 KiB per frame (always under `maxFrameBytes`), `tunnelMaxBodyBytes` 64 MiB per request body (`too_large`
  before anything is sent; a socket is not counted), `tunnelIdleMs` 5 min with no byte either way closes a stream (the far gateway's
  socket pings every `web.pingMs`, so a live desktop is never idle), `tunnelMaxCookies` 64 near sign-ins kept. A link that goes down
  ends every stream on it at once; the next request says "did not answer" at once (no wait). On the near gateway one person's
  streams, of all their links, also count in `web.procMaxPerPerson`, so a few links cannot fill the server (SESSION-END-2).
- **A locked near session** holds its streams: nothing passes to or from the browser until the unlock, and the stream does not end for
  being idle meanwhile, whether something waits on it or not.
- **The near computer's own screen locked (FAR-LOCK-1)** holds every stream of that computer in the same way, whoever opened it: the
  desktop app's window, or a browser signed in through its Browser access. New requests are refused (`locked`) and cost nobody their
  sign-in. The same person's unlock lets all of it go on. Another person's sign-in on the screen ends what the one before had opened in
  the window: nothing that was held comes out. What a lock does to the windows, and where it ends, is section 16.
- **A side that stood still** (a busy machine, one that slept) for a ping or longer pings again before it calls the link dead: it heard
  nothing because it did not listen.
- **The grant and the ticket** are SWITCH-1's: the near side's `os_peer_open` asks for `os_desktop_ticket` over the link (the far
  `desktop` grant, "Can open this desktop", and the person who paired there), and the far gateway trades `/?ticket=` once for its own
  session. The far side also checks the grant and the person for **every stream** (`os_desktop_tunnel`), so turning the grant off
  stops an open tunnel at its next request.
- **The near sign-in.** The address `os_peer_open` answers is `<tunnel host>/_bos/peer/enter?t=<enter>&ticket=<ticket>`. The enter
  token is one-time and short-lived (`peers.desktopTicketTtlMs`, at most `peers.maxDesktopTickets`), minted for the near person, their
  browser session (if any) and that pairing. The gateway trades it once for a `bos_tun` cookie (`HttpOnly; Secure; SameSite=None;
  Partitioned; Path=/`: the desktop is a frame of the near shell, another site) and sends the browser on to `/?ticket=`. Every request
  on the tunnel host needs that cookie, for a pairing still the person's, with the right `os.peers.manage`, and their browser session
  open and unlocked, and this computer's own screen not locked; the cookie is taken out before the request travels (the far side never sees it). A page of any other origin is
  refused (403). Unpairing drops the pairing's sign-ins.
- **The far gateway.** It marks nothing it serves differently, but it must know a request came through its own tunnel: the far side
  adds `x-bos-peer-tunnel: <key>` (a random key made when that gateway starts, never leaving the process; any copy the near side
  sends is dropped). Such a request is let past the `Host` check (its `Host` is the near tunnel host), its `Origin` (still equal to its
  `Host`) counts as allowed, and its app pages are at tunnel hosts of their own (below), so they travel the tunnel too. Proxy headers (`X-Forwarded-*`, `Forwarded`, `X-Real-IP`) are
  dropped. A desktop opened through the link cannot open another computer through the link from inside it (`permission`).
- **Its apps (REMOTE-APPS-1).** Each far app has an address of its own on the near computer, `http(s)://peer-<id>--<app>--<uid>.<host>`, where
  its files and its program are, so an app needs nothing to work here ([remote-apps.md](remote-apps.md)). The near side says it can do
  this with a header beside the app key (`x-bos-tunnel-hosts`, taken out of what a browser sends).
  - `os_app_page` answers that address with a one-time ticket, `?bos-enter=<near>.<ticket>`. `near` is made from the near side's app key,
    the person, the app and the ticket, and checked there; the far side spends the ticket (alive for `desktopTicketTtlMs`) and answers with
    the cookie `bos_app=<near>.<far>` (`HttpOnly`; the two halves described below) and the address without the ticket.
  - The cookie is set `Partitioned` and not: Chromium sends only the second kind with what a service worker asks. No page of another site
    can use it: the `Origin` must be the address itself, and a request that `Sec-Fetch-Site` says comes from another site is refused unless it
    opens a page. Framed only by the far desktop in the near window.
  - The program's address from `os_app_status` is there too, `/_bos/proc/<token>-<near>`, and needs no cookie.
  - `tunnelIdleMs` does not apply to an app's address. It ends and waits as the rest here does.
  - The path form below is for a near or far computer from before this, for `web.linkAppHosts: false`, and for ids too long for one label.
- **Its apps below a path (TUNNEL-APPS-1).** A `sandbox` page has an opaque origin, so its scripts and styles are asked for without any cookie, and
  the near side refused them: the app's window stayed blank. Its address now says who may:
  `/apps/~<near>.<far>/<uid>/<app>/<file>` (the files' addresses are relative to it).
  - `near` is made from a key the near side derives from its `bos_tun` cookie and sends along (`x-bos-tunnel-app`), the person and the
    app (`peertunnel::app_token`). The near side makes it again to check it. `far` is the far session's token for that app
    (`apps::page_token`); the far side checks it. Neither side stores either, and neither gives the cookie away.
  - On such an address the near side takes only `GET` and `HEAD`, also with `Origin: null`, for that one app's files, and sends no
    cookie and no `Referer` on. Every answer says `Referrer-Policy: no-referrer`. No other path takes the token.
  - It is over with the near or the far session, the pairing, or the far `desktop` switch.
  - *Why not a token the near side makes and keeps:* the address is made on the far side, inside its socket, which the near side does not
    read. *Why not an origin per app, as without the link:* since REMOTE-APPS-1 there is one; this is what is left without it.
  - **Its own engine (SESSION-END-2).** `os_app_status` through the link names the app's process part as
    `/apps/~<near>.<far>/<uid>/<app>/_bos/proc/<token>`: the same two halves, and the random token of the far gateway's proxy
    (`procproxy.rs`). All three must be of that person, that app and that far session. The token leads to the address the far OS itself
    started the app on; no request names a port or a host, so this is no way into the far computer's network. The same address sent to
    the far computer without the link is refused.
    - Any method, a request body with a length, and WebSockets pass. The app's own `Authorization` header is carried; cookies and
      `Referer` are not. The page may read every answer and refusal (`Access-Control-Allow-Origin: *`).
    - The limits are the far gateway's for any app call (`web.procCallMs`, `web.procMaxPerPerson`), plus this link's
      (`tunnelMaxStreams`, `tunnelMaxBodyBytes`) and the near person's share. `tunnelIdleMs` does not apply to them.
    - They end with either session, the pairing or the `desktop` switch, and wait while either session is locked.
    - In a sandbox, with or without a link, an engine's answers set no cookie and clear no site data, and carry
      `Content-Security-Policy: sandbox`: they come from the desktop's own host.
    - Both computers need this version. With an older one on either side the app opens and its calls are refused, as before.
  - A `sandbox` page, here and on a server without per-app host names, is told that it has no `localStorage` and `sessionStorage`
    (`pagefiles::NO_STORAGE_JS`): there, only asking for them threw, and the app stayed blank.
- **What it needs.** The far computer must serve its desktop: a server always does; a desktop app only while its Browser access is on
  (else `not_available`: "turn on Browser access on <it>"). The near computer must give the tunnel a host name: on a PC
  `localhost`; on a server `web.appOrigins: subdomain` with a wildcard DNS name (else `not_available`, with the words).
- **Tests.** `crates/battalion-server/tests/switch2.rs` (two homes, the far one dials the near one, both behind real gateways): the
  page, an asset larger than the window, the ticket trade, `/v1/session`, a `/v1/call`, a `/v1/ws` round trip; the enter token once;
  no cookie and another origin refused; a forged tunnel marker at the far gateway; `os_peer_open` through the near gateway; the grant
  off and on (an open tunnel too); a link that goes down (an open socket ends, the next request answers at once); the body cap,
  the stream cap and the idle close. Unit tests in `peertunnel.rs` and `tunnel.rs`. `crates/battalion-desktop/ui/test/switch-2.test.ts`:
  the menu ("Opens through the link"), opening, the refusal words.

## 13. SERVER-SETUP-1: set a paired computer up for a job ("Set up this server for sites")

**The case.** A fresh Linux server got BattalionOS from the installer (`packaging/server/install.sh`, docs/server-install.md) and is
paired with the owner's desktop. On the desktop, Settings > Paired computers > that server > **Set up for sites** shows a checklist
and one **Set up** button: it installs Services on the server from the server's own catalogs, asks the owner "Let this computer
manage sites on <server>?" before it turns on `services` (with changes) for this desktop there, then asks the server's Services
whether Docker answers. The checklist says, in plain words: Services installed, sites allowed, Docker answers, ports 80 and 443 free
(or held by Services' own edge), the server's keystore unlocked (Services keeps site keys there), and whether the server's address is
public (a private one is a note, not a failure: a domain needs a public address in its DNS).

- **The OS's own https address (SERVER-SETUP-2).** `install.sh --domain` runs a front (`bos-front`) on 80/443 so the server can be paired at
  `https://<domain>` before Services exists; `os_setup_check` reports it (`front`: the domain, from `<home>/front.json`) and the ports
  line is then "the OS's own address", not a conflict. Set up installs the edge with the `osRoute` setting; the front steps aside
  (docs/server-install.md, "HTTPS for the OS itself").
- **The grant.** A new capability row, `setup` (`os_setup_*`, `crate::peersetup`), on a server **on unless turned off**, like
  `desktop`, on a desktop or phone **off until turned on** (section 15): only a person holding `os.peers.manage` pairs, and with `desktop` they could already do each step by hand on that
  desktop. Settings shows it per pairing as **Can set this computer up**. One switch: no separate "changes" part.
- **The OS names no job.** `os_setup_check {apps, ports}` reports what it is asked about (installed apps, listening ports read from
  `/proc/net/tcp*` on Linux and left out where they cannot be read, the keystore, `peers.publicUrl`, `publicAddresses` (SERVER-READY-1: what
  a domain must point at; Set up hands them to Services, which otherwise names 127.0.0.1), this pairing's grants);
  `os_setup_install {app}` is `os_install_app`'s body on that computer (its catalogs, its rights, its source rules: a source it has
  not accepted answers `needs_confirm`, accepted on its own desktop); `os_setup_grant {capability, write}` turns on only an
  app-served (`by_app`) capability for the calling pairing. The near side's one command is `os_peer_setup {id, step}` (`check`,
  `install`, `grant`, or `call`: one call of an app-served capability, so the page can ask Services whether Docker answers). What
  "sites" needs (the app id, the capability, the ports, the probe) is one table in the shell page (`ui/src/sites.ts`, used by `sitesSetup.ts`).
- **A setup that broke off is said (SETUP-GAP-1).** While exactly one of Services and the permission is there, or both and the public side is not
  set (`os_services_sites_setup`, Services 0.5.4), a paired server's row says so and its button reads **Finish setup** (`unfinished`,
  `setUpSites` in `ui/src/sitesSetup.ts`). Every step can run again. Services itself refuses the first site until then.
- **A locked keystore is said (SERVER-READY-1).** `os_setup_check` also feeds `ui/src/serverKeystore.ts`: while a paired server's keystore is locked,
  its row and a notice on this desktop say what waits for it (changing a site; the backups go on); the server's own desktop says it too (docs/server-install.md).
- **Tests.** `crates/battalion-server/tests/peer.rs` `setup_checks_installs_and_grants_on_the_paired_computer`; `peersetup.rs` unit
  test (the socket table); `crates/battalion-desktop/ui/test/server-setup-1.test.ts`.
- **Not here.** A fresh server's own `https://` address: pairing needs one (or loopback http), and `bos-server` speaks plain http
  behind a proxy. Until the Services edge also serves the OS's own address, the installer keeps it on `127.0.0.1:8080` and takes
  `--public-url` when HTTPS is already in front (docs/server-install.md, "HTTPS for the OS itself").

## 14. PEER-UPDATE-1: update BattalionOS and apps on a paired computer

**The case.** Settings > Paired computers shows what an online paired server runs ("BattalionOS 0.2.22 · Services 0.5.0") and, when this
computer's own sources have a newer one for that server's platform, **Update** (or **Install**). The owner confirms; the row shows the
download, the transfer, the apply and how it ended. Set up for sites (section 13) sends Services the same way, so the server needs no
catalog that has it; the server's own catalogs stay the fallback.

- **Who trusts what.** The near side picks and sends; the far side decides. It takes a BattalionOS package only when it is signed by the
  OS key its own build carries (or a key pinned after it), and an app package only when signed by the OS key, the installed app's pinned
  key or a key of a catalog it accepted before. Platform and version are read from inside the signed package, so a replayed older one or
  one for another system is refused. Nothing in the protocol names a path or a command.
- **The grant.** Capability `update` (`os_peerupdate_*`, `crate::peerupdate`), **Can update this computer**. One switch, no
  "changes" part. On for a server's new pairings, off on a desktop or phone until turned on (section 15).
- **The calls.** `os_peerupdate_state {apps}`, `_begin {what, version, platform, size, sha256, sigs}` -> `{have}`, `_chunk {id, offset,
  data}`, `_apply {id}`. A transfer is named by the package's sha256 and goes on from `have` after a dropped link. The near side's one
  command is `os_peer_update` (docs/commands.md). Settings, all under `peers`: `updateMaxBytes`, `updateChunkBytes`, `updateResumeMs`,
  `updateWaitMs`, `updatePollMs`, `updateKeepMs` (a package that stopped arriving is deleted after a day).
- **The feed key** for a server's BattalionOS is `linux-x86_64-server` (`linux-x86_64` is the Linux desktop). `make-bundle.sh` makes the
  package, `packaging/server/feed-entry.mjs` signs it and puts it in a `latest.json`.
- **Apply.** `bos-server` cannot change its own program on an `install.sh` server, so it only leaves the checked package and a request;
  `bos-update.path` starts `bos-server update-apply` (root, `crates/battalion-server/src/osapply.rs`), which copies the package out of the
  server's reach, checks it all again, unpacks it beside the running version, stops the server, backs up its data, switches, starts and
  watches `/v1/health`. Not healthy, or cut short by a power loss: the program **and the data** go back (an older BattalionOS refuses a
  home a newer one started on). Files (`BattalionOS Files`, `users/*/Files`), `logs` and `staging` are neither copied nor restored.
  Pairings are part of the data, so they survive both ways.
- **Which servers.** One made by `install.sh`, and the dev loop's container (`devloop.sh`). A plain container image updates with its
  image. A server from before this answers "older BattalionOS" and the row shows the one installer command that updates it.
- **Tests.** `crates/battalion-server/tests/peer_update.rs`, `osapply.rs` unit tests (Linux), `ui/test/peer-update-1.test.ts`.

## 15. SEC-LAND-1: what a paired computer may do without being asked

A server is there to be run from its owner's desktop; a desktop is the owner's own seat. So what a pairing with no grant row means
depends on the computer that **is asked** (`ShellHooks::host_kind`, `peers::grant_of`), not on the other one or on which side dialed:

| Grant, on the computer that is asked | Desktop or phone | Server: new pairing | Server: pairing with no row for it |
|---|---|---|---|
| `files` | on, changes as chosen when pairing | on | off |
| `desktop` (Can open this desktop) | **off** | on | on |
| `setup` (Can set this computer up) | **off** | on | on |
| `update` (Can update this computer) | **off** | on (its own row) | as `setup` |
| `services` | off | off | off |

A row the person set always wins. Pairings made before this keep every switch that was touched; on a desktop, one that never was is
now off, so another computer that opened, set up or updated this one needs its switch turned on once: Settings > Paired computers,
where each switch says in one line what it allows. `os_peer_list` answers every grant as it counts now, so no page guesses.

## 16. FAR-LOCK-1: what a lock covers, and what it cannot

A lock needs login on (Settings > Users). It is this computer's: it says nothing to the other one, whose work goes on.

**On the near computer's own screen** (the desktop app; `crates/battalion-desktop/src/cover.rs`). Every BattalionOS window but the sign-in
is hidden, on every screen: the desktop, with the paired computer's desktop in it, apps' and popped-out windows, terminals, file dialogs
and windows a page opened. No content, app name or notice is left in view, also not on the taskbar; the tray names no app. The sign-in
stays an ordinary window, and the cover does not depend on it: moved, minimized or not there at all, nothing else comes into view.
BattalionOS does not take over the PC's screen, and other programs' windows stay as they are.

| The paired computer's desktop was opened | While locked | The same person unlocks | Another person signs in here |
|---|---|---|---|
| in BattalionOS, through the link | hidden; nothing passes | goes on | ends at once, here and there |
| in BattalionOS, at that computer's own address | hidden. The window behind it keeps its connection: those bytes go straight to that computer, not through this one | goes on | it stays hidden in the first person's own desktop window, which the new person never sees (below); the other computer is told to end it (section 10) |
| in a normal browser, through the link (this computer's Browser access) | nothing passes. **What the browser shows stays readable** | goes on | goes on: it belongs to that browser's own sign-in. Signing out there ends it |
| in a normal browser, at that computer's own address | **the lock does nothing there** | | |

**A normal browser is outside the lock.** BattalionOS cannot hide or hold another program's window. What ends a desktop there:
- opened from this computer's BattalionOS in that browser: signing out of it there ends it on the other computer too (section 10);
- signed in at the other computer's own address: signing out on that page. Nothing done on this computer reaches it.

To leave a PC with such a browser window open, lock Windows itself (Win+L) or sign out in the browser.

**Another person signs in here (LOCK-PERSON-1).** They never see or reach anything of the person before, whose work goes on out of view and
is as it was when they sign in again. Each window says whose it is (`main:sam`, `win-notes-1:sam`; the owner's have no name on them), and
a call from it is answered for that person, not for whoever is signed in. Someone who is not at the screen is treated as while it is
locked. The table per kind is in docs/user-roles.md, "Another person signs in".

**What locks.**
- Lock in BattalionOS (`os_lock`), and each start with login on.
- Windows locking (Win+L, its screen lock, a switch of user), when `login.lockOnOsLock` is on (the default). Windows unlocking does not
  unlock BattalionOS.
- Sleep is not looked at. Where Windows asks for a sign-in after sleep it locks, and BattalionOS with it; where it does not, nothing
  locks. A link that was cut by the sleep is made again, and a desktop open through it is opened again by hand.
- There is no idle lock of the session (`login.lockAfterMs` is not built). The keystore's idle lock locks the keys only: it hides and holds
  nothing.
- Linux and macOS do not tell BattalionOS that they lock.

**Not covered.** The sign-in window names the people who can sign in. A Start menu shortcut of an app is Windows' own.
Somebody else who has *this* computer's desktop open from theirs gets `locked` for every call while this screen is locked; what their window already shows is theirs to lock.

**Tests.** `crates/battalion-server/tests/far_lock.rs` (the screen's lock: both ways in, a page, an app's page, the unlock, another person),
`cover.rs` (which windows wait, what comes back), `commands_frozen.rs` `every_place_that_shows_a_window_asks_the_cover`. Real windows are
checked by hand: no test opens one. LOCK-PERSON-1: `crates/battalion-host/tests/lock_person.rs` (two people at one screen, and on one
server), `cover.rs`, `shell_events.rs`, `terminal.rs`, `crates/battalion-server/tests/signin.rs`.
