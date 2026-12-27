# COLL-SYNC-1: OS collection sync between paired devices (design)

Status: **design only** (Infantry ticket af6691be, phase 1). No code is changed by this page. Base read: `integ-6`
`d7e14ef` (the 0.2.20-dev.1 line the owner runs) and Calendar `e72941d` (0.3.1). Where this page and the code disagree
later, the code wins.

**The owner's go (2026-12-08):** "yeah do it". The problem it fixes: the phone Calendar never shows the PC's events, and
the PC never sees the phone's.

**In one paragraph.** An app declares the collections it uses in `app.json` (`"collections": {"events": {...}}`). The OS
then keeps a **replica** of each declared collection on every paired device, in the same `Collections/<slug>/records/<id>.json`
layout `@battalion/crud` already uses, so an app reads and writes it exactly as today and works offline. The OS tracks every
record's revision, moves changes both ways over the existing pinned-TLS pairing link (the PC is the hub, the phone always
dials), and never overwrites a record that changed on both sides: it keeps both versions and asks the person to pick, the
BLOG-SYNC-1 way. Deletes travel as tombstones and the last version is kept, so nothing is lost. Nothing syncs until the
person allows it, per app and per collection, inside BattalionOS on both devices. The OS knows no app: Calendar is only
the first app that declares a collection.

## 0. What exists, and what this design reuses

