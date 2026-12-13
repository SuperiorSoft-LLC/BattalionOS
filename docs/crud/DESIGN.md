# Battalion CRUD views: design

Status: first slice built (Create and Read, text field). The name stays neutral ("Battalion CRUD views") until the
owner picks StarbaseCMS or SateliteCMS. This repository covers the core building blocks only, not the CMS and not
site deployment.

## 1. Goal

A developer or an agent describes a **collection** (products, users, notes) as JSON. It then gets working views to
create, read, edit and delete the records, and can ship them in one of two ways:

- **standalone**: the views are the whole app (`apps/notes`).
- **embedded**: the views are parts inside a bigger app (`apps/workbench`).

Each view, field and store can be overridden or replaced. The building blocks are small, framework-light and usable
without Node.

## 2. What already existed and was reused

The search for existing work found nothing CRUD- or collection-shaped (BattalionOS history, the infantry board, the
done tickets). This design is built on the following existing pieces:

| Existing piece | How it is used |
|---|---|
| `@battalionos/app-api` (`packages/app-api`, vendored here at `ab1bfd5`) | Every OS call goes through it: `bos.call` in a Vite app, or the generated `bos-frame.js` transport in a plain app. Its **local backend** (`localTransport`) drives all the store tests, so the tests see the OS's real result shapes and refusal codes. |
| `os_fs_*` calls (`files.read`, `files.write`) | The shared record files (section 5). `os_fs_write` is atomic and refuses an existing name when `overwrite: false`, and a create depends on both. |
| `os_store_*` (no permission) | `appStore`: records private to one app. |
| `templates/plain-app` + `bos-frame.js` + `docs/apps/no-node.md` | The Notes app is a plain app. It is packed with `bos-pack` and has no build step (section 10). |
| `bos-pack` (`battalion-host`) | Packs `apps/notes` unchanged (checked: both platforms, 78 KB). |
| `scripts/bos-dev.ps1` `-Install` / `-Run` | Installs the folder through the same OS install path as Armory, "Install from folder", headless. |
| battalionos-files layout (Vite → `dist-app/` = `app.json` + `ui/`) | The Workbench app's build. |
| Kit `Field` block (`crates/battalion-desktop/ui/kit/blocks/field.tsx`) | The field row has the same shape: label, control, one hint line. The kit itself is **not** imported, because it needs Tailwind and the OS's build. Third-party apps (Files, Armory) do not use it either. Plain CSS with `--bcrud-*` variables keeps the package light. |

## 3. Packages and the licensing boundary

| Path | License | What it is |
|---|---|---|
| `packages/crud` (`@battalion/crud`) | **MPL-2.0** | The core: schema loader, record checks, stores, React views, `mount()`. |
| `packages/crud/dist/battalion-crud.js` | MPL-2.0 | The same code as one ES module with React inside, for plain apps. |
| `apps/notes`, `apps/workbench` | Apache-2.0 | Sample apps, like the BattalionOS templates. |
| `vendor/app-api` | Apache-2.0 | An unchanged copy of the SDK client. |

**MPL-2.0 is file-level copyleft.** An app that imports `@battalion/crud`, or ships `battalion-crud.js` unchanged,
keeps its own license for its own files. Only a changed file *of the package* must stay MPL-2.0 and be shared. Every
override in section 9 is done from the app's own files (props, kinds, a replacement component), so overriding never
changes a package file. A team that wants a different base can fork the files, which then stay MPL-2.0.

> License note for the owner: the brief said "MPL-3". There is no MPL-3; the latest is **MPL-2.0**, the license already
> used for the BattalionOS core. This repo uses MPL-2.0. Please confirm.

**Where this goes next:** the brief asks for "maybe part of the CORE SDK". The proposal is to move `packages/crud` into
the BattalionOS repo as `packages/crud` beside `packages/app-api`, with the prebuilt `battalion-crud.js` beside the
`bos-frame.js` of `templates/plain-app`. The move is a copy, because the package has no dependency on app-api (section 5).
It has **not** been done in this ticket. It needs the owner's word and a branch off `origin/battalion-os`.

