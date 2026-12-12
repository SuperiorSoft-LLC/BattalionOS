// SPDX-License-Identifier: MPL-2.0
// Where records live. There is no server: a collection is JSON on the OS, reached through the page's own OS calls
// (docs/crud/DESIGN.md, "Where data lives"). A store needs only a way to make one OS call, `OsCall`: `bos.call` of
// @battalionos/app-api, or `send` of the plain `bos-frame.js` transport, so this package depends on neither.
//
//   fsStore     Collections/<slug>/collection.json + records/<id>.json under the OS root (files.read / files.write).
//               Any app with the permissions sees the same collection: this is how two apps share one.
//   appStore    the app's own key/value store (os_store_*, no permission), private to the app, 1 MiB in all by default.
//   memoryStore in the page only (a plain browser, a test).
import { checkValues, newId, readRecord, uniqueErrors, BUILTIN_CHECKS, ID, type CrudRecord, type FieldCheck, type Values } from "./records";
import type { Collection } from "./schema";

/** One OS call: resolves with its result, rejects with the OS's refusal text (which ends in `[code]`). */
export type OsCall = (cmd: string, args: Record<string, unknown>) => Promise<unknown>;

/** A refusal of the store, with the OS's code when there was one (`permission`, `not_found`, `too_large`, ...). */
export class StoreError extends Error {
  constructor(message: string, readonly code: string, readonly fields?: Record<string, string>) {
    super(message);
    this.name = "StoreError";
  }
}

/** The OS's refusal code: a typed error's `code` (`bos.call` of @battalionos/app-api throws a `BosError`), else the
 *  code at the end of the OS's text (`... [not_found]`, the plain transport), else `""`. */
export function refusalCode(e: unknown): string {
  const code = (e as { code?: unknown } | null)?.code;
  if (typeof code === "string" && code) return code;
  const m = /\[([a-z_]+)\]\s*$/.exec(e instanceof Error ? e.message : String(e));
  return m ? m[1]! : "";
}

function asStoreError(e: unknown, doing: string): StoreError {
  if (e instanceof StoreError) return e;
  const code = refusalCode(e);
  const text = e instanceof Error ? e.message : String(e);
  // The OS's text is short and has no stack; anything else is cut to one line.
  return new StoreError(`${doing}: ${text.split("\n")[0]}`, code || "io");
}

export interface ListResult {
  /** Oldest first (ids sort by creation time). */
  records: CrudRecord[];
  /** Entries that are there but could not be read as a record of this collection, with the reason. */
  invalid: { key: string; reason: string }[];
}

/** The calls every view uses (docs/crud/DESIGN.md, "The view API"). `update` and `remove` are optional so a read-only or
 *  create-only store stays valid; the Edit and Delete views refuse with code `unsupported` when they are missing. */
export interface RecordStore {
  /** Where the records are, for a person ("files: Collections/notes"). */
  readonly where: string;
  list(): Promise<ListResult>;
  get(id: string): Promise<CrudRecord | undefined>;
  /** Checks `values` (`checkValues`), then writes one new record. A refusal of the check is a `StoreError` with
   *  code `invalid` and `fields`. */
  create(values: Values): Promise<CrudRecord>;
  /** Checks `values`, then replaces the field values of record `id` (id and createdAt are kept, updatedAt is set).
   *  `not_found` when there is no such record; `conflict` when `expectUpdatedAt` is given and the record changed since. */
  update?(id: string, values: Values, opts?: UpdateOptions): Promise<CrudRecord>;
  /** Removes record `id` (to the trash where the OS has one). `not_found` when there is no such record. */
  remove?(id: string): Promise<void>;
  /** Optional: call `onChange` when the records may have changed (another app, script or agent wrote). Resolves with
   *  the stop function. A store without it is polled by the list views instead (`useLiveRecords`, DESIGN.md "Live"). */
  watch?(onChange: () => void): Promise<() => void>;
}

/**
 * One `watch` of `store` shared by every caller (ref-counted): the first subscriber starts the store's watch, the last
 * one's stop ends it. Two lists over one collection then cost one OS watch. `undefined` for a store without `watch`.
 * A watch that fails to start rejects for every subscriber waiting on it, and the next subscriber tries again.
 */