| Piece | Where | How this design uses it |
|---|---|---|
| The shared collection layout | `docs/crud/DESIGN.md` section 5; `packages/crud/src/stores.ts` `fsStore` | The replica **is** this layout. One JSON file per record, `collection.json` beside the records, atomic `os_fs_write`, `os_fs_watch`. Apps keep `fsStore` unchanged. |
| The app-store layout of crud | `stores.ts` `appStore`: keys `crud/<slug>/<id>` | The migration source (section 6). It is a contract of the OS-served crud SDK (CRUD-7), not of one app, so the OS may read it generically. |
| BLOG-SYNC-1 model | `battalion-blog` 42d780b, `Dev/proposals/blog-sync-1/DESIGN.md` | The two interfaces (a local store and a remote collection), revisions `<gen>-<hash>`, the per-record decision table, tombstones, bases kept per remote, conflicts that keep both sides and wait for a pick. Ported to Rust in the OS (section 3); the TS code is not reused. |
| pcrepo pairing | `crates/battalion-host/src/armory/pcrepo/` (server, PC side) and `armory/pcsource.rs` (client, phone side) | The transport. Same pinned TLS 1.3, same `Authorization: Bearer <deviceId>.<secret>`, same per-device rate window, same peer filter. New routes under `/v1/collections` (section 4). |
| PC-TAILNET-1 overlay endpoints | `pcrepo/mod.rs` `endpoints()`, `pcsource.rs` endpoint refresh from `/v1/hello` | Off-LAN reach. The sync client goes through the same `pc://<id>/v1/...` fetch, so it tries LAN then overlay addresses with no new code. |
| PUSH-1 notices | `pcrepo/notices.rs`, Android `PcNotices.kt` (WorkManager every 15 min; opt-in 60 s service) | The wake-up. The PC queues a `pc.collection` notice when a granted collection changes; the phone's existing notice poll then runs a sync. No new background channel. |
| REMOTE-APPROVE-1 approvals (CM-B8 phone approvals) | `pcrepo/approvals.rs` (signed answers with the phone's device key) | The PC-side consent can be answered on the phone with the same signed-answer path, a new request kind beside "install" (section 5). |
| FS-API-AND-1 phone file API | `crates/battalion-android/src/lib.rs:73-74` registers `os_frame_fs` | Made reachable from pages, but only inside declared collections (section 2.3). Today the shell drops it: `crates/battalion-desktop/ui/src/AppFrames.tsx:163` `fs: phone ? undefined`. |
| Phone file root | `crates/battalion-fs/src/lib.rs:77,228` `PHONE_ROOT_NAME` (`<app data>/BattalionOS`) | Where the phone replica lives. |
| Permission per call | `crates/battalion-desktop/src/frame_calls.rs` `permission_for` / `require` | Gains a path scope for collection access (section 2.3). |
| Manifest `optionalPermissions`, `requires`, `engines` | `crates/battalion-app-api/src/manifest.rs` | How Calendar declares the new field without breaking an older OS (section 7). |

**Not reused, on purpose.** The CAL-SYNC-1 prototype (BOS `cal-sync-1` e81b068, Calendar `cal-sync-1` 449d43b) made the
PC's whole Files root a file root of the phone. It stays reference only: `files.read` reaches all of `BattalionOS Files`,
including `Dev/local-repo/keys/`. Nothing in this design serves a path; it serves records of a granted collection.

**Overlap check (owner rule, no redo).** No ticket, branch or code adds a manifest `collections` field, a replica, a sync
journal or `/v1/collections` routes (searched the board, the archive, `git log --all`, and the manifest). FS-REMOTE
(roots over HTTP) serves files live, it does not replicate. BLOG-SYNC-1 is client-side TS for one app against Starbase.
This design builds on both and changes neither.

## 1. Options weighed

| Option | For | Against | Verdict |
|---|---|---|---|
| **A. PC as a file root of the phone** (the prototype) | Small; works for any app at once. | Exposes a filesystem, not data (the key under `Dev/`). No replica: the phone is empty away from the PC. Each app re-does offline, conflicts and merge. Coarse consent. | Rejected (gap list 3ee2a0d5, section 6). |
| **B. Each app syncs itself** (BLOG-SYNC-1 per app) | No OS change. | Every app re-implements transport, pairing, consent; pages cannot reach the pairing link or the keystore; pages have no background timer. Breaks "apps register data, the OS connects them". | Rejected. |
| **C. OS collection sync, replica = the existing record files** | Apps unchanged (`fsStore`); agents and other apps keep writing the same folder; offline by construction; per-collection consent; one engine. | The OS must detect edits made straight in the folder (scan + hash), and keep its bookkeeping outside the folder. | **Chosen.** |
| **D. OS collection sync, replica = a new OS database + a new `os_coll_*` page API** | Rev-aware writes, a native change feed, no scan. | Every app and crud needs a new store adapter; agents and scripts lose the plain folder; two copies of truth on the PC during migration. | Rejected for v1. The engine's local-store trait keeps D possible later (one new adapter). |

**Topology.** Hub and spoke: the PC is the hub (it already runs the pairing server), each phone dials it. Two phones
sync through the PC. Peer-to-peer phone sync is not designed (no server runs on Android: `pcrepo/mod.rs:40`).

## 2. The abstract core: apps declare, the OS brokers

### 2.1 The manifest field

```json
"collections": {
  "events": {
    "title": "Calendar events",
    "access": "readwrite",
    "sync": true,
    "definition": "events.collection.json"
  }
}
```

- Key = the collection slug (the same `safe_name` rule as everywhere: lower-case letters, digits, `-`, at most 64).
  It names `Collections/<slug>/`. Two apps that declare the same slug share one collection and one sync, exactly as Notes
  and Workbench share `Collections/notes` today.
- `title`: what every consent line shows ("Calendar events"). Required.
- `access`: `read` or `readwrite`.
- `sync`: the app would like this collection on the person's other devices. It only lets the OS **offer** sync; the
  person decides (section 5). Default `false`.
- `definition`: optional path in the package to the crud collection definition. The OS writes it as
  `Collections/<slug>/collection.json` only when none is kept (the crud rule: written when missing, never replaced).
- Validated at install by `battalion-app-api` (unknown keys refused, as for `actions`). An OS older than this field never
  reads it (the field is new, so an older OS ignores it; section 7 covers the permission side).
- The OS names no slug anywhere in its code. `events` appears only in Calendar's `app.json`.

### 2.2 The OS-side registry

The host builds, from the installed manifests, `collection slug -> {title, declaring apps, access per app, syncWanted}`.
It is recomputed on install, update and uninstall. Uninstalling the last app that declares a slug stops offering its sync
and **deletes nothing** (the folder and the replica stay; the person can still open them in Files).

### 2.3 Scoped page access (the security fix)

A declared collection grants the page `os_fs_*` calls **only under `Collections/<slug>/`** for its declared slugs, with
`access` deciding the write side. This is a path scope in `frame_calls.rs` (a call outside the scope is refused with
`[permission]`), checked after `battalion_fs::check_rel` so `..`, links and junctions are already ruled out. It holds on the
desktop and on the phone. On the phone, `AppFrames.tsx` routes a page's `fs` call to the phone host's existing
`os_frame_fs` **only for an app that declares collections**, and the phone host enforces the same scope (it never serves the
rest of the phone root to pages until a later, separate decision).

So Calendar no longer needs `files.read`/`files.write` (the whole root). It keeps `files.user` (the person's own
pickers, for `.ics` import and export).

## 3. Replica, revisions and the engine

### 3.1 Where things live

```text
Records (the replica, what apps read):
  PC     <fs.root>/Collections/<slug>/records/<id>.json            (default C:\Users\<you>\BattalionOS Files)
  Phone  <app data>/BattalionOS/Collections/<slug>/records/<id>.json
OS-private bookkeeping (never visible to pages, not under the Files root):
  <home>/sync/collections/<slug>/heads.json        {id: {rev, parentRev, hash, deleted, at}}
  <home>/sync/collections/<slug>/journal.jsonl     PC only: {seq, id, rev, deleted}  one line per head change
  <home>/sync/collections/<slug>/revs/<id>/<rev>.json   kept versions (history, conflict sides, the last version before a delete)
  <home>/sync/peers/<peerId>/<slug>.json           per link: {bases: {id: rev}, cursor, lastSync, conflicts: {id: {...}}}
  <home>/sync/consent.json                         per device, per collection: {state, by, at}
  <home>/sync/migrations.json                      section 6: what was copied, once
```

Keeping the bookkeeping outside `Collections/` means no app, agent or bad record can corrupt it, and the folder stays
exactly the crud layout.

### 3.2 Revisions

- `rev = <generation>-<hash16>`: generation = parent's + 1; hash = the first 16 hex of SHA-256 (the crate already uses
  `sha2`) over the canonical JSON (sorted keys, no spaces) of the record **without** `updatedAt`, plus `deleted` and
  `parentRev`. Deterministic on both devices. Leaving `updatedAt` out lets the same edit made on both sides converge
  instead of conflicting. (`updatedAt` is a field of the crud record contract, not of an app.)
