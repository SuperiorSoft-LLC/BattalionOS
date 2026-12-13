// SPDX-License-Identifier: MPL-2.0
// CRUD-SB-1: records kept in a StarBase CMS collection, reached over its REST API (`<api>/v1/c/<name>`). An optional
// store beside fsStore/appStore/memoryStore: nothing else in the package uses it, and it names no site or collection.
//
// What StarBase does and what is done here (measured on starbase 0.3.0-dev.1):
//   paging    `list()` follows `nextCursor` (`?limit=<pageSize>&cursor=<c>`) until the last page; every record comes back.
//   sort      StarBase lists oldest first (uuid v7 ids), the same order as every store. Any other sort is client-side.
//   where     StarBase filters only array/relation fields by equality; CRUD's sort, where and text filter stay
//             client-side (`queryRecords` in the list views), over the whole list.
//   unique    StarBase checks `unique` fields atomically (409 conflict with the field): no client-side check here.
//   versions  The version is only in the `ETag` header. An update GETs the record first (its ETag and updatedAt), then
//             PATCHes with `If-Match`: a write in between is 412, which is `conflict`. updatedAt has second precision,
//             so a change within the same second is also caught by comparing the ETag seen when the record was opened.
//   PATCH     StarBase changes only the keys sent; CRUD's update replaces the values, so every field is sent (null clears).
//   create    Sent with an `Idempotency-Key`; a network failure is retried with the same key (no double record).
//   watch     None: EventSource cannot send the bearer, so the list views poll (DESIGN.md "Live").
import { KIND_OPTION_RULES } from "./kinds";
import { BUILTIN_CHECKS, checkValues, ID, readRecord, slugify, type CrudRecord, type Values } from "./records";
import { BUILTIN_FIELD_TYPES, parseCollection, type Collection } from "./schema";
import { StoreError, type ListResult, type OsCall, type RecordStore, type StoreOptions, type UpdateOptions } from "./stores";

/** What the store needs of an HTTP answer (a fetch `Response` has it). */
export interface StarbaseResponse {
  status: number;
  headers: { get(name: string): string | null };
  text(): Promise<string>;
}

/** The one HTTP call the store makes: `fetch`, or a test's fake. */
export type StarbaseFetch = (url: string, init: { method: string; headers: Record<string, string>; body?: string }) => Promise<StarbaseResponse>;

/**
 * A `StarbaseFetch` through the OS (`net.fetch`, permission `net.user-origins`): the way an app page under BattalionOS
 * reaches a server address the person typed, which its fixed CSP `connect-src` does not allow. The origin must be
 * granted first (`net.request_origin`, the OS's own prompt). A refusal of the OS (an origin not granted) rejects, which
 * the store reports as no answer (`io`, with the OS's text).
 */
export function starbaseOsFetch(os: OsCall): StarbaseFetch {
  return async (url, init) => {
    const r = (await os("os_cap_call", { cmd: "net.fetch", args: { url, method: init.method, headers: init.headers, ...(init.body !== undefined ? { body: init.body } : {}) } })) as {
      status: number;
      headers?: Record<string, string>;
      body?: string;
    };
    const headers = r.headers ?? {};
    return { status: r.status, headers: { get: (n) => headers[n.toLowerCase()] ?? null }, text: async () => r.body ?? "" };
  };
}

/** Where StarBase is and how to sign in. */
export interface StarbaseConnection {
  /** The API base: `<starbase>/api` (a Web site's `/config.json` `api`, or the starbase CLI's `--api`). A trailing
   *  `/v1` is accepted too. */
  baseUrl: string;
  /** A bearer: a service token (`sbt_<id>_<secret>`) or a user token. A function is asked before every call (a
   *  refreshed sign-in). None: anonymous, which StarBase allows only on the reads a collection makes public. */
  token?: string | (() => string | undefined | Promise<string | undefined>);
  /** Default: the page's `fetch`. */
  fetch?: StarbaseFetch;
}