export function sharedWatch(store: RecordStore): ((onChange: () => void) => Promise<() => void>) | undefined {
  if (!store.watch) return undefined;
  return (onChange) => {
    let e = shared.get(store);
    if (!e) {
      const listeners = new Set<() => void>();
      const entry: SharedEntry = { listeners, start: store.watch!(() => [...listeners].forEach((l) => l())) };
      entry.start.catch(() => shared.get(store) === entry && shared.delete(store));
      shared.set(store, (e = entry));
    }
    const entry = e;
    entry.listeners.add(onChange);
    return entry.start.then(
      () => () => {
        if (!entry.listeners.delete(onChange) || entry.listeners.size) return;
        if (shared.get(store) === entry) shared.delete(store);
        void entry.start.then((stop) => stop());
      },
      (err) => {
        entry.listeners.delete(onChange);
        throw err;
      },
    );
  };
}
interface SharedEntry { listeners: Set<() => void>; start: Promise<() => void> }
const shared = new WeakMap<RecordStore, SharedEntry>();

export interface UpdateOptions {
  /** The `updatedAt` the caller read: a record changed since then is refused with `conflict` (optimistic concurrency). */
  expectUpdatedAt?: string;
}

/** Every OS event of the page (`bos.onEvent` of app-api, or `listen` of `bos-frame.js`). Returns the unsubscribe. */
export type OsEvents = (fn: (event: Record<string, unknown>) => void) => () => void;

export interface StoreOptions {
  /** The checks of the field types (default: the built-in ones). */
  checks?: Readonly<Record<string, FieldCheck>>;
  /** BLOG-1: change the values of every create and update before the check (`current` is the stored record on an
   *  update): set a date when a status changes, fill a default, copy a field. A throw refuses the write. */
  beforeWrite?(values: Values, current: CrudRecord | undefined): Values;
  /** For tests: the clock and the id maker. */
  now?: () => Date;
  makeId?: () => string;
}

function stamp(c: Collection, values: Values, opts: StoreOptions): CrudRecord {
  const r = checkValues(c, opts.beforeWrite ? opts.beforeWrite(values, undefined) : values, opts.checks ?? BUILTIN_CHECKS);
  if (!r.ok) throw new StoreError("the record was not saved: " + Object.values(r.errors).join("; "), "invalid", r.errors);
  const at = (opts.now?.() ?? new Date()).toISOString();
  return { id: (opts.makeId ?? newId)(), createdAt: at, updatedAt: at, ...r.values };
}

/** The changed record, or a refusal: the shared rule of every store's `update`. */
function restamp(c: Collection, cur: CrudRecord | undefined, id: string, values: Values, o: UpdateOptions | undefined, opts: StoreOptions): CrudRecord {
  if (!cur) throw new StoreError(`no record "${id}"`, "not_found");
  if (o?.expectUpdatedAt !== undefined && o.expectUpdatedAt !== cur.updatedAt)
    throw new StoreError("the record was changed elsewhere since it was opened; reload it and try again", "conflict");
  const r = checkValues(c, opts.beforeWrite ? opts.beforeWrite(values, cur) : values, opts.checks ?? BUILTIN_CHECKS);
  if (!r.ok) throw new StoreError("the record was not saved: " + Object.values(r.errors).join("; "), "invalid", r.errors);
  return { id: cur.id, createdAt: cur.createdAt, updatedAt: (opts.now?.() ?? new Date()).toISOString(), ...r.values };
}

/** BLOG-1: refuse `rec` when a `unique` field repeats another record's value. Lists only when the collection has one.
 *  Not atomic across apps (two creates at the same moment can both pass); a store with an index can do better. */
async function assertUnique(c: Collection, list: () => Promise<ListResult>, rec: CrudRecord): Promise<void> {
  if (!c.fields.some((f) => f.unique)) return;
  const errors = uniqueErrors(c, (await list()).records, rec, rec.id);
  if (Object.keys(errors).length) throw new StoreError("the record was not saved: " + Object.values(errors).join("; "), "invalid", errors);
}

const byId = (a: CrudRecord, b: CrudRecord) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);

// ---- files ----

export interface FsStoreOptions extends StoreOptions {
  /** The folder that holds every collection, under the OS root. Default `Collections`. */
  root?: string;
  /** How many record files are read at once while listing. Default 8. */
  readConcurrency?: number;
  /** A file root other than the OS's own (FS-REMOTE-2 `root` id). */
  fsRoot?: string;
  /** The page's OS events. With it, the store has `watch` (`os_fs_watch` on the records folder); without, lists poll. */
  onEvent?: OsEvents;
}

/** The folder of a collection: `<root>/<slug>`. */
export function collectionDir(slug: string, root = "Collections"): string {
  return `${root}/${slug}`;
}