- Edits are found lazily, the BLOG-SYNC-1 way: a **scan** hashes each record file and compares it with its head. A
  difference is a new local rev (parent = the old head). A file gone with a live head is a tombstone rev. So a write by
  Calendar, by another app, by an agent action or by hand in Files is versioned the same.
- Scans run on an `os_fs_watch`-style host watch of each synced folder (debounced), on every sync, and at OS start. A scan
  of N records reads N small files; the record count and size limits are settings (section 3.5).

### 3.3 Two-way sync (the decision table)

The phone runs the engine; the PC is the remote collection with a revision check and a change journal. Per record, with
L = the phone's head, R = the PC's head, B = the base (last rev both agreed on for this link):

| Case | Action |
|---|---|
| L == R | record B |
| only L changed (R == B) | push L with `expect: B`; refused if the PC moved meanwhile, then it is a conflict next round |
| only R changed (L == B) | pull R |
| both changed, same hash | converge, record B |
| both changed, different | **conflict**: nothing is overwritten (3.4) |
| L only, no base | push (create) |
| R only, no base | pull (create on the phone) |
| L live and unchanged, R a tombstone | apply the tombstone (the file moves to `revs/`, section 3.4) |
| L changed, R a tombstone | conflict ("changed here, deleted there"): an edit is never lost to a delete |
| the PC collection empty, the phone has synced records | a reset PC: full push, nothing deleted on the phone |

