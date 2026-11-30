// SPDX-License-Identifier: MPL-2.0
// BLOG-1: access control as one optional function. An app says what the person in front of it may do; the store wrapper
// and the views respect it. Nothing here knows who the person is or what roles exist: the app's `can` closes over its
// own user and its own rules (docs/crud/DESIGN.md, "Access"). No policy = every action allowed = the behaviour before.
//
//   guardStore(store, can)   the rule at the data: reads filtered, refused writes are a StoreError with code `forbidden`
//   <CollectionProvider can> wraps its store with guardStore and gives `can` to every view under it, so the default
//                            views hide what the person may not do (the create form, Edit, Delete)
import type { CrudRecord, Values } from "./records";
import { StoreError, type RecordStore } from "./stores";

export type CrudAction = "create" | "read" | "update" | "delete";

/**
 * May the person do `action`? `record` is the stored record (read, update, delete), or for `create` / an update the
 * values about to be written in `values` (so "an author may only create records that name themselves" is expressible).
 * `create` without a record asks "may they create at all" (whether to show the form).
 */
export type Can = (action: CrudAction, record?: CrudRecord, values?: Values) => boolean;

/** The policy of no policy: everything is allowed. */
export const allowAll: Can = () => true;

function forbidden(action: CrudAction, id?: string): StoreError {
  return new StoreError(`you may not ${action} ${id ? `record "${id}"` : "records here"}`, "forbidden");
}

/**
 * `store` with `can` applied at the data: `list` and `get` only return what `can("read", r)` allows (records hidden by
 * the policy are not reported as invalid either), and `create` / `update` / `remove` are refused with code `forbidden`
 * before anything is written. `watch` and `where` pass through. The returned store is a new object; keep it stable
 * (a `useMemo`) since views key their watches on the store.
 */
export function guardStore(store: RecordStore, can: Can): RecordStore {
  const read = (r: CrudRecord | undefined) => (r && can("read", r) ? r : undefined);
  const guarded: RecordStore = {
    where: store.where,
    async list() {
      const r = await store.list();
      return { ...r, records: r.records.filter((x) => can("read", x)) };
    },
    async get(id) {
      return read(await store.get(id));
    },
    async create(values) {
      if (!can("create", undefined, values)) throw forbidden("create");
      return store.create(values);
    },
  };
  if (store.update) {
    const update = store.update.bind(store);
    guarded.update = async (id, values, o) => {
      const cur = await store.get(id);
      if (cur && (!can("read", cur) || !can("update", cur, values))) throw forbidden("update", id);
      return update(id, values, o);
    };
  }
  if (store.remove) {
    const remove = store.remove.bind(store);
    guarded.remove = async (id) => {
      const cur = await store.get(id);
      if (cur && (!can("read", cur) || !can("delete", cur))) throw forbidden("delete", id);
      return remove(id);
    };
  }
  if (store.watch) guarded.watch = store.watch.bind(store);
  return guarded;
}