## 4. The collection schema

A collection is one JSON document. Format 1:

```json
{
  "format": 1,
  "slug": "notes",
  "label": "Notes",
  "labelSingular": "Note",
  "titleField": "title",
  "fields": [
    { "name": "title", "type": "text", "label": "Title", "required": true, "maxLength": 120 },
    { "name": "body",  "type": "text", "label": "Body",  "multiline": true, "hint": "Plain text." }
  ]
}
```

| Key | Rule |
|---|---|
| `format` | Required. This package reads `1`. A newer format is refused, never guessed at. |
| `slug` | Required. `^[a-z][a-z0-9-]{0,63}$`. Also the folder name. |
| `label`, `labelSingular` | Optional. They default to the slug, then to the label. |
| `titleField` | Optional, defaults to the first field. It must name a field. |
| `fields[]` | At least one field. `name` is `^[A-Za-z][A-Za-z0-9_]{0,63}$`, unique, and not `id`, `createdAt` or `updatedAt` (the record's own keys). `type` must have a field kind (section 7). `label`, `hint`, `required` are common to all fields. Other keys are options of the type (text: `multiline`, `minLength`, `maxLength`, `placeholder`). A custom type keeps its own options as written. |

`parseCollection(doc, knownTypes)` never throws. It returns `{ok: true, value}` or `{ok: false, problems: [{path,
message}]}`, with a JSON path for every problem (`fields[2].name: "a" is used by an earlier field`), so an agent can
fix the file from the message alone. `loadCollection` is the throwing form, for definitions shipped in code.

A record is flat: `{id, createdAt, updatedAt, ...one key per field}`. The ids sort by creation time: 9 base-36
characters of milliseconds, a dash, then 8 random characters.

### Payload-style config vs a Laravel/CakePHP "bake"

| | JSON config (Payload) | Bake generator (Laravel `make:model`, CakePHP `bake`) |
|---|---|---|
| Source of truth | The definition, read at run time | Generated code, which the developer then owns |
| Change a field | Edit one JSON line; every view follows | Re-bake, or hand-edit the generated files |
| Agents | Easy: write and validate one document, with errors by path | Harder: they must change code consistently |
| Custom UI | Through override points (section 9) | Total: it is your code |
| Weight | No codegen, no tooling | Needs a generator |

**Recommendation: the JSON definition is the source of truth, and bake is a thin generator on top of it.** A future
`bake` command (a Lua script or a tiny CLI) would take a definition and write a starter app folder: `app.json`, the
definition, and either a `mount()` page (standalone) or a React component built on `useCollection()` that the
developer then owns. Bake output always still reads the same definition and the same record files, so a baked app
and a config-driven app work on the same collection. Both stay possible, and nothing in format 1 blocks either.
Prebaked schemas (a shop's products, a blog's posts) are simply definition files in a library.

## 5. Where data lives

There is no server. Records are JSON on the OS, reached through the page's own OS calls. A store needs only one
function, `OsCall = (cmd, args) => Promise<unknown>`. That is `bos.call` of app-api, or `send` of `bos-frame.js`, so
the package depends on neither.

| Store | Layout | Permission | Use |
|---|---|---|---|
| `fsStore(os, c, {root?, fsRoot?, readConcurrency?})` | `Collections/<slug>/collection.json` and `Collections/<slug>/records/<id>.json` | `files.read`, `files.write` | Default. **Shared**: every app with the permissions sees the same collection. This is how Notes and Workbench share one. `fsRoot` names a remote file root (FS-REMOTE-2). |
| `appStore(os, c)` | keys `crud/<slug>/<id>` in the app's own store | none | Private to the app. Small collections only (`store.maxBytes`, 1 MiB in all by default). |
| `memoryStore(c)` | the page | none | A plain browser, tests. |
| `starbaseStore({baseUrl, collection, token?, fetch?})` (CRUD-SB-1, optional) | a StarBase CMS collection, over its REST API (`<api>/v1/c/<name>`) | the network; a bearer with `content:write` for writes | Records a site serves from StarBase. Concurrency, paging and errors: [STARBASE.md](STARBASE.md). |

The choices behind this layout:

- **One file per record.** A create is one atomic `os_fs_write` with `overwrite: false`, so two apps creating at once
  never lose a write. A taken id is retried with a new id (3 tries) and never overwritten.
- **The definition is kept beside the records** (`collection.json`, written only when missing, never replaced). Any
  app, script or agent can open the collection from its folder alone. An app that ships its own copy prefers a kept
  definition that passes the check (`mount({useKeptDefinition})`, Workbench's `notesCollection`).
- **Nothing read from disk is trusted.** Every record read back goes through the same check as a write. A file that
  fails (not JSON, bad id, id not matching the file name, failing a field rule) is reported in `invalid`, with the
  reason, and shown folded under the list. It is never dropped silently and never crashes the view.
- **Limits are options with cheap defaults:** `readConcurrency` is 8 and the collection root is `Collections`. List
  paging follows the OS `cursor`, and large records are read in chunks of `fs.readMaxBytes`. Both are tested with the
  local backend's small limits.

What happens when something fails:

| Failure | Result |
|---|---|
| No records folder yet | An empty list, not an error |
| No `files.*` permission | The list shows one banner line with the OS's text and code (`... [permission]`). `mount` still draws the views |
| A write is refused (`too_large`, `io`, ...) | The form keeps its values and shows one line. Nothing is half-written, because the write is atomic |
| A file disappears between the list and the read | It is skipped |
| A stale list (one that started before a create) | Merged: a record this page made is never lost from view |

Errors are `StoreError {code, message, fields?}`. The code comes from the SDK's typed error (`BosError.code`) or from
the `[code]` that ends the OS's text. Messages are one line and never carry a stack.

## 6. The view API

```tsx
<CollectionProvider collection={c} store={fsStore(bos.call, c)} kinds={...} inputs={...} displays={...}>
  <CollectionView />                    {/* the whole page: Create beside Read, the new record selected */}
  <CreateView onCreated submitLabel initial heading />
  <ReadView selectedId onSelect order="newest" renderDetail heading />
  <RecordDetail record={r} />
</CollectionProvider>

const { collection, records, invalid, status, error, reload, create, inputOf, displayOf } = useCollection();

await mount(element, { collection, os, storage: "files" | "app" | "memory", view: "page" | "create" | "read" | "manage" | "table", onEvent });
```

All the views under one provider share one record list. A record made by `<CreateView>` shows in `<ReadView>` and in
anything built on `useCollection()` at once (Workbench's "at a glance" card).

| Operation | Slice 1 (built) | Next |
|---|---|---|
| List / Read | `ReadView`, `RecordDetail`, `store.list/get` | Paging for large collections (`limit`/`cursor` on `list`), search |
| Create | `CreateView`, `store.create` | |
| Edit | CRUD-3: `useEditRecord`, `EditView`, `store.update(id, values, {expectUpdatedAt})`: refused with `conflict` when the record changed since it was read (optimistic concurrency) | |
| Delete | CRUD-3: `useDeleteRecord`, `DeleteView` (the confirm step), `store.remove(id)` (`os_fs_trash`; `os_fs_delete` on a root with no trash) | |
| Live | Reload button | Built (CRUD-4): `store.watch` (`fsStore` with `onEvent`: `os_fs_watch` on the records folder), else polling; see "The list view" |

## 6a. The list view (CRUD-4)

Headless first, each part usable alone (`src/list.tsx`):

| Part | What it is |
|---|---|
| `queryRecords(c, records, {sort, dir, filter, filterFields, page, pageSize})` | Pure: filter (case-insensitive text in any field), sort by any field or meta key (numeric-aware, missing values last both ways, ties in id order), page (clamped). No React. |
| `useLiveRecords(store, reload, {live, pollMs, debounceMs})` | Keeps a list fresh: `store.watch` when the store has it (a burst of changes reloads once), else polls every `pollMs` (default 10000, 0 = never). A watch the OS refuses falls back to polling. |
| `useRecordList(opts)` | The state of one list over the provider's records: `rows`, `matched`, `total`, `page`, `pages`, `sortBy`, `setFilter`, `setPage`, `setPageSize`, `live`. `records` lists your own subset. |
| `<TableView>` (alias `<ListView>`) | The thin default skin: columns from the schema (`columnsOf(c)`: title field first, then the others, then Created), sortable headers, a filter box, a pager, empty and no-match states. |
| `<Pager list>` | Previous / page n of m / next, for any `RecordList`. |

Store: `RecordStore.watch?(onChange)` is optional (additive). `fsStore(os, c, {onEvent})` has it when given the page's
OS events (`bos.onEvent`, or `listen` of `bos-frame.js`); `memoryStore` has it; `appStore` has none, so lists poll it:
the OS key/value store (`battalion-host` `appstore.rs`) sends no change event, its only writers are the app's own pages,
and writes through one provider show at once anyway (CRUD-8 checked; add `watch` there when the OS gains a store event).

One watch per store (CRUD-8): `sharedWatch(store)` wraps `store.watch` ref-counted (a `WeakMap` per store). The first
subscriber starts the store's watch, the last stop ends it. `useLiveRecords` and the relation picker use it, so any number
of tables over one collection (in one provider or several sharing the store) cost one OS watch.

Overrides, lightest first: `--bcrud-*` / `.bcrud-table*` classes; props (`pageSize`, `initialSort`, `initialDir`,
`filterFields`, `heading`, `empty`, `onSelect`); one cell (`cells={{title: r => ...}}`); the columns (`columns={[...columnsOf(c), extra]}`);
the field display (`displays` / `kinds` on the provider, which the table uses too); your own skin on `useRecordList()`;
or only `queryRecords`. `ReadView` is unchanged.

### Edit and Delete (CRUD-3, `src/edit.tsx`)

Two layers per operation, each usable alone under a provider:

```tsx
const e = useEditRecord(recordOrId);   // {record, values, setValue, errors, failure, failureCode, busy, dirty, validate, save, reset}
const d = useDeleteRecord(recordOrId); // {record, busy, failure, failureCode, remove}
<EditView record onSaved onCancel submitLabel heading />
<DeleteView record onDeleted onCancel confirmLabel renderMessage />
<ManageView edit={MyEdit} remove={MyDelete} create />   {/* Create + Read, Edit/Delete on the selected record */}
mount(el, { ..., view: "manage" })
```

The store interface gained two **optional** methods, `update?` and `remove?` (no existing signature changed), so a
read-only or create-only store stays valid; the hooks refuse with code `unsupported` when one is missing, and
`ManageView` hides the button. All three stores implement both. Refusals keep their store code (`invalid` with
`fields`, `conflict`, `not_found`, `permission`, ...): a form keeps the typed values; a conflict offers Reload; a delete
of a record that is already gone counts as done. After a save or delete the hooks call the provider's `reload()`, so
every view under the provider follows without any change to `CollectionProvider`.

### Together (CRUD-INT-1)

The three slices meet only through the provider: `TableView` cells and `EditView` inputs both go through
`displayOf` / `inputOf`, so every kind (number, boolean, date, select, multiline, relation, and any an app adds) draws the
same in Create, Read, Edit and the table. `memoryStore` update and remove notify its watchers like create does.
`mount` gained `view: "table"` and `onEvent` (passed to `fsStore`, so a mounted files collection is live). In a table
cell a multiline value is one line with an ellipsis, like every other cell.

## 7. Field components

A **field kind** is the whole of one type:

```ts
interface FieldKind { check: FieldCheck; Input: ComponentType<FieldInputProps>; Display: ComponentType<FieldDisplayProps> }
```

`check` is framework-free (`records.ts`), so a script, a store and a test all use the same rule. `text` is built in:
it keeps text only, drops NUL, folds line breaks unless `multiline`, trims, and applies `minLength`/`maxLength`.
CRUD-8 added `pattern` (a JS regular expression, `u` flag, matched against the whole value), `patternMessage` (the
error shown instead of "<label> is not in the right form") and `format: "email"` (a named pattern, `TEXT_FORMATS`; the
input becomes `type="email"`). A pattern that does not compile is refused in the definition by both `parseCollection` and
`bos-pack bake` (schema key `x-regex`); keep patterns to the syntax JS and Rust `regex` share (no look-around). A
required field with no value is refused. Keys that are not fields are dropped. 

**The registry (CRUD-5).** `BUILTIN_KINDS` is the registry: type -> `{check, Input, Display, options?}`. `options` is the
rule for the kind's own keys in a definition; `rulesOf(kinds)` hands them to `parseCollection(doc, types, rules)`, so a
registered kind checks its own options (`mount()` does this). `text` is the first entry and is unchanged. Native
controls only, no date or picker library.

| Type | Options | Value kept | Check refuses |
|---|---|---|---|
| `number` | `min`, `max`, `integer`, `step`, `placeholder` | a JSON number (a numeric string from the form is converted) | not a number, not whole, out of range |
| `boolean` | | `true` / `false` (`false` is a value; `required` only refuses a missing one) | not a boolean |
| `date` | `min`, `max` (`YYYY-MM-DD`) | `YYYY-MM-DD`, a calendar day shown in UTC | not a real day, out of range |
| `select` | `options`: strings or `{value, label}` (required, unique) | the value | not one of the options |
| `multiline` | `minLength`, `maxLength`, `rows`, `placeholder` | text with its line breaks (as `text` + `multiline: true`) | lengths |
| `relation` | `collection`: the other collection's slug (required) | a record id | not an id |

A relation's picker reads the other collection through a `RelationSource` (`slug -> [{id, title}]`), given with
`<RelationSourceProvider>`; `mount()` gives `filesRelationSource` (the other collection's kept definition and records,
cached per slug, `refresh()`), and `storesRelationSource` / `memoryRelationSource` cover stores the app already holds.
CRUD-8: a source may also have `watch(slug, onChange)`; the stores sources have it, and `filesRelationSource` has it when
given `onEvent` (`mount()` passes it). The picker then follows the other collection: a record added on the same page or by
another app appears without a reopen (the cache for that slug is dropped on each change, so it is still read once per
change, not per picker). A source without `watch` re-reads when the picker gets focus.
Without a source the input is an id box. A missing record shows its id (`(not found)` in the picker), never an error:
the check does not look across collections. Rich text is still to come.

Override levels are those of section 9: per field (`inputs` / `displays`), per kind (`kinds={{date: myDate}}`), or a new
kind (`kinds={{rating}}` with its own `options` rule).

## 8. Standalone and embedded

- **Standalone (no Node):** `apps/notes` is `app.json`, `index.html`, `app.js`, `notes.css`, `notes.collection.json`,
  `bos-frame.js` and `lib/battalion-crud.(js|css)`. Its `app.js` is one `mount()` call.
- **Standalone (Vite):** `<CollectionProvider><CollectionView/></CollectionProvider>` as the root.
- **Embedded:** `apps/workbench` places `<ReadView>` and `<CreateView heading={false} submitLabel="Add note">` in its
  own grid, beside its own panel (a focus line in its own store) and a card built on `useCollection()`. It reads the
  same `Collections/notes` files as Notes. In the dev OS, a note made in Notes showed in Workbench, and the other way
  round (section 11).
- Two providers on one page (two collections) keep separate records and separate element ids (`useId`). This is
  tested.

## 8b. The skin follows the OS theme (CRUD-9)

The OS already pushes its window tokens (`--bos-win-*`, `kit/lib/win-tokens.ts`, WM-4) to every app frame as
`{bos:1, event:"os_theme", tokens}` at start and on a light/dark change. `theme.ts` (`followOsTheme`, called once by
`mount`, exported for apps that render the components themselves) puts those tokens on the page root and sets
`data-bos-scheme="light|dark"` from the window background. `styles.css` maps the skin onto them:

| `--bcrud-*` | OS token | | `--bcrud-*` | OS token |
|---|---|---|---|---|
| `fg` | `--bos-win-fg` | | `accent` | `--bos-win-focus-ring` |
| `bg` | `--bos-win-bg` | | `row-on` | `--bos-win-btn-hover` |
| `border` | `--bos-win-border` | | `danger` | `--bos-win-btn-danger` |
| `radius` | `--bos-win-radius` | | | |

The rest (`muted`, `card`, `accent-fg`, `danger-bg`) come from the skin's light or dark palette, picked by the OS
scheme. Every mapping falls back to the pre-CRUD-9 value, so outside the OS (no event) the look is unchanged and the
scheme follows `prefers-color-scheme`. No new token names, no runtime dependency, no OS change: the skin reuses the
event the window chrome already gets. Trade-off: the OS has no general UI token set yet (only window chrome tokens), so
`card` and `muted` are not OS-driven; when the OS gains such tokens, map them here with the same fallback pattern.

## 9. Override or replace

These run from the lightest change to the heaviest. None of them edits a package file, so none of them puts the app
under MPL-2.0 (section 3).

1. **Style:** set `--bcrud-*` variables, or leave `styles.css` out and style the `bcrud-*` classes. The skin's own
   rules sit at zero specificity (`:where(:root)`), so any app rule on `:root` or a parent wins, in either OS theme.
2. **Props:** `submitLabel`, `heading`, `order`, `initial`, `renderDetail`.
3. **One field:** `inputs={{title: MyTitleInput}}` and `displays={{...}}`, keyed by field name.
4. **One type, everywhere:** `kinds={{text: myText}}`, or add a type (`kinds={{rating: ratingKind}}`, then pass
   `checksOf(kinds)` to the store and the type to `parseCollection`).
5. **One view:** use your own component instead of `<ReadView>`, built on `useCollection()`.
6. **The store:** any object with `where`, `list`, `get` and `create` (`RecordStore`), plus `update` / `remove` for
   Edit and Delete, for example a remote API later. Per view: `<ManageView edit={...} remove={...}>`, or the hooks.
7. **Everything:** use only `parseCollection`, `checkValues` and a store, with your own UI.

## 10. The no-Node path

The owner wants everything as light as possible. `pnpm build` in `packages/crud` makes **one** ES module,
`dist/battalion-crud.js` (237 KB, 74 KB gzip, React 19 production inside), plus `battalion-crud.css`, and copies both
into `apps/notes/lib`. A plain app then needs no Node at all:

```js
import { frameTransport } from "./bos-frame.js";
import { mount } from "./lib/battalion-crud.js";
const os = frameTransport(window.parent, window, { timeoutMs: 10000 });
await mount(document.getElementById("app"), { collection: await (await fetch("./notes.collection.json")).json(), os: (c, a) => os.send(c, a) });
```

It is packed with `bos-pack <folder>` and installed with Armory, "Install from folder", or `bos-dev.ps1 -Install`.
Node is needed only by whoever changes the package itself. The bundle is committed so that nobody else needs it. The
page CSP (`script-src 'self'`, `connect-src 'self'`) allows exactly this: external module scripts, and `fetch` of the
app's own JSON.

## 11. What was checked

- `packages/crud`: 33 unit tests. Schema (problems by path, defaults, custom types), record checks, the stores against
  the SDK's local backend (one file per record, no overwrite, invalid files reported, list paging and chunked reads,
  OS refusals including the typed errors of `bos.call`, other roots and folders, the kept definition, app store), and
  the views in jsdom (create then read, field errors, a refusing store, selection, per-field and per-type overrides,
  two embeds on one page, `mount`).
- `apps/workbench`: 2 tests. The embed reads another app's records and its own create lands in the shared folder; the
  kept definition wins.
- A dev BattalionOS (`bos-dev.ps1`, its own `-DevRoot` and `-InstanceId`), with both apps installed headless and driven
  only through UI Automation patterns (ValuePattern, InvokePattern; no input, no focus). The screenshots are in
  `docs/shots/`, taken with PrintWindow:
  `notes-0-open.png`, `notes-1-created.png` (a note created and read back; the file on disk held the same values),
  `workbench-0-open.png` (the embed reads the note made in Notes), `workbench-1-created.png` (a note added from the
  embed; the headless card follows), `notes-2-reads-workbench-note.png`.

## 12. The OS serves the library (CRUD-7)

Before CRUD-7, every plain app copied `dist/battalion-crud.(js|css)` into its own `lib/` (and `bos-pack bake` wrote the
copy too): about 235 KB per app, and an app never got a library fix. Now the OS carries the bundle and every app page
can load it from its own origin. A copy in the app still works, and it wins.

### Options weighed

| Option | For | Against | Chosen |
|---|---|---|---|
| A. Same origin path, `/_bos/sdk/<lib>/<major>/<file>`, answered by the page server of each app | No CSP change (`script-src 'self'` already covers it), no new permission, works for module `import` and `<link>` alike, one line per file to add a library | The path inside every app origin is reserved (an app may still put its own file there, and then its own file is served) | **Yes** |
| B. One OS origin (a separate loopback port or `bos://sdk/`) that every app may load from | One cache for every app | Every page CSP gains a host; a second server to run and keep alive; on Android another scheme to intercept | No |
| C. Inject the library into each page (the shell adds a `<script>`) | Nothing for the app to write | Changes how existing apps load; the app can no longer choose a version or leave the library out | No |
| D. Keep copying, and let Armory refresh copies | No OS change | Still 235 KB per app; it rewrites signed packages, so it cannot work | No |

### The contract

- **Url:** `/_bos/sdk/<lib>/<major>/<file>`, today `/_bos/sdk/crud/1/battalion-crud.js` and `/_bos/sdk/crud/1/battalion-crud.css`.
  The major is the library's API major (what apps import: `mount`, the exports), not its package version (`0.1.0`). A
  compatible fix ships under the same major and reaches every app at the next OS update. A breaking change ships under
  `2` beside `1`, so an app keeps the one it was written for. Dropping a major is a decision for an OS major.
- **Who answers:** the page server of each app (`crates/battalion-desktop/src/serve.rs`). It looks in the app's files
  first (the root, then the folder of the entry page, as before), and only a request that is still missing is matched
  against `battalion_host::sdk::FILES`. Only an exact path matches: no listing, no decoding, no `..` (a `..` is refused
  before the table is asked). The reply has the same CSP, `nosniff` and `no-store` as the app's own files.
- **The table:** `crates/battalion-host/src/sdk.rs`. The bundle is built into the OS binary with `include_bytes!`
  from the committed `packages/crud/dist`, so the MSI, the dev OS and the tests carry exactly the same bytes, and no
  file has to be found at run time. Adding a library or a second major is one entry. The module names libraries,
  never apps.
- **app.json `sdk`** (optional): `{"crud": "1"}` says which major the page loads; `{"crud": "own"}` says the app ships
  its own copy. The page's url is what loads the file; the declaration is the readable record of it. At page start the OS
  logs any declared `lib@major` it does not serve, and still opens the page (its own copy may cover it). Older OS builds
  ignore the field (unknown fields are ignored by `Manifest`).

### Override

1. **Ship your own copy and import it** (`./lib/battalion-crud.js`). The page never asks the OS. This is what every
   app did before CRUD-7, so existing apps load exactly as before.
2. **Replace the OS copy in place:** put a file at `_bos/sdk/crud/1/battalion-crud.js` inside the app. The app's file is
   served instead of the OS one, for that app only.
3. **Your own library entirely:** import anything else; the OS copy costs nothing when it is not asked for.

### bake

`bos-pack bake` now writes a page that loads the OS copy (`import { mount } from "/_bos/sdk/crud/1/battalion-crud.js"`
and the matching `<link>`), with no `lib/` and `"sdk": {"crud": "1"}`. `--embed` keeps the old output: the copy in
`lib/` (the same bytes the OS serves), a relative import, and `"sdk": {"crud": "own"}`. A re-bake into a folder baked
with the copy switches `app.js` and `index.html` if you did not edit them, and leaves `lib/` in place (unused).
Use `--embed` for a page you also open outside the OS (a plain browser or a plain file server has no `/_bos/`).

### Expensive to reverse

- **The path `/_bos/sdk/` inside every app origin.** Once apps import it, it is a public contract: moving it breaks
  every app that references it. It is namespaced (`_bos`) to make a clash with an app's own folder unlikely, and an
  app's own file still wins.
- **A major, once shipped.** Apps pin it in their code, so an OS has to keep serving it.

The table and the server code are cheap to change.

### Phone (Android): not built

On Android the page is not served by a loopback server; the host intercepts the page's requests
(`PAGES_BY_INTERCEPTION`, `PageFiles` in `crates/battalion-android/gen/android/.../PageFiles.kt`), reading files under
the app's version folder. The same thing there needs:
1. the bundle laid down with the Android OS (an asset in the APK, or written by the Rust side into the OS data folder at
   first start from the same `include_bytes!` table);
2. `PageFiles` asked for a missing `/_bos/sdk/...` path to answer from that copy, with the same CSP header;
3. a test that a page with no copy loads it.
The url and the override rules stay as they are, so an app needs no change. Until then a phone app ships its copy
(`bake --embed`).

### What was checked

- `battalion-host` `sdk`: the bundle is in the table at its path; nothing else matches (another major, a folder, `..`,
  an encoded name, a longer path); a declared major the OS lacks is named, `own` is not.
- `battalion-desktop` `serve`: a page with no copy gets the exact OS bytes with the JS and CSS types and the unchanged
  CSP (`default-src 'self'; script-src 'self'; ...`); an unknown major is 404; `..` is 403; an app with its own file
  at the path gets its own file.
- `bos-pack bake`: the default writes no `lib/`, references the OS url (one the table serves) and declares `crud: 1`;
  `--embed` writes the same bytes the OS serves and declares `own`; both modes pass `bos-pack` for the three starters.
- A dev BattalionOS: see the ticket report for the screenshots of a baked app with no copy, and of an app that ships
  its own (marked) copy.

## 13. Access, unique, slugs, Markdown, tags, `where`, `beforeWrite` (BLOG-1)

A blog built on the package found the gaps listed in [GAPS.md](GAPS.md); each was filled additively (nothing changes
until an app sets the new option):

- **Access** (`access.ts`): `Can = (action, record?, values?) => boolean`; `guardStore(store, can)` filters reads and
  refuses writes with `forbidden`; `<CollectionProvider can>` / `mount({can})` applies it and the default views hide what
  is not allowed (`useCollection().can`). The package knows no users or roles.
- **Field options:** `unique` (any type; every store refuses a repeat with `invalid` on the field), text `slugFrom`
  (an empty value is `slugify(<other field>)`), text `format: "url"`.
- **Opt-in kinds** `EXTRA_KINDS`: `markdown` (safe subset renderer, `markdown.ts`) and `tags` (a JSON array of labels).
- **Lists:** `where` (field equality) on `queryRecords`, `useRecordList`, `TableView`.
- **Stores:** `beforeWrite(values, current)` changes values before the check (set a date on publish, default a field).