**Pull** reads the PC's journal since the link's `cursor` in pages (`limit` setting), one batch call, not 1 + N calls (fixes
the cost noted in gap list (3)). A cursor older than the kept journal answers `reset: true`, and the phone falls back to a
full head list compare (also paged). **Push** sends a batch of changes; each item is answered on its own (accepted,
conflict with the PC's head, or refused with a reason), so one bad record never blocks the rest. A push is idempotent by
`(id, rev)`.

The engine is pure Rust in `battalion-host` (`collsync` module), written against two traits, the BLOG-SYNC-1 interfaces:

```rust
trait Replica {               // this device: the record files + the OS bookkeeping
    fn scan(&mut self) -> Result<Vec<Head>>;                  // heads after folding in local edits
    fn read(&self, id: &str) -> Result<Option<Doc>>;
    fn apply(&mut self, doc: Doc, origin: Origin) -> Result<()>; // atomic write or tombstone; old head kept in revs/
    fn keep(&mut self, doc: Doc) -> Result<()>;               // a version that is not the head (a conflict side)
    fn link(&mut self, peer: &str) -> &mut LinkState;         // bases, cursor, conflicts for one peer
}
trait Remote {                // the other device, over /v1/collections
    fn changes(&self, cursor: Option<&str>, limit: u32) -> Result<Changes>;   // {items, cursor, reset}
    fn push(&self, items: &[Push]) -> Result<Vec<PushResult>>;
    fn keep(&self, docs: &[Doc]) -> Result<()>;               // hand the PC a conflict side
}
```

Tests run the whole table on memory implementations; the PC and the phone use a file implementation and an HTTP one.
A later database replica (option D) is one more `Replica`.

### 3.4 Conflicts and deletes: nothing is lost

- **Conflict.** Each device keeps its own head (the person sees their own version until they pick), the other side is
  stored as a kept version on **both** devices (the phone hands its side to the PC with `keep`), and the record is marked
  "needs a pick" in the link state on both. The OS shell shows the pick sheet (section 5.3); the person chooses
  **Keep this one**, **Keep the other**, **Keep both** (the other becomes a new record with a new id) or **Pick per field**.
  The result is a new rev whose parent is the head, pushed like any edit. First pick wins (the same rule as approvals);
  the other device then sees the record resolved.
- **Delete.** A delete is a tombstone rev. Applying it moves the record's last version into `revs/` (not to the bin, not
  removed) and removes the file from `records/`, so apps see it gone. The sync page lists deleted records with
  **Restore** (a new rev with the old values).
- **What is never trimmed:** a head, an open conflict side, the last version before a delete. Older in-between versions
  are trimmed past `sync.maxRevisions` per record (a setting; default 20; 0 = keep all). See open question 3.

### 3.5 Limits (settings with cheap defaults, `os.json` `"sync"`)

`maxRecordBytes` (256 KiB), `maxRecordsPerCollection` (20 000), `pageSize` (200), `journalKeep` (10 000 lines, then a reset
cursor), `scanDebounceMs` (2 000), `maxRevisions` (20), `requestsPerMinute` stays the pcrepo per-device window. Off switch:
`sync.enabled` (on) plus the share switch in section 5.

### 3.6 What the OS checks on every record it receives