export interface StarbaseStoreOptions extends StoreOptions, StarbaseConnection {
  /** The SDK collection the records are checked against (`starbaseCollection` makes one from StarBase's definition). */
  collection: Collection;
  /** The StarBase collection name. Default: the collection's slug. */
  name?: string;
  /** Records per list call. Default 100 (StarBase's largest page; a larger one is clamped by the server). */
  pageSize?: number;
  /** How often a create that failed on the network is sent again, with the same Idempotency-Key. Default 1. */
  createRetries?: number;
  /** For tests: the Idempotency-Key maker. Default `crypto.randomUUID`. */
  idempotencyKey?: () => string;
}

/** `<api>` without a trailing `/` or `/v1`. */
function apiRoot(baseUrl: string): string {
  return baseUrl.trim().replace(/\/+$/, "").replace(/\/v1$/, "");
}

function defaultFetch(): StarbaseFetch {
  const f = (globalThis as { fetch?: StarbaseFetch }).fetch;
  if (!f) throw new StoreError("no fetch in this page: give the store one (`fetch` option)", "io");
  return f.bind(globalThis);
}

function newKey(): string {
  const c = (globalThis as { crypto?: { randomUUID?: () => string } }).crypto;
  if (c?.randomUUID) return c.randomUUID();
  let s = "";
  for (let i = 0; i < 32; i++) s += Math.floor(Math.random() * 16).toString(16);
  return `${s.slice(0, 8)}-${s.slice(8, 12)}-4${s.slice(13, 16)}-a${s.slice(17, 20)}-${s.slice(20)}`;
}

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

/** A StarBase document as a CRUD record: `created_at`/`updated_at` renamed, null values dropped (no value = left out). */
export function starbaseDocToRecord(doc: unknown): unknown {
  if (!isObject(doc)) return doc;
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(doc)) {
    if (v === null) continue;
    out[k === "created_at" ? "createdAt" : k === "updated_at" ? "updatedAt" : k] = v;
  }
  return out;
}

/** The StarBase error codes that are about one field's value. */
const FIELD_CODES = new Set(["required", "invalid", "unknown_field", "read_only"]);

/** A StarBase refusal (`{"error", "message", "field"?}`) as a `StoreError` (docs/crud/STARBASE.md, "Errors"). */
export function starbaseError(status: number, body: unknown, doing: string): StoreError {
  const b = isObject(body) ? body : {};
  const code = typeof b.error === "string" ? b.error : "";
  const message = typeof b.message === "string" && b.message ? b.message : code || `HTTP ${status}`;
  const field = typeof b.field === "string" && b.field ? b.field : undefined;
  const text = `${doing}: ${message}`;
  const fields = field ? Object.fromEntries(field.split(",").map((f) => [f.trim(), message])) : undefined;
  if (status === 400 && FIELD_CODES.has(code)) return new StoreError(text, "invalid", fields);
  if (status === 400 && code === "bad_id") return new StoreError(text, "not_found");
  if (status === 401) return new StoreError(text, "permission");
  if (status === 403) return new StoreError(text, "forbidden");
  if (status === 404) return new StoreError(text, "not_found");
  if (status === 409) return fields ? new StoreError(text, "invalid", fields) : new StoreError(text, code === "conflict" ? "invalid" : "io");
  if (status === 412 || status === 428) return new StoreError(`${doing}: the record was changed elsewhere since it was opened; reload it and try again`, "conflict");
  if (status === 413) return new StoreError(text, "too_large");
  return new StoreError(text, "io");
}

interface Answer {
  status: number;
  etag?: string;
  body: unknown;
}

/** A failure to reach the server at all (no answer): the only failure a create sends again. */
class NoAnswer extends StoreError {}

