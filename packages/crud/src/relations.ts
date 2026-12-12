// SPDX-License-Identifier: MPL-2.0
// Relation sources: where a relation field finds the records of the other collection (kind-fields.tsx). Over the
// shared files, the other collection is opened from its kept definition (`Collections/<slug>/collection.json`), so the
// picker needs no copy of that definition in the app. A source caches one listing per slug; `refresh` drops it.
import type { RelationChoice, RelationSource } from "./kind-fields";
import { BUILTIN_CHECKS, recordTitle, type CrudRecord, type FieldCheck } from "./records";
import { BUILTIN_FIELD_TYPES, parseCollection, type Collection } from "./schema";
import { fsStore, memoryStore, readDefinition, sharedWatch, StoreError, type FsStoreOptions, type OsCall, type RecordStore } from "./stores";

function cached(
  load: (slug: string) => Promise<RelationChoice[]>,
  /** The store of `slug`, for `watch` (one shared watch per store, `sharedWatch`). */
  storeOf?: (slug: string) => Promise<RecordStore | undefined>,
): RelationSource & { refresh(slug?: string): void } {
  const memo = new Map<string, Promise<RelationChoice[]>>();
  const src = (slug: string) => {
    let p = memo.get(slug);
    if (!p) {
      p = load(slug);
      memo.set(slug, p);
      p.catch(() => memo.delete(slug)); // a refusal is not remembered
    }
    return p;
  };
  const refresh = (slug?: string) => void (slug ? memo.delete(slug) : memo.clear());
  const watch = async (slug: string, onChange: () => void) => {
    const store = await storeOf?.(slug);
    const w = store && sharedWatch(store);
    if (!w) throw new StoreError(`"${slug}" cannot be watched`, "unsupported");
    return w(() => {
      refresh(slug);
      onChange();
    });
  };
  return Object.assign(src, { refresh }, storeOf ? { watch } : {});
}

const toChoices = (c: Collection, records: CrudRecord[]) => records.map((r) => ({ id: r.id, title: recordTitle(c, r) }));

/** Choices from collections on the OS files, read through their kept definitions. */
export function filesRelationSource(
  os: OsCall,
  opts: Pick<FsStoreOptions, "root" | "fsRoot" | "onEvent"> & { types?: readonly string[]; checks?: Readonly<Record<string, FieldCheck>> } = {},
) {
  const stores = new Map<string, RecordStore>();
  const src = cached(async (slug) => {
    const kept = await readDefinition(os, slug, opts);
    if (kept === undefined) throw new StoreError(`no collection "${slug}" (no ${slug}/collection.json)`, "not_found");
    const p = parseCollection(kept, opts.types ?? BUILTIN_FIELD_TYPES);
    if (!p.ok) throw new StoreError(`the definition of "${slug}" is bad: ${p.problems[0]!.path} ${p.problems[0]!.message}`, "invalid");
    let store = stores.get(slug);
    if (!store) stores.set(slug, (store = fsStore(os, p.value, { ...opts, checks: opts.checks ?? BUILTIN_CHECKS })));
    return toChoices(p.value, (await store.list()).records);
  }, opts.onEvent ? async (slug) => {
    if (!stores.has(slug)) await src(slug);
    return stores.get(slug);
  } : undefined);
  return src;
}

/** Choices from stores the app already has (a memory store, an app store, a remote one), keyed by slug. */
export function storesRelationSource(stores: Readonly<Record<string, { collection: Collection; store: RecordStore }>>) {
  return cached(async (slug) => {
    const s = stores[slug];
    if (!s) throw new StoreError(`no collection "${slug}"`, "not_found");
    return toChoices(s.collection, (await s.store.list()).records);
  }, async (slug) => stores[slug]?.store);
}

/** A fixed list, for tests and samples. */
export function memoryRelationSource(collections: Readonly<Record<string, { collection: Collection; records: CrudRecord[] }>>) {
  return storesRelationSource(
    Object.fromEntries(Object.entries(collections).map(([k, v]) => [k, { collection: v.collection, store: memoryStore(v.collection, { records: v.records }) }])),
  );
}