/** Read a whole text file, chunk by chunk (one `os_fs_read` gives at most `fs.readMaxBytes`). */
async function readText(os: OsCall, path: string, rootArg: Record<string, unknown>): Promise<string> {
  let out = "";
  let offset = 0;
  for (;;) {
    const r = (await os("os_fs_read", { ...rootArg, path, offset })) as { data: string; length: number; eof: boolean };
    out += r.data;
    offset += r.length;
    if (r.eof || r.length === 0) return out;
  }
}

/** Make `path` and each folder above it; a folder that is there already is fine. */
async function mkdirs(os: OsCall, path: string, rootArg: Record<string, unknown>): Promise<void> {
  const parts = path.split("/");
  for (let i = 1; i <= parts.length; i++) {
    try {
      await os("os_fs_mkdir", { ...rootArg, path: parts.slice(0, i).join("/") });
    } catch (e) {
      if (refusalCode(e) !== "exists") throw e;
    }
  }
}

async function listNames(os: OsCall, path: string, rootArg: Record<string, unknown>): Promise<string[]> {
  const names: string[] = [];
  let cursor: string | null = null;
  do {
    const page = (await os("os_fs_list", { ...rootArg, path, ...(cursor ? { cursor } : {}) })) as {
      entries: { name: string; kind: string }[];
      cursor: string | null;
    };
    for (const e of page.entries) if (e.kind === "file") names.push(e.name);
    cursor = page.cursor;
  } while (cursor);
  return names;
}

async function mapLimit<T, R>(items: T[], limit: number, fn: (t: T) => Promise<R>): Promise<R[]> {
  const out = new Array<R>(items.length);
  let next = 0;
  const worker = async () => {
    while (next < items.length) {
      const i = next++;
      out[i] = await fn(items[i]!);
    }
  };
  await Promise.all(Array.from({ length: Math.max(1, Math.min(limit, items.length)) }, worker));
  return out;
}

/**
 * Records as JSON files: `<root>/<slug>/records/<id>.json`, one file per record. A create is one atomic write that
 * refuses an existing name, so two apps creating at once never overwrite each other.
 */