function client(conn: StarbaseConnection) {
  const root = apiRoot(conn.baseUrl);
  const f = conn.fetch ?? defaultFetch();
  return {
    root,
    /** One call. A status outside 2xx and `allow` is thrown as a `StoreError`. */
    async call(method: string, path: string, doing: string, init: { body?: unknown; headers?: Record<string, string>; allow?: number[] } = {}): Promise<Answer> {
      const headers: Record<string, string> = { Accept: "application/json", ...init.headers };
      const t = typeof conn.token === "function" ? await conn.token() : conn.token;
      if (t) headers.Authorization = `Bearer ${t}`;
      if (init.body !== undefined) headers["Content-Type"] = "application/json";
      let res: StarbaseResponse;
      try {
        res = await f(root + path, { method, headers, ...(init.body !== undefined ? { body: JSON.stringify(init.body) } : {}) });
      } catch (e) {
        throw new NoAnswer(`${doing}: StarBase did not answer (${(e instanceof Error ? e.message : String(e)).split("\n")[0]})`, "io");
      }
      let body: unknown;
      const text = await res.text().catch(() => "");
      if (text) {
        try {
          body = JSON.parse(text);
        } catch {
          body = undefined;
        }
      }
      if ((res.status < 200 || res.status > 299) && !init.allow?.includes(res.status)) throw starbaseError(res.status, body, doing);
      return { status: res.status, etag: res.headers.get("ETag") ?? undefined, body };
    },
  };
}

const byId = (a: CrudRecord, b: CrudRecord) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);

/**
 * Records in a StarBase collection. Reads may be anonymous where the collection is public; writes need a `token` with
 * the right scope (`content:write` or `content:write:<name>`). Every write is checked here first (`checkValues`, with
 * `beforeWrite`), so a form shows its field errors without a round trip; StarBase checks again and its field errors map
 * to the same `invalid` + `fields`.
 */
