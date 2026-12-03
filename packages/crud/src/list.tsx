// SPDX-License-Identifier: MPL-2.0
// The list: a headless part (`queryRecords`, `useRecordList`, `useLiveRecords`) and a thin default skin (`TableView`).
// Each is usable alone: `queryRecords` is plain data in, data out; `useLiveRecords` keeps any provider fresh;
// `useRecordList` is the state of one list (sort, filter, page) over the shared records; `TableView` only draws it.
// docs/crud/DESIGN.md, "The list view", has the whole design and the override levels.
import { useEffect, useMemo, useState, type ComponentType, type ReactNode } from "react";
import { recordTitle, type CrudRecord } from "./records";
import { fieldLabel, type Collection, type FieldDef } from "./schema";
import { sharedWatch, type RecordStore } from "./stores";
import { useCollection } from "./views";

/** A field name, or one of the record's own keys. */
export type SortKey = string;
export type SortDir = "asc" | "desc";

export interface ListQuery {
  /** Sort by this field (or `id`, `createdAt`, `updatedAt`). Default `createdAt`. */
  sort?: SortKey;
  /** Default `desc` (newest first). */
  dir?: SortDir;
  /** Keep records where some searched field holds this text (case-insensitive). Empty keeps all. */
  filter?: string;
  /** The fields the filter looks in. Default: every field. */
  filterFields?: readonly string[];
  /** BLOG-1: keep only records whose field equals the value (a list value: equals any of them; a record whose field
   *  is a list, like tags: holds it). Every key must match. Applied before `filter`. */
  where?: Readonly<Record<string, unknown>>;
  /** 0-based. Clamped to the last page. */
  page?: number;
  /** Rows per page. 0 means one page of everything. Default 25. */
  pageSize?: number;
}

export interface ListPage {
  rows: CrudRecord[];
  /** Records that pass the filter. */
  matched: number;
  /** All records. */
  total: number;
  /** The page shown (after clamping), 0-based. */
  page: number;
  pages: number;
}

/** Text of one value for sorting and filtering: strings as they are, numbers/booleans as text, objects as JSON. */
export function valueText(v: unknown): string {
  if (v === undefined || v === null) return "";
  if (typeof v === "string") return v;
  if (typeof v === "number" || typeof v === "boolean") return String(v);
  return JSON.stringify(v);
}

/** Compare two values of a field: missing values last, numbers as numbers, the rest as text in the page's locale. */
export function compareValues(a: unknown, b: unknown): number {
  const ae = a === undefined || a === null || a === "";
  const be = b === undefined || b === null || b === "";
  if (ae || be) return ae && be ? 0 : ae ? 1 : -1;
  if (typeof a === "number" && typeof b === "number") return a - b;
  if (typeof a === "boolean" && typeof b === "boolean") return Number(a) - Number(b);
  return valueText(a).localeCompare(valueText(b), undefined, { numeric: true, sensitivity: "base" });
}

/** One `where` test: equal, one of a list, or held by a list value. */
export function matchesWhere(have: unknown, want: unknown): boolean {
  const wants = Array.isArray(want) ? want : [want];
  const haves = Array.isArray(have) ? have : [have];
  return wants.some((w) => haves.some((h) => h === w));
}

/** Filter, sort and page records. Pure: the same input gives the same page; ties keep id order (creation order). */
export function queryRecords(c: Collection, records: readonly CrudRecord[], q: ListQuery = {}): ListPage {
  const sort = q.sort ?? "createdAt";
  const sign = (q.dir ?? "desc") === "desc" ? -1 : 1;
  const needle = (q.filter ?? "").trim().toLowerCase();
  const look = q.filterFields ?? c.fields.map((f) => f.name);
  const where = q.where ? Object.entries(q.where) : [];
  const scoped = where.length ? records.filter((r) => where.every(([k, want]) => matchesWhere(r[k], want))) : records;
  const kept = needle ? scoped.filter((r) => look.some((k) => valueText(r[k]).toLowerCase().includes(needle))) : [...scoped];
  kept.sort((a, b) => {
    const av = a[sort];
    const bv = b[sort];
    const empty = (v: unknown) => v === undefined || v === null || v === "";
    // Missing values stay last in both directions.
    const d = empty(av) || empty(bv) ? compareValues(av, bv) : sign * compareValues(av, bv);
    return d || (a.id < b.id ? -sign : a.id > b.id ? sign : 0);
  });
  const size = q.pageSize ?? 25;
  const pages = size > 0 ? Math.max(1, Math.ceil(kept.length / size)) : 1;
  const page = Math.min(Math.max(0, q.page ?? 0), pages - 1);
  const rows = size > 0 ? kept.slice(page * size, page * size + size) : kept;
  return { rows, matched: kept.length, total: records.length, page, pages };
}

export interface LiveOptions {
  /** Off turns live updates off (the list then changes only on reload). Default on. */
  live?: boolean;
  /** For a store without `watch`: reload every this many ms. 0 never polls. Default 10000. */
  pollMs?: number;
  /** A watch event starts a reload after this many ms, so a burst of writes is read once. Default 150. */
  debounceMs?: number;
}