A JSON object, at most `maxRecordBytes`; `id` a string equal to the file name and `safe_name`-clean; written atomically
with the same `battalion_fs` path checks as a page write. The OS does not run the crud field rules: a record that fails
them is still kept and crud shows it folded under the list as "invalid" (crud's existing behaviour), so a schema
difference between two app versions never loses data. `collection.json` is copied to the other device only when it has
none (never replaced).

## 4. The wire contract (pcrepo contract v1, new routes)

All behind the existing bearer, the per-device rate window and the peer filter, served only while the share switch
`collections` is on and only for collections this device was granted (section 5). A collection not granted is `404`, never
`403`, so a device learns nothing about collections it may not see.

```text
GET  /v1/collections                         -> {"collections":[{slug, title, count, journalSeq, definitionHash}]}
GET  /v1/collections/<slug>/changes?cursor=&limit=
                                             -> {"items":[{id, rev, parentRev, deleted, values|null}], "cursor", "more", "reset"}
GET  /v1/collections/<slug>/heads?after=&limit=   -> {"heads":[{id, rev, deleted}], "after"}     (the reset path)
GET  /v1/collections/<slug>/definition       -> collection.json (ETag)
POST /v1/collections/<slug>/push {"items":[{id, rev, parentRev, expect, deleted, values|null}]}
                                             -> {"results":[{id, state: "accepted"|"conflict"|"refused", head?, reason?}]}
POST /v1/collections/<slug>/keep {"docs":[...]}   -> {"kept": n}          (conflict sides)
POST /v1/collections/<slug>/resolve {id, rev}     -> {"state"}             (a pick made on the phone)
POST /v1/collections/request {slug, appId}   -> {"state":"pending"|"granted"|"declined"}   (the phone asks, section 5)
```

`/v1/hello` gains `"collections": 1` so a phone knows the PC speaks it; a PC that does not answers `404` and the phone shows
"Update BattalionOS on your PC to sync". The PC queues a `pc.collection` notice `{slug}` (PUSH-1) when a granted collection's
journal moves; the phone's notice job runs a sync on it, with no new background service.

**When the phone syncs:** when an app with a synced collection opens; after a local change (debounced); on a
`pc.collection` notice (WorkManager every 15 min, or 60 s in "Check every minute" mode); on "Sync now". When the PC
cannot be reached the phone keeps working on its replica, queues nothing special (unsynced local revs are simply ahead of
their base) and catches up on the next reach. Off home Wi-Fi it reaches the PC through the overlay endpoints when the phone
has Tailscale up (open question 1).

## 5. Consent

### 5.1 What is asked, and where

Sync is **per collection, per paired device pair**, offered because an app declared `sync: true`. Nothing moves until
both devices say yes. Scope is exactly the collection's records and its definition, never a path.

1. **On the phone** (where the person usually starts): the first time the app opens after the OS knows a paired PC that
   speaks collections, the OS (not the app) shows a sheet: **"Calendar wants your PC's events. Sync *Calendar events*
   with *<PC name>*?"** Allow / Not now. "Not now" is remembered; Settings > Sync can turn it on later.
2. Allow sends `POST /v1/collections/request`. **On the PC**, the request becomes an approval prompt in the BattalionOS
   window: **"*My phone* wants to sync your *Calendar events* (23 records)."** Allow / Decline. It is a new request kind
   (`collection.sync`) of the REMOTE-APPROVE-1 queue, so when the phone's "Approve from this phone" switch is on, the same
   prompt is also offered to the phone and answered with a decision signed by the phone's device key (open question 2).
3. The reverse also works: the PC can offer a collection to a paired phone from Settings > Sync; the phone then shows
   the sheet in step 1.

### 5.2 Turning it off

Either device: Settings > Sync > the collection > Off. Sync stops on both (the PC answers `404` from then on); **both
copies stay**. Unpairing or revoking the phone stops every collection of it. A new pairing asks again.

### 5.3 The shell UI (both devices, generic)

- **Settings > Sync:** per paired device, per collection: on/off, last sync, records, "needs a pick" count, deleted
  records (Restore), Sync now. One share switch on the PC: "Sync app data with my phone" (`share.json` `collections`,
  default on once the person allows a collection; off stops serving every collection).
- **The pick sheet:** fields side by side with labels from `collection.json` (generic, no app code), changed fields marked,
  the four choices of section 3.4. A notice "2 events need a pick" opens it.
- **The migration notice** (section 6).

## 6. Migration (one time, per app, per collection)

**What it fixes.** The phone Calendar keeps events in its app store (`crud/events/<id>`, CAL-PHONE-1, since 0.3.0). When the
phone shell starts serving file calls, Calendar switches to the files store by itself and those events would become
invisible (gap #10: hidden, not deleted). The PC's app store may also hold a few (a plain-browser run).

**What runs.** On each device, when an installed app declares a collection that this device has not migrated for that
app (`<home>/sync/migrations.json`), the OS host, **before the app's page opens**:

1. reads the app's store keys `crud/<slug>/<id>` (the OS reads `appstore.rs` directly, so the phone bug b6b12a42 about lost
   page answers does not affect it);
2. for each record: no file `records/<id>.json` → write it (a new local rev, so it syncs like any edit); a file with the
   same hash → skip; a file with a different content → keep the file as head and store the app-store copy as a kept
   version marked "needs a pick";
3. deletes nothing: the app-store keys stay where they are; the migration is recorded with its counts and never runs
   again for that app and collection;
4. shows one notice: **"Moved 7 Calendar events from this phone into your shared calendar. 1 needs a pick."** (zero: no
   notice).

Then sync merges the phone's records with the PC's by id (random crud ids, so two devices never collide; same id with
different content is a conflict, never an overwrite). The owner sees the count and can check the result in Calendar.

## 7. Updates: no manual steps for the owner

| Piece | How it reaches the owner | Order |
|---|---|---|
| BattalionOS desktop (PC host: manifest field, registry, scoped access, engine, routes, PC consent, shell UI, migration) | An OS update published to the local repo, installed in place by the existing updater (the owner clicks Update in the Armory / update prompt, as for every OS update). | 1 |
| BattalionOS Android (phone host: scoped `os_frame_fs`, sync client, notice hook, phone consent, shell UI, migration) | The APK self-update (`battalion-android/src/selfupdate.rs`) from the PC, in place, data kept. | 2 |
| Calendar 0.4.0 | An app update from "Your PC" / My apps. `app.json`: `collections.events` (`sync: true`); `files.read`/`files.write` removed, `files.user` kept; `engines.battalionos` raised to the OS release of row 1, so an older OS shows "needs a newer BattalionOS" instead of installing a Calendar that cannot reach its data. Plus: subscribe to the store watch so synced changes show live (gap #14). | 3 |

The owner's only clicks are the update prompts and the consent prompts of section 5 (consent is the point of them). No
file moves, no export/import, no commands. Calendar's own data path is unchanged (`fsStore` on `Collections/events`), so
the PC's 23 events stay exactly where they are.

## 8. Decisions that are expensive to reverse

1. **The wire routes** (`/v1/collections/*`, section 4): phones in the field hold them. Versioned through `/v1/hello`
   `"collections": 1`; a v2 must be served beside v1.
2. **The manifest field** (`collections`, section 2.1): published apps carry it. Unknown sub-keys are refused now so they
   can be added later without guessing.
3. **The rev format and the on-disk bookkeeping** (section 3): a change needs a migration of every device's `sync/`.
4. **The replica is the plain record files** (option C): it ties change detection to scan + hash. Moving to a database
   (option D) is one new `Replica`, but apps that read the folder directly would then need the API.
5. **Hub and spoke** with the PC as hub: two phones sync only through a PC; a PC-less setup would need a server on
   Android or a cloud relay.

## 9. Ticket breakdown (phase 2+)

Each ticket is small, ends with its own tests, and touches one layer. BattalionOS tickets branch from the OS release line;
no main push.

| # | Ticket | Layer | Depends on | Weight |
|---|---|---|---|---|
| 1 | **COLL-SYNC-2 manifest + scope:** `collections` in `battalion-app-api` manifest (validation, schema, docs), the host registry, the `Collections/<slug>` path scope in `frame_calls.rs`, install/update prompt lines ("Uses: Calendar events"). Desktop only. | OS host | none | 3 |
| 2 | **COLL-SYNC-3 engine:** `battalion-host::collsync`: revs, scan + hash, heads/journal/revs/link state files, the decision table, conflicts, tombstones, trimming; memory + file `Replica`, memory `Remote`; table tests. No network. | OS host | none | 4 |
| 3 | **COLL-SYNC-4 PC routes + consent:** pcrepo `/v1/collections*`, `hello` flag, journal watcher, `pc.collection` notices, the `collections` share switch, the `collection.sync` request kind in `approvals.rs`, the PC consent prompt. | OS host (PC) | 1, 2 | 4 |
| 4 | **COLL-SYNC-5 phone client:** HTTP `Remote` on the `pc://` fetch path, the sync scheduler (open, local change, notice, Sync now), phone consent sheet logic, offline behaviour. | OS host (phone side, shared Rust) | 2, 3 | 4 |
| 5 | **COLL-SYNC-6 Android shell:** route a declaring app's `fs` calls to `os_frame_fs` with the scope (`AppFrames.tsx:163`), JNI for sync + notice hook in `PcNotices.kt`, phone root replica. | Android | 1, 4 | 3 |
| 6 | **COLL-SYNC-7 shell UI:** Settings > Sync (both devices), the pick sheet, deleted/Restore, consent sheets, notices. | Shell UI | 3, 4 | 3 |
| 7 | **COLL-SYNC-8 migration:** app-store `crud/<slug>/<id>` → records, conflicts as kept versions, counts, the notice; desktop and phone. | OS host | 1, 2 | 2 |
| 8 | **COLL-SYNC-9 OS release:** version bump, publish the desktop update to the local repo and the APK for self-update; in-place install proof on a test home, never the owner's live OS. | Release | 1-7 | 3 |
| 9 | **COLL-SYNC-10 Calendar 0.4.0:** manifest (`collections`, permissions, `engines`), live store watch (gap #14), tests; publish to the local repo after 8. | App | 8 | 2 |
| 10 | **COLL-SYNC-11 independent QA (real PC + real phone):** pair, consent on both, PC→phone and phone→PC, agent write on the PC shows on the phone, offline edit then catch-up, conflict and each pick, delete + Restore, migration count, off-LAN over Tailscale if the phone has it, every update in place. Not by an author of 1-9. | QA | 9 | 4 |

Parallel lanes: 1 and 2 first (together); then 3 and 7; then 4; then 5 and 6; then 8, 9, 10 in order.

## 10. Out of scope (noted, not designed here)

- Floating local times (gap #19: events have no zone, so two devices in different zones show the same wall clock).
  A Calendar matter, unchanged by sync.
- Reminders of PC events on the phone: once the events are in the phone replica, Calendar's own reminders cover them; the
  OS does nothing extra.
- Agent approval prompts on the phone (OS-APPROVE-REMOTE-1, 635e3c27): separate ticket.
- Media/blob fields: records are JSON only; a collection with files beside its records syncs the records only in v1.
- Sync with a server (Starbase): that is BLOG-SYNC-1's app-side path; a server `Remote` could be added to the engine later.

## 11. Open questions for the owner

1. **Is Tailscale on your phone?** Away from home Wi-Fi the phone can reach the PC only through it. If not, sync works at
   home and catches up when you are back; nothing is lost either way.
2. **May the phone approve its own sync request?** The request is "your phone wants your PC's calendar". Recommended: yes,
   when "Approve from this phone" is already on (that switch already lets the phone approve installs on the PC).
   Otherwise you click Allow once on the PC.
3. **How many old versions to keep per record?** Recommended: the last 20 edits of each event. Deleted events and
   unresolved conflicts are always kept regardless, so nothing you made is lost.