export function starbaseStore(opts: StarbaseStoreOptions): RecordStore {
  const c = opts.collection;
  const name = opts.name ?? c.slug;
  const api = client(opts);
  const coll = `/v1/c/${encodeURIComponent(name)}`;
  const checks = opts.checks ?? BUILTIN_CHECKS;
  const pageSize = opts.pageSize ?? 100;
  const retries = opts.createRetries ?? 1;
  const makeKey = opts.idempotencyKey ?? newKey;
  /** The ETag each record had when this store last read or wrote it, with the updatedAt it had then. */
  const seen = new Map<string, { etag: string; updatedAt: string }>();
  const where = `starbase: ${api.root}${coll}`;

  const remember = (rec: CrudRecord, etag: string | undefined) => {
    if (etag) seen.set(rec.id, { etag, updatedAt: rec.updatedAt });
  };

  /** A record of the server's answer: checked when it passes, else as sent (it is saved; the next list shows why). */
  const answerRecord = (body: unknown, doing: string): CrudRecord => {
    const mapped = starbaseDocToRecord(body);
    const r = readRecord(c, mapped, checks);
    if (r.ok) return r.record;
    if (isObject(mapped) && typeof mapped.id === "string") return mapped as CrudRecord;
    throw new StoreError(`${doing}: StarBase's answer is not a record`, "io");
  };

  const check = (values: Values, current: CrudRecord | undefined) => {
    const r = checkValues(c, opts.beforeWrite ? opts.beforeWrite(values, current) : values, checks);
    if (!r.ok) throw new StoreError("the record was not saved: " + Object.values(r.errors).join("; "), "invalid", r.errors);
    return r.values;
  };

  /** The stored record (unchecked) and its ETag, or undefined when there is none. */
  const fetchOne = async (id: string, doing: string): Promise<{ record: CrudRecord; etag?: string } | undefined> => {
    if (!ID.test(id)) return undefined;
    const a = await api.call("GET", `${coll}/${encodeURIComponent(id)}`, doing, { allow: [400, 404] });
    if (a.status === 404 || a.status === 400) return undefined;
    return { record: answerRecord(a.body, doing), etag: a.etag };
  };

  return {
    where,
    async list() {
      const records: CrudRecord[] = [];
      const invalid: ListResult["invalid"] = [];
      const cursors = new Set<string>();
      let cursor: string | null = null;
      do {
        const q: string = `?limit=${pageSize}${cursor ? `&cursor=${encodeURIComponent(cursor)}` : ""}`;
        const a = await api.call("GET", coll + q, `cannot list ${name}`);
        const page = a.body as { items?: unknown; nextCursor?: unknown };
        if (!isObject(page) || !Array.isArray(page.items)) throw new StoreError(`cannot list ${name}: StarBase's answer is not a page`, "io");
        for (const doc of page.items) {
          const r = readRecord(c, starbaseDocToRecord(doc), checks);
          if (r.ok) records.push(r.record);
          else invalid.push({ key: isObject(doc) && typeof doc.id === "string" ? doc.id : "?", reason: r.reason });
        }
        cursor = typeof page.nextCursor === "string" && page.nextCursor ? page.nextCursor : null;
        // A server that hands back a cursor it gave before would loop for ever: stop there.
        if (cursor && cursors.has(cursor)) break;
        if (cursor) cursors.add(cursor);
      } while (cursor);
      return { records: records.sort(byId), invalid };
    },
    async get(id) {
      const one = await fetchOne(id, `cannot read ${name}/${id}`);
      if (!one) return undefined;
      const r = readRecord(c, one.record, checks);
      if (!r.ok) return undefined;
      remember(r.record, one.etag);
      return r.record;
    },
    async create(values) {
      const body = check(values, undefined);
      const key = makeKey();
      for (let attempt = 0; ; attempt++) {
        try {
          const a = await api.call("POST", coll, "the record was not saved", { body, headers: { "Idempotency-Key": key } });
          const rec = answerRecord(a.body, "the record was saved");
          remember(rec, a.etag);
          return rec;
        } catch (e) {
          if (e instanceof NoAnswer && attempt < retries) continue;
          throw e;
        }
      }
    },
    async update(id, values, o?: UpdateOptions) {
      const opened = seen.get(id);
      const cur = await fetchOne(id, "the record was not saved");
      if (!cur) throw new StoreError(`no record "${id}"`, "not_found");
      if (o?.expectUpdatedAt !== undefined) {
        const changed =
          cur.record.updatedAt !== o.expectUpdatedAt ||
          // Same second, other version: updatedAt alone cannot tell (second precision), the ETag can.
          (opened !== undefined && opened.updatedAt === o.expectUpdatedAt && cur.etag !== undefined && opened.etag !== cur.etag);
        if (changed) throw new StoreError("the record was changed elsewhere since it was opened; reload it and try again", "conflict");
      }
      const checked = check(values, cur.record);
      // PATCH changes only the keys sent: send every field, null for one the new values leave out (null clears it).
      const body: Record<string, unknown> = {};
      for (const f of c.fields) body[f.name] = checked[f.name] ?? null;
      const a = await api.call("PATCH", `${coll}/${encodeURIComponent(id)}`, "the record was not saved", {
        body,
        headers: cur.etag ? { "If-Match": cur.etag } : {},
      });
      const rec = answerRecord(a.body, "the record was saved");
      remember(rec, a.etag);
      return rec;
    },
    async remove(id) {
      if (!ID.test(id)) throw new StoreError(`no record "${id}"`, "not_found");
      try {
        await api.call("DELETE", `${coll}/${encodeURIComponent(id)}`, "the record was not deleted");
      } catch (e) {
        if (e instanceof StoreError && e.code === "not_found") throw new StoreError(`no record "${id}"`, "not_found");
        throw e;
      }
      seen.delete(id);
    },
  };
}

// ---- collection definitions ----