export function fsStore(os: OsCall, c: Collection, opts: FsStoreOptions = {}): RecordStore {
  const dir = `${collectionDir(c.slug, opts.root)}/records`;
  const rootArg = opts.fsRoot && opts.fsRoot !== "local" ? { root: opts.fsRoot } : {};
  const checks = opts.checks ?? BUILTIN_CHECKS;
  const fileOf = (id: string) => `${dir}/${id}.json`;
  return {
    where: `files: ${dir.slice(0, -"/records".length)}`,
    async list() {
      let names: string[];
      try {
        names = await listNames(os, dir, rootArg);
      } catch (e) {
        if (refusalCode(e) === "not_found") return { records: [], invalid: [] };
        throw asStoreError(e, `cannot list ${dir}`);
      }
      const files = names.filter((n) => n.endsWith(".json")).sort();
      const read = await mapLimit(files, opts.readConcurrency ?? 8, async (name) => {
        try {
          const r = readRecord(c, JSON.parse(await readText(os, `${dir}/${name}`, rootArg)), checks);
          if (r.ok && `${r.record.id}.json` !== name) return { key: name, reason: `its id is "${r.record.id}"` };
          return r.ok ? r.record : { key: name, reason: r.reason };
        } catch (e) {
          if (e instanceof SyntaxError) return { key: name, reason: "not JSON" };
          // A file deleted between the list and the read is simply gone.
          if (refusalCode(e) === "not_found") return null;
          return { key: name, reason: asStoreError(e, "cannot read it").message };
        }
      });
      const records: CrudRecord[] = [];
      const invalid: ListResult["invalid"] = [];
      for (const r of read) if (r && "id" in r) records.push(r as CrudRecord); else if (r) invalid.push(r as { key: string; reason: string });
      return { records: records.sort(byId), invalid };
    },
    async get(id) {
      if (!ID.test(id)) return undefined;
      try {
        const r = readRecord(c, JSON.parse(await readText(os, fileOf(id), rootArg)), checks);
        return r.ok && r.record.id === id ? r.record : undefined;
      } catch (e) {
        if (refusalCode(e) === "not_found") return undefined;
        throw asStoreError(e, `cannot read ${fileOf(id)}`);
      }
    },
    async create(values) {
      try {
        await mkdirs(os, dir, rootArg);
      } catch (e) {
        throw asStoreError(e, `cannot make ${dir}`);
      }
      // A taken id (a clash of the random part) is retried with a new one, never overwritten.
      for (let attempt = 0; ; attempt++) {
        const rec = stamp(c, values, opts);
        if (attempt === 0) await assertUnique(c, () => this.list(), rec);
        try {
          await os("os_fs_write", { ...rootArg, path: fileOf(rec.id), data: JSON.stringify(rec, null, 2) + "\n", overwrite: false });
          return rec;
        } catch (e) {
          if (refusalCode(e) === "exists" && attempt < 3) continue;
          throw asStoreError(e, "the record was not saved");
        }
      }
    },
    async update(id, values, o) {
      const rec = restamp(c, await this.get(id), id, values, o, opts);
      await assertUnique(c, () => this.list(), rec);
      try {
        // One atomic write over the old file: a reader sees the old record or the new one, never half of it.
        await os("os_fs_write", { ...rootArg, path: fileOf(id), data: JSON.stringify(rec, null, 2) + "\n", overwrite: true });
        return rec;
      } catch (e) {
        throw asStoreError(e, "the record was not saved");
      }
    },
    async remove(id) {
      if (!ID.test(id)) throw new StoreError(`no record "${id}"`, "not_found");
      try {
        await os("os_fs_trash", { ...rootArg, path: fileOf(id) });
        return;
      } catch (e) {
        const code = refusalCode(e);
        if (code === "not_found") throw new StoreError(`no record "${id}"`, "not_found");
        // A root with no trash (a remote root: `unsupported`; a phone: the OS says "use os_fs_delete"): delete for good.
        const noTrash = code === "unsupported" || /use os_fs_delete/.test(e instanceof Error ? e.message : String(e));
        if (!noTrash) throw asStoreError(e, "the record was not deleted");
      }
      try {
        await os("os_fs_delete", { ...rootArg, path: fileOf(id) });
      } catch (e) {
        if (refusalCode(e) === "not_found") throw new StoreError(`no record "${id}"`, "not_found");
        throw asStoreError(e, "the record was not deleted");
      }
    },
    ...(opts.onEvent ? { watch: (onChange: () => void) => fsWatch(os, opts.onEvent!, dir, rootArg, onChange) } : {}),
  };
}

/** Watch the records folder (made first, so a new collection can be watched). Any change of the folder calls `onChange`. */
async function fsWatch(os: OsCall, onEvent: OsEvents, dir: string, rootArg: Record<string, unknown>, onChange: () => void): Promise<() => void> {
  try {
    await mkdirs(os, dir, rootArg);
  } catch (e) {
    throw asStoreError(e, `cannot make ${dir}`);
  }
  let watch: string | undefined;
  const early: Record<string, unknown>[] = [];
  // Listen before the watch exists, so no change between the two is lost.
  const off = onEvent((e) => {
    if (e.event !== "os_fs_changed") return;
    if (watch === undefined) early.push(e);
    else if (e.watch === watch) onChange();
  });
  try {
    ({ watch } = (await os("os_fs_watch", { ...rootArg, path: dir })) as { watch: string });
  } catch (e) {
    off();
    throw asStoreError(e, `cannot watch ${dir}`);
  }
  if (early.some((e) => e.watch === watch)) onChange();
  return () => {
    off();
    os("os_fs_unwatch", { ...rootArg, watch }).catch(() => {}); // the page may be closing; a lost unwatch ends with it
  };
}

/** The collection definition kept beside its records (`<root>/<slug>/collection.json`), as written, or undefined. */
export async function readDefinition(os: OsCall, slug: string, opts: Pick<FsStoreOptions, "root" | "fsRoot"> = {}): Promise<unknown> {
  const rootArg = opts.fsRoot && opts.fsRoot !== "local" ? { root: opts.fsRoot } : {};
  const path = `${collectionDir(slug, opts.root)}/collection.json`;
  try {
    return JSON.parse(await readText(os, path, rootArg));
  } catch (e) {
    if (refusalCode(e) === "not_found") return undefined;
    if (e instanceof SyntaxError) throw new StoreError(`${path} is not JSON`, "bad_definition");
    throw asStoreError(e, `cannot read ${path}`);
  }
}