/**
 * Keep a list fresh while mounted: the store's `watch` when it has one, else polling. Usable with any store and any
 * reload, inside or outside a <CollectionProvider>. A watch that fails (no permission, too many watches) falls back to
 * polling, so the list still follows other apps' writes.
 */
export function useLiveRecords(store: RecordStore, reload: () => unknown, opts: LiveOptions = {}): "watch" | "poll" | "off" {
  const { live = true, pollMs = 10000, debounceMs = 150 } = opts;
  const [mode, setMode] = useState<"watch" | "poll" | "off">(live ? (store.watch ? "watch" : "poll") : "off");
  useEffect(() => {
    if (!live) return setMode("off");
    let stop: (() => void) | undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let poll: ReturnType<typeof setInterval> | undefined;
    let gone = false;
    const startPoll = () => {
      setMode("poll");
      if (pollMs > 0) poll = setInterval(() => void reload(), pollMs);
    };
    const watch = sharedWatch(store);
    if (watch) {
      setMode("watch");
      watch(() => {
        clearTimeout(timer);
        timer = setTimeout(() => void reload(), debounceMs);
      }).then((s) => (gone ? s() : (stop = s)), () => !gone && startPoll());
    } else startPoll();
    return () => {
      gone = true;
      stop?.();
      clearTimeout(timer);
      clearInterval(poll);
    };
  }, [store, reload, live, pollMs, debounceMs]);
  return mode;
}

export interface RecordListOptions extends LiveOptions {
  initialSort?: SortKey;
  initialDir?: SortDir;
  pageSize?: number;
  filterFields?: readonly string[];
  /** BLOG-1: field equality, see `ListQuery.where` (keep it stable, e.g. a constant or `useMemo`). */
  where?: Readonly<Record<string, unknown>>;
  /** Records to list instead of the provider's (a subset, another source). Live updates are then the caller's. */
  records?: readonly CrudRecord[];
}

export interface RecordList extends ListPage {
  sort: SortKey;
  dir: SortDir;
  filter: string;
  pageSize: number;
  /** Sort by `key`; the same key again flips the direction. */
  sortBy(key: SortKey, dir?: SortDir): void;
  setFilter(text: string): void;
  setPage(page: number): void;
  setPageSize(size: number): void;
  /** How the list follows other writers. */
  live: "watch" | "poll" | "off";
}

/** The state of one list over the records of the nearest <CollectionProvider>. Draw it any way you like. */
export function useRecordList(opts: RecordListOptions = {}): RecordList {
  const { collection, store, records: shared, reload } = useCollection();
  const own = opts.records !== undefined;
  const live = useLiveRecords(store, reload, { ...opts, live: !own && opts.live !== false });
  const [sort, setSort] = useState<SortKey>(opts.initialSort ?? "createdAt");
  const [dir, setDir] = useState<SortDir>(opts.initialDir ?? "desc");
  const [filter, setFilterText] = useState("");
  const [page, setPageN] = useState(0);
  const [pageSize, setSize] = useState(opts.pageSize ?? 25);
  const records = opts.records ?? shared;
  const result = useMemo(
    () => queryRecords(collection, records, { sort, dir, filter, filterFields: opts.filterFields, where: opts.where, page, pageSize }),
    [collection, records, sort, dir, filter, opts.filterFields, opts.where, page, pageSize],
  );
  return {
    ...result,
    sort,
    dir,
    filter,
    pageSize,
    live,
    sortBy(key, d) {
      setDir(d ?? (key === sort ? (dir === "asc" ? "desc" : "asc") : "asc"));
      setSort(key);
      setPageN(0);
    },
    setFilter(text) {
      setFilterText(text);
      setPageN(0);
    },
    setPage: (p) => setPageN(Math.max(0, p)),
    setPageSize(size) {
      setSize(Math.max(0, size));
      setPageN(0);
    },
  };
}

// ---- the default skin ----

/** One column of a table: a field, or anything drawn from the record. */
export interface Column {
  key: string;
  label: string;
  /** The value sorted on; a column without one cannot be sorted. A field column sorts on its field. */
  sortKey?: SortKey;
  /** Draw the cell. Default: the field's display (or the text of `record[key]`). */
  render?(record: CrudRecord): ReactNode;
}

/** The columns of a collection: each field (the title field first), then Created. */
export function columnsOf(c: Collection): Column[] {
  const fields = [...c.fields].sort((a, b) => Number(b.name === c.titleField) - Number(a.name === c.titleField));
  return [
    ...fields.map((f) => ({ key: f.name, label: fieldLabel(f), sortKey: f.name })),
    { key: "createdAt", label: "Created", sortKey: "createdAt", render: (r: CrudRecord) => shortDateTime(r.createdAt) },
  ];
}