export interface StarbaseCollectionResult {
  /** The SDK collection. Its field names are StarBase's; its slug is the name with `_` as `-`. */
  collection: Collection;
  /** The StarBase collection name (give it to `starbaseStore` as `name`). */
  name: string;
  /** Fields with no CRUD kind, or that a client never writes, with the reason. They are left out of the collection. */
  skipped: { field: string; reason: string }[];
}

const CRUD_NAME = /^[A-Za-z][A-Za-z0-9_]{0,63}$/;
/** The field types a converted collection may use: the built-in ones plus `tags` (register `EXTRA_KINDS` to draw it). */
export const STARBASE_FIELD_TYPES: readonly string[] = [...BUILTIN_FIELD_TYPES, "tags"];

function humanize(name: string): string {
  const s = name.replace(/[_-]+/g, " ").trim();
  return s ? s[0]!.toUpperCase() + s.slice(1) : name;
}

/** "Pages" -> "Page", "Categories" -> "Category"; anything else stays as it is (a label, not grammar). */
function singular(label: string): string {
  if (/[^aeiou]ies$/i.test(label)) return label.slice(0, -3) + "y";
  if (/[^s]s$/i.test(label) && !/(us|is)$/i.test(label)) return label.slice(0, -1);
  return label;
}

const num = (v: unknown) => (typeof v === "number" && Number.isFinite(v) ? v : undefined);
function put(o: Record<string, unknown>, key: string, v: unknown) {
  if (v !== undefined) o[key] = v;
}

/**
 * An SDK collection from a StarBase collection definition: a definition file (`cms/collections/<name>.json`) or one
 * entry of `GET /v1/schema`. The mapping (docs/crud/STARBASE.md, "Definitions"):
 * text with a `max_length` or `pattern` -> text, other text -> multiline; integer -> number (integer); decimal -> number;
 * boolean; enumeration -> select; relation (belongs_to) -> relation; array of text -> tags; hook
 * `slugify:<a><-<b>` -> `slugFrom`. Server-set (`read_only`), `write_only`, password, json, bytea, file and `many`
 * relations are skipped, with the reason. Throws `StoreError` `bad_definition` when no usable collection comes out.
 */