/** Write the definition beside the records when none is there yet. Never replaces one: the file is the collection's. */
export async function writeDefinitionIfMissing(os: OsCall, c: Collection, opts: Pick<FsStoreOptions, "root" | "fsRoot"> = {}): Promise<boolean> {
  const rootArg = opts.fsRoot && opts.fsRoot !== "local" ? { root: opts.fsRoot } : {};
  const dir = collectionDir(c.slug, opts.root);
  try {
    await mkdirs(os, dir, rootArg);
    await os("os_fs_write", { ...rootArg, path: `${dir}/collection.json`, data: JSON.stringify(c, null, 2) + "\n", overwrite: false });
    return true;
  } catch (e) {
    if (refusalCode(e) === "exists") return false;
    throw asStoreError(e, `cannot write ${dir}/collection.json`);
  }
}

// ---- the app's own store ----

/** Records in the app's own store, key `crud/<slug>/<id>`. Private to the app; small collections only (`store.maxBytes`).
 *  No `watch`: the OS store (`battalion-host` appstore.rs) sends no change event, so lists over it poll. Its writers
 *  are the app's own pages, and writes through one <CollectionProvider> show at once anyway (DESIGN.md "Live"). */
export function appStore(os: OsCall, c: Collection, opts: StoreOptions = {}): RecordStore {
  const prefix = `crud/${c.slug}/`;
  const checks = opts.checks ?? BUILTIN_CHECKS;
  return {
    where: `app store: ${prefix}`,
    async list() {
      try {
        const keys = (await os("os_store_list", { prefix })) as string[];
        const records: CrudRecord[] = [];
        const invalid: ListResult["invalid"] = [];
        for (const key of keys) {
          const r = readRecord(c, await os("os_store_get", { key }), checks);
          if (r.ok && key === prefix + r.record.id) records.push(r.record);
          else invalid.push({ key, reason: r.ok ? `its id is "${r.record.id}"` : r.reason });
        }
        return { records: records.sort(byId), invalid };
      } catch (e) {
        throw asStoreError(e, "cannot list the app store");
      }
    },
    async get(id) {
      if (!ID.test(id)) return undefined;
      try {
        const r = readRecord(c, await os("os_store_get", { key: prefix + id }), checks);
        return r.ok && r.record.id === id ? r.record : undefined;
      } catch (e) {
        throw asStoreError(e, "cannot read the app store");
      }
    },
    async create(values) {
      const rec = stamp(c, values, opts);
      await assertUnique(c, () => this.list(), rec);
      try {
        await os("os_store_set", { key: prefix + rec.id, value: rec });
        return rec;
      } catch (e) {
        throw asStoreError(e, "the record was not saved");
      }
    },
    async update(id, values, o) {
      const rec = restamp(c, await this.get(id), id, values, o, opts);
      await assertUnique(c, () => this.list(), rec);
      try {
        await os("os_store_set", { key: prefix + id, value: rec });
        return rec;
      } catch (e) {
        throw asStoreError(e, "the record was not saved");
      }
    },
    async remove(id) {
      if (!ID.test(id)) throw new StoreError(`no record "${id}"`, "not_found");
      let had: unknown;
      try {
        had = await os("os_store_delete", { key: prefix + id });
      } catch (e) {
        throw asStoreError(e, "the record was not deleted");
      }
      if (had === false) throw new StoreError(`no record "${id}"`, "not_found");
    },
  };
}

// ---- memory ----

/** Records in the page's memory only: a plain browser without the OS, and tests. */
export function memoryStore(c: Collection, opts: StoreOptions & { records?: CrudRecord[] } = {}): RecordStore {
  const map = new Map<string, CrudRecord>((opts.records ?? []).map((r) => [r.id, r]));
  const listeners = new Set<() => void>();
  return {
    where: "memory (not saved)",
    async list() {
      return { records: [...map.values()].sort(byId), invalid: [] };
    },
    async get(id) {
      return map.get(id);
    },
    async create(values) {
      const rec = stamp(c, values, opts);
      await assertUnique(c, () => this.list(), rec);
      map.set(rec.id, rec);
      for (const l of [...listeners]) l();
      return rec;
    },
    async update(id, values, o) {
      const rec = restamp(c, map.get(id), id, values, o, opts);
      await assertUnique(c, () => this.list(), rec);
      map.set(id, rec);
      for (const l of [...listeners]) l();
      return rec;
    },
    async remove(id) {
      if (!map.delete(id)) throw new StoreError(`no record "${id}"`, "not_found");
      for (const l of [...listeners]) l();
    },
    async watch(onChange) {
      listeners.add(onChange);
      return () => void listeners.delete(onChange);
    },
  };
}
