# The StarBase store (CRUD-SB-1)

`starbaseStore` keeps a collection's records in a StarBase CMS collection, over StarBase's REST API, so any CRUD app
(Workbench, a custom admin) reads and writes what a site serves. It is an **optional** store in `packages/crud`
(`src/starbase.ts`, exported from `@battalion/crud`, from `@battalion/crud/starbase`, and in
`dist/battalion-crud.js`). Nothing else in the package uses it, and it names no site or collection. Measured against
`starbase:0.3.0-dev.1` (the call contract: starbase-basic-site `docs/starbase-api-for-crud.md`).

## Use it from an app

```ts
import { CollectionProvider, ManageView, starbaseCollections, starbaseStore } from "@battalion/crud";

const conn = { baseUrl: "https://cms.example/api", token: () => signedInToken() }; // a plain browser: CORS must allow the origin
const info = (await starbaseCollections(conn)).find((c) => c.name === "pages")!; // GET <api>/v1/schema, anonymous allowed
const store = starbaseStore({ ...conn, collection: info.result!.collection, name: info.name });
// <CollectionProvider collection={info.result!.collection} store={store}> ... every view works as over fsStore.
```

**Under BattalionOS** an app page's CSP allows only its own origin, so a StarBase address the person types cannot be
fetched from the page. Ask the OS for the origin, then send every call through it (permission `net.user-origins` in
`app.json`; no CORS needed on StarBase):

```ts
const r = await bos.call("os_cap_call", { cmd: "net.request_origin", args: { url: baseUrl, reason: "..." } }); // the OS's prompt
if (r.granted) conn.fetch = starbaseOsFetch((cmd, args) => bos.call(cmd, args)); // net.fetch for every call
```

An app that ships its own CRUD definition (a `cms/crud/<name>.json` twin) passes it as `collection` and skips the schema
call. A collection with a `tags` field needs `kinds={EXTRA_KINDS}` on the provider.

| Option | Default | |
|---|---|---|
| `baseUrl` | (required) | The API base `<starbase>/api` (a trailing `/v1` is accepted). |
| `collection` | (required) | The SDK collection the records are checked against. |
| `name` | `collection.slug` | The StarBase collection name (it may hold `_`; a slug may not). |
| `token` | none | A bearer, or a function asked before every call. None: anonymous (public reads only). |
| `fetch` | the page's `fetch` | The HTTP call: `starbaseOsFetch(os)` under the OS, a test fake, a proxy. |
| `pageSize` | 100 | Records per list call (StarBase's largest page). |
| `createRetries` | 1 | A create that got no answer is sent again with the same `Idempotency-Key`. |
| `checks`, `beforeWrite` | as every store | Run before every write, as in `fsStore`. |

## What is done where

| CRUD | StarBase | Where |
|---|---|---|
| `list()` | `GET /v1/c/{name}?limit=&cursor=`, following `nextCursor` | Server pages; the store returns every record, oldest first (StarBase's order). |
| sort, where, text filter, view paging | none (only array/relation equality filters exist) | **Client-side**, as for every store (`queryRecords` in the list views). |
| `get(id)` | `GET /v1/c/{name}/{id}` | 404 and 400 `bad_id` are `undefined`. |
| `create(values)` | `POST` with `Idempotency-Key` | Checked here first (field errors without a round trip), then by StarBase. Server hooks still run (`slugify`). |
| `update(id, values, {expectUpdatedAt})` | `GET` (ETag) then `PATCH` with `If-Match` and **every** field (null clears) | CRUD's update replaces the values; PATCH changes only the keys sent, so all are sent. |
| `remove(id)` | `DELETE` | No trash in StarBase. No `If-Match` (the store's `remove` has no version to check). |
| unique fields | atomic in Postgres (409 with the field) | **Server only**: no client-side list-and-compare. |
| `watch` | `GET /v1/c/{name}/events` (SSE) | **Not built**: `EventSource` cannot send the bearer. The list views poll. |

**Concurrency.** The version is only in the `ETag`. `updatedAt` has second precision, so `expectUpdatedAt` alone cannot
see a change within the same second. The store remembers the ETag each record had when it read it: an update with
`expectUpdatedAt` is `conflict` when updatedAt differs, or when it matches but the ETag changed since the record was
opened. The `PATCH` carries the fresh `If-Match`, so a write between the GET and the PATCH is 412, also `conflict`.

## Errors

`starbaseError(status, body, doing)` maps StarBase's `{"error", "message", "field"?}` onto `StoreError`:

| StarBase | `StoreError.code` |
|---|---|
| 400 `required`, `invalid`, `unknown_field`, `read_only` | `invalid`, `fields[field] = message` |
| 400 `bad_id` | `not_found` |
| 400 other (protocol) | `io` |
| 401 | `permission` |
| 403 | `forbidden` |
| 404 | `not_found` |
| 409 with a field (`unique` clash; `a,b` for `unique_together`) | `invalid` + `fields` |
| 409 other | `io` |
| 412, 428 | `conflict` |
| 413 | `too_large` |
| 429, 5xx, no answer | `io` |

## Definitions: `starbaseCollection(def)`

Turns a StarBase definition (a collection file, or one entry of `GET /v1/schema`) into an SDK collection:
`{collection, name, skipped}`. `starbaseCollections(conn)` does it for every collection the caller can see.

| StarBase | CRUD |
|---|---|
| `text` with `max_length`, `pattern` or a slugify hook | `text` (`maxLength`, `pattern`, `unique`) |
| other `text` | `multiline` |
| `integer` / `decimal` | `number` (`integer: true` for integer; `min`, `max`) |
| `boolean` | `boolean` |
| `enumeration` | `select` (`options` = `values`) |
| `relation` (`belongs_to`) | `relation` (`collection` = the target, as a slug) |
| `array` of `text` | `tags` (`maxItems`, `maxLength`) |
| hook `slugify:<a><-<b>` | `slugFrom: "<b>"` on `<a>` |
| `required` | `required` |
| `id`, `created_at`, `updated_at` | the record's meta keys |
| `read_only`, `write_only`, `password`, `json`, `bytea`, `file`, `many` relations, other arrays, names starting with `_` | skipped, with the reason |

The slug is the name with `_` as `-`; labels are the names in words (`in_nav` -> "In nav"). StarBase has no date type:
a CRUD `date` field is a StarBase `text` with a pattern, and converts back as `text`.

## Gaps

- No live `watch` (above): lists poll.
- No sign-in flow: the app brings the token (a service token over loopback, or a user token from StarBase's
  `/auth/login`). A browser page should never hold a service token for a public site.
- Per-document grants, files and `many` relations have no CRUD kind yet.
- No relation source over StarBase: the default relation picker opens the target from the shared files. A StarBase
  `relation` field converts, but its picker needs an app-given `RelationSource` that lists the target (a
  `starbaseStore` of it).