export function starbaseCollection(def: unknown): StarbaseCollectionResult {
  if (!isObject(def) || typeof def.name !== "string" || !def.name) throw new StoreError("a StarBase collection definition needs a name", "bad_definition");
  const name = def.name;
  const slugFromOf = new Map<string, string>();
  for (const h of Array.isArray(def.hooks) ? def.hooks : []) {
    const m = isObject(h) && typeof h.use === "string" ? /^slugify:([a-z_][a-z0-9_]*)<-([a-z_][a-z0-9_]*)$/.exec(h.use) : null;
    if (m) slugFromOf.set(m[1]!, m[2]!);
  }
  const fields: Record<string, unknown>[] = [];
  const skipped: StarbaseCollectionResult["skipped"] = [];
  for (const raw of Array.isArray(def.fields) ? def.fields : []) {
    if (!isObject(raw) || typeof raw.name !== "string") continue;
    const n = raw.name;
    const skip = (reason: string) => void skipped.push({ field: n, reason });
    if (n === "id" || n === "created_at" || n === "updated_at") continue; // the record's meta keys
    if (raw.read_only === true) { skip("set by the server"); continue; }
    if (raw.write_only === true) { skip("never returned (write only)"); continue; }
    if (!CRUD_NAME.test(n)) { skip("not a CRUD field name (must start with a letter)"); continue; }
    const f: Record<string, unknown> = { name: n, label: humanize(n) };
    if (raw.required === true) f.required = true;
    switch (raw.type) {
      case "text": {
        const from = slugFromOf.get(n);
        const short = raw.max_length !== undefined || raw.pattern !== undefined || from !== undefined;
        f.type = short ? "text" : "multiline";
        put(f, "maxLength", num(raw.max_length));
        if (short && typeof raw.pattern === "string") f.pattern = raw.pattern; // both match the whole value
        if (short && raw.unique === true) f.unique = true;
        if (from) f.slugFrom = from;
        break;
      }
      case "integer":
      case "decimal":
        f.type = "number";
        if (raw.type === "integer") f.integer = true;
        put(f, "min", num(raw.min));
        put(f, "max", num(raw.max));
        if (raw.unique === true) f.unique = true;
        break;
      case "boolean":
        f.type = "boolean";
        break;
      case "enumeration":
        if (!Array.isArray(raw.values) || !raw.values.length) { skip("an enumeration without values"); continue; }
        f.type = "select";
        f.options = raw.values.filter((v): v is string => typeof v === "string");
        break;
      case "relation":
        if (raw.kind === "many") { skip("a list of ids (many): no CRUD kind"); continue; }
        if (typeof raw.target !== "string") { skip("a relation without a target"); continue; }
        f.type = "relation";
        f.collection = slugify(raw.target) || raw.target;
        if (raw.unique === true) f.unique = true;
        break;
      case "array":
        if (raw.items !== "text") { skip(`an array of ${String(raw.items)}: no CRUD kind`); continue; }
        f.type = "tags";
        put(f, "maxItems", num(raw.max_items));
        put(f, "maxLength", num(raw.max_length));
        break;
      default:
        skip(`type ${String(raw.type)}: no CRUD kind`);
        continue;
    }
    fields.push(f);
  }
  // A slugFrom whose source field was skipped would never fill: drop it.
  const kept = new Set(fields.map((f) => f.name));
  for (const f of fields) if (typeof f.slugFrom === "string" && !kept.has(f.slugFrom)) delete f.slugFrom;
  const texts = fields.filter((f) => f.type === "text");
  const title = texts.find((f) => f.name === "title" || f.name === "name") ?? texts[0] ?? fields[0];
  const doc = {
    format: 1,
    slug: slugify(name) || name,
    label: humanize(name),
    labelSingular: singular(humanize(name)),
    ...(title ? { titleField: title.name } : {}),
    fields,
  };
  const p = parseCollection(doc, STARBASE_FIELD_TYPES, KIND_OPTION_RULES);
  if (!p.ok) throw new StoreError(`StarBase collection "${name}": ` + p.problems.map((x) => (x.path ? `${x.path}: ${x.message}` : x.message)).join("; "), "bad_definition");
  return { collection: p.value, name, skipped };
}

export interface StarbaseCollectionInfo {
  name: string;
  description?: string;
  /** The converted collection, when it converts. */
  result?: StarbaseCollectionResult;
  /** Why it does not convert. */
  problem?: string;
  /** What the caller may do with it, as StarBase says (`ops` of `/v1/schema`: list, get, create, update, delete). */
  ops?: Record<string, unknown>;
}

/** The collections the caller can see (`GET <api>/v1/schema`, anonymous allowed), each converted for the SDK. */
export async function starbaseCollections(conn: StarbaseConnection): Promise<StarbaseCollectionInfo[]> {
  const a = await client(conn).call("GET", "/v1/schema", "cannot read the StarBase schema");
  const list = isObject(a.body) && Array.isArray(a.body.collections) ? a.body.collections : undefined;
  if (!list) throw new StoreError("cannot read the StarBase schema: the answer has no collections", "io");
  const out: StarbaseCollectionInfo[] = [];
  for (const entry of list) {
    if (!isObject(entry) || typeof entry.name !== "string") continue;
    const info: StarbaseCollectionInfo = { name: entry.name };
    if (typeof entry.description === "string") info.description = entry.description;
    if (isObject(entry.ops)) info.ops = entry.ops;
    try {
      info.result = starbaseCollection(entry);
    } catch (e) {
      info.problem = e instanceof Error ? e.message : String(e);
    }
    out.push(info);
  }
  return out;
}