export interface TableViewProps extends RecordListOptions {
  /** The columns: derived from the collection by default. Use `columnsOf(c)` and change it to add, drop or reorder. */
  columns?: Column[];
  /** Per column key: draw that cell yourself (lighter than replacing `columns`). */
  cells?: Readonly<Record<string, (record: CrudRecord) => ReactNode>>;
  /** A row was chosen. */
  onSelect?(record: CrudRecord): void;
  selectedId?: string;
  /** Show the name, count, filter box and reload. Default true. */
  heading?: boolean;
  /** The list state from your own `useRecordList()`, to share it with other parts. Default: the table's own. */
  list?: RecordList;
  /** What an empty list says. */
  empty?: ReactNode;
}

/** A table of the collection's records: sortable headers, a filter box, pages, live. */
export function TableView(props: TableViewProps) {
  // A given list is used as is; the table's own is still made (hooks run in order) but without live updates.
  const ownList = useRecordList({ ...props, live: props.list ? false : props.live });
  const l = props.list ?? ownList;
  const { collection, status, error, reload, displayOf } = useCollection();
  const { heading = true, selectedId, onSelect, cells } = props;
  const columns = props.columns ?? columnsOf(collection);
  const byName = new Map<string, FieldDef>(collection.fields.map((f) => [f.name, f]));
  const cell = (col: Column, r: CrudRecord): ReactNode => {
    const own = cells?.[col.key] ?? col.render;
    if (own) return own(r);
    const def = byName.get(col.key);
    if (!def) return valueText(r[col.key]);
    const Display = displayOf(def);
    return <Display def={def} value={r[col.key]} />;
  };
  const nounPlural = collection.label.toLowerCase();

  return (
    <section className="bcrud-card bcrud-table-view" aria-label={`${collection.label} table`}>
      {heading && (
        <header className="bcrud-read-head">
          <h2 className="bcrud-title">
            {collection.label}{" "}
            <span className="bcrud-count">
              {l.filter ? `${l.matched} of ${l.total}` : l.total}
            </span>
          </h2>
          <div className="bcrud-table-tools">
            <input
              className="bcrud-input bcrud-filter"
              type="search"
              placeholder={`Filter ${nounPlural}`}
              aria-label={`Filter ${nounPlural}`}
              value={l.filter}
              onChange={(e) => l.setFilter(e.target.value)}
            />
            <button className="bcrud-button" type="button" onClick={() => void reload()}>
              Reload
            </button>
          </div>
        </header>
      )}
      {status === "loading" && <p className="bcrud-muted">Loading…</p>}
      {status === "error" && (
        <p className="bcrud-banner" role="alert">
          {error}
        </p>
      )}
      {status === "ready" && l.total === 0 && <p className="bcrud-muted bcrud-empty-state">{props.empty ?? `No ${nounPlural} yet.`}</p>}
      {status === "ready" && l.total > 0 && l.matched === 0 && <p className="bcrud-muted bcrud-empty-state">No {nounPlural} match “{l.filter}”.</p>}
      {l.rows.length > 0 && (
        <div className="bcrud-table-wrap">
          <table className="bcrud-table">
            <thead>
              <tr>
                {columns.map((col) => {
                  const on = col.sortKey !== undefined && col.sortKey === l.sort;
                  return (
                    <th key={col.key} scope="col" aria-sort={on ? (l.dir === "asc" ? "ascending" : "descending") : undefined}>
                      {col.sortKey !== undefined ? (
                        <button type="button" className="bcrud-th-sort" onClick={() => l.sortBy(col.sortKey!)}>
                          {col.label}
                          <span className="bcrud-sort-mark" aria-hidden="true">{on ? (l.dir === "asc" ? " ▲" : " ▼") : ""}</span>
                        </button>
                      ) : (
                        col.label
                      )}
                    </th>
                  );
                })}
              </tr>
            </thead>
            <tbody>
              {l.rows.map((r) => (
                <tr
                  key={r.id}
                  data-record={r.id}
                  aria-selected={onSelect ? r.id === selectedId : undefined}
                  className={r.id === selectedId ? "bcrud-tr bcrud-row-on" : "bcrud-tr"}
                  tabIndex={onSelect ? 0 : undefined}
                  onClick={onSelect && (() => onSelect(r))}
                  onKeyDown={onSelect && ((e) => (e.key === "Enter" || e.key === " ") && onSelect(r))}
                  title={recordTitle(collection, r)}
                >
                  {columns.map((col) => (
                    <td key={col.key}>{cell(col, r)}</td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {l.pages > 1 && <Pager list={l} />}
    </section>
  );
}

/** Previous / page n of m / next. Works with any `RecordList`. */
export function Pager({ list: l }: { list: RecordList }) {
  return (
    <nav className="bcrud-pager" aria-label="Pages">
      <button className="bcrud-button" type="button" disabled={l.page === 0} onClick={() => l.setPage(l.page - 1)}>
        Previous
      </button>
      <span className="bcrud-muted">
        Page {l.page + 1} of {l.pages}
      </span>
      <button className="bcrud-button" type="button" disabled={l.page >= l.pages - 1} onClick={() => l.setPage(l.page + 1)}>
        Next
      </button>
    </nav>
  );
}

/** Alias: the same skin under the name DESIGN.md also uses. */
export const ListView: ComponentType<TableViewProps> = TableView;

function shortDateTime(iso: string): string {
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? "" : d.toLocaleString(undefined, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
}
