// SPDX-License-Identifier: MPL-2.0
// The views. <CollectionProvider> holds one collection, its store and its records; every view under it shares them, so a
// record made by <CreateView> shows in <ReadView> at once. Use them as they are (<CollectionView> is a whole page), place
// them inside a bigger app one by one, or skip them and build your own on `useCollection()` (docs/crud/DESIGN.md).
import { createContext, useCallback, useContext, useEffect, useId, useMemo, useRef, useState, type ComponentType, type FormEvent, type ReactNode } from "react";
import { BUILTIN_KINDS, FieldRow, type FieldDisplayProps, type FieldInputProps, type FieldKind } from "./fields";
import { recordTitle, type CrudRecord, type FieldCheck, type Values } from "./records";
import type { Collection, FieldDef } from "./schema";
import { StoreError, type ListResult, type RecordStore } from "./stores";
import { allowAll, guardStore, type Can } from "./access";

export type Status = "loading" | "ready" | "error";

export interface CollectionState {
  collection: Collection;
  store: RecordStore;
  kinds: Readonly<Record<string, FieldKind>>;
  status: Status;
  /** One line for a person when `status` is `error` (never a stack). */
  error?: string;
  records: CrudRecord[];
  invalid: ListResult["invalid"];
  reload(): Promise<void>;
  /** Check and save a new record; it is in `records` when this resolves. Rejects with a `StoreError`. */
  create(values: Values): Promise<CrudRecord>;
  /** The input / display of a field, with any per-field override applied. */
  inputOf(def: FieldDef): ComponentType<FieldInputProps>;
  displayOf(def: FieldDef): ComponentType<FieldDisplayProps>;
  /** BLOG-1: what the person may do (the provider's `can`, else everything). The default views hide the rest. */
  can: Can;
}

const Ctx = createContext<CollectionState | null>(null);

/** The collection under the nearest <CollectionProvider>. */
export function useCollection(): CollectionState {
  const s = useContext(Ctx);
  if (!s) throw new Error("useCollection needs a <CollectionProvider> above it");
  return s;
}

/** The checks of a set of kinds, for `checkValues` / a store's `checks`. */
export function checksOf(kinds: Readonly<Record<string, FieldKind>>): Record<string, FieldCheck> {
  return Object.fromEntries(Object.entries(kinds).map(([t, k]) => [t, k.check]));
}

function oneLine(e: unknown): string {
  const t = e instanceof Error ? e.message : String(e);
  return t.split("\n")[0]!;
}

export interface CollectionProviderProps {
  collection: Collection;
  store: RecordStore;
  /** Field kinds by type, over the built-in ones (`{text: MyText}` replaces text everywhere). */
  kinds?: Readonly<Record<string, FieldKind>>;
  /** Per field name: another input for that one field. */
  inputs?: Readonly<Record<string, ComponentType<FieldInputProps>>>;
  /** Per field name: another display for that one field. */
  displays?: Readonly<Record<string, ComponentType<FieldDisplayProps>>>;
  /** BLOG-1: access control (access.ts). The store is wrapped with `guardStore(store, can)` (reads filtered, refused
   *  writes are `forbidden`) and the views hide what is not allowed. Keep it stable (`useMemo`/`useCallback`): a new
   *  function re-reads the records. Left out: everything is allowed, as before. */
  can?: Can;
  children: ReactNode;
}

export function CollectionProvider({ collection, store: given, kinds, inputs, displays, can, children }: CollectionProviderProps) {
  const store = useMemo(() => (can ? guardStore(given, can) : given), [given, can]);
  const allows = can ?? allowAll;
  const allKinds = useMemo(() => ({ ...BUILTIN_KINDS, ...kinds }), [kinds]);
  const [status, setStatus] = useState<Status>("loading");
  const [error, setError] = useState<string>();
  const [list, setList] = useState<ListResult>({ records: [], invalid: [] });
  const seq = useRef(0);
  // Records this page made, in order: a list that started before one of them was saved may not have it yet.
  const made = useRef<CrudRecord[]>([]);

  const reload = useCallback(async () => {
    const n = ++seq.current;
    const since = made.current.length;
    setStatus((s) => (s === "ready" ? s : "loading"));
    try {
      const r = await store.list();
      if (n !== seq.current) return; // a newer reload won
      const later = made.current.slice(since).filter((m) => !r.records.some((x) => x.id === m.id));
      setList(later.length ? { ...r, records: [...r.records, ...later].sort(byId) } : r);
      setStatus("ready");
      setError(undefined);
    } catch (e) {
      if (n !== seq.current) return;
      setStatus("error");
      setError(oneLine(e));
    }
  }, [store]);

  useEffect(() => {
    void reload();
  }, [reload]);

  const create = useCallback(
    async (values: Values) => {
      const rec = await store.create(values);
      if (!allows("read", rec)) return rec; // made, but not for this person to see
      made.current.push(rec);
      setList((l) => ({ ...l, records: [...l.records.filter((r) => r.id !== rec.id), rec].sort(byId) }));
      return rec;
    },
    [store, allows],
  );

  const value = useMemo<CollectionState>(
    () => ({
      collection,
      store,
      kinds: allKinds,
      status,
      error,
      records: list.records,
      invalid: list.invalid,
      reload,
      create,
      inputOf: (def) => inputs?.[def.name] ?? allKinds[def.type]?.Input ?? Missing,
      displayOf: (def) => displays?.[def.name] ?? allKinds[def.type]?.Display ?? MissingDisplay,
      can: allows,
    }),
    [collection, store, allKinds, status, error, list, reload, create, inputs, displays, allows],
  );
  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}

const byId = (a: CrudRecord, b: CrudRecord) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);

function Missing({ def }: FieldInputProps) {
  return <p className="bcrud-error-line">No input for field type "{def.type}".</p>;
}
function MissingDisplay({ def }: FieldDisplayProps) {
  return <span className="bcrud-empty">(no display for "{def.type}")</span>;
}

// ---- Create ----

export interface CreateViewProps {
  /** Called with the saved record (it is already in the shared list). */
  onCreated?(record: CrudRecord): void;
  /** The button text. Default "Create <singular>". */
  submitLabel?: string;
  /** Values the form starts with. */
  initial?: Values;
  /** Show the collection's name above the form. Default true. */
  heading?: boolean;
}

export function CreateView({ onCreated, submitLabel, initial, heading = true }: CreateViewProps) {
  const { collection, create, inputOf, can } = useCollection();
  const base = useId();
  const [values, setValues] = useState<Values>(initial ?? {});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [failure, setFailure] = useState<string>();
  const [busy, setBusy] = useState(false);
  if (!can("create")) return null; // BLOG-1: the person may not create here

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (busy) return;
    setBusy(true);
    setFailure(undefined);
    try {
      const rec = await create(values);
      setValues(initial ?? {});
      setErrors({});
      onCreated?.(rec);
    } catch (err) {
      if (err instanceof StoreError && err.fields) setErrors(err.fields);
      else {
        setErrors({});
        setFailure(oneLine(err));
      }
    } finally {
      setBusy(false);
    }
  }

  return (
    <form className="bcrud-card bcrud-create" onSubmit={submit} noValidate aria-label={`New ${collection.labelSingular}`}>
      {heading && <h2 className="bcrud-title">New {collection.labelSingular.toLowerCase()}</h2>}
      {collection.fields.map((def) => {
        const Input = inputOf(def);
        const id = `${base}-${def.name}`;
        return (
          <FieldRow key={def.name} def={def} id={id} error={errors[def.name]}>
            <Input
              def={def}
              id={id}
              value={values[def.name]}
              error={errors[def.name]}
              disabled={busy}
              onChange={(v) => setValues((old) => ({ ...old, [def.name]: v }))}
            />
          </FieldRow>
        );
      })}
      {failure && (
        <p className="bcrud-banner" role="alert">
          {failure}
        </p>
      )}
      <div className="bcrud-actions">
        <button className="bcrud-button bcrud-primary" type="submit" disabled={busy}>
          {busy ? "Saving…" : (submitLabel ?? `Create ${collection.labelSingular.toLowerCase()}`)}
        </button>
      </div>
    </form>
  );
}

// ---- Read ----

export interface ReadViewProps {
  /** The record shown in full. Leave out to let the view keep its own selection. */
  selectedId?: string;
  onSelect?(id: string): void;
  /** Newest first (default) or oldest first. */
  order?: "newest" | "oldest";
  /** Draw the selected record yourself. */
  renderDetail?(record: CrudRecord): ReactNode;
  /** Show the collection's name and where it is kept. Default true. */
  heading?: boolean;
}

export function ReadView({ selectedId, onSelect, order = "newest", renderDetail, heading = true }: ReadViewProps) {
  const { collection, store, status, error, records, invalid, reload } = useCollection();
  const [own, setOwn] = useState<string>();
  const selected = selectedId ?? own;
  const select = (id: string) => (onSelect ? onSelect(id) : setOwn(id));
  const rows = order === "newest" ? [...records].reverse() : records;
  const current = records.find((r) => r.id === selected) ?? rows[0];

  return (
    <section className="bcrud-card bcrud-read" aria-label={collection.label}>
      {heading && (
        <header className="bcrud-read-head">
          <h2 className="bcrud-title">
            {collection.label} <span className="bcrud-count">{records.length}</span>
          </h2>
          <button className="bcrud-button" type="button" onClick={() => void reload()}>
            Reload
          </button>
        </header>
      )}
      {heading && <p className="bcrud-where">{store.where}</p>}
      {status === "loading" && <p className="bcrud-muted">Loading…</p>}
      {status === "error" && (
        <p className="bcrud-banner" role="alert">
          {error}
        </p>
      )}
      {status === "ready" && records.length === 0 && <p className="bcrud-muted">No {collection.label.toLowerCase()} yet.</p>}
      {records.length > 0 && (
        <div className="bcrud-read-body">
          <ul className="bcrud-list" role="listbox" aria-label={`${collection.label} list`}>
            {rows.map((r) => (
              <li
                key={r.id}
                role="option"
                aria-selected={r.id === current?.id}
                className={r.id === current?.id ? "bcrud-row bcrud-row-on" : "bcrud-row"}
                tabIndex={0}
                onClick={() => select(r.id)}
                onKeyDown={(e) => (e.key === "Enter" || e.key === " ") && select(r.id)}
              >
                <span className="bcrud-row-title">{recordTitle(collection, r)}</span>
                <span className="bcrud-row-date">{shortDate(r.createdAt)}</span>
              </li>
            ))}
          </ul>
          {current && <div className="bcrud-detail">{renderDetail ? renderDetail(current) : <RecordDetail record={current} />}</div>}
        </div>
      )}
      {invalid.length > 0 && (
        <details className="bcrud-invalid">
          <summary>{invalid.length} entr{invalid.length === 1 ? "y" : "ies"} could not be read</summary>
          <ul>
            {invalid.map((i) => (
              <li key={i.key}>
                <code>{i.key}</code>: {i.reason}
              </li>
            ))}
          </ul>
        </details>
      )}
    </section>
  );
}

/** Every field of one record, each with its kind's display. */
export function RecordDetail({ record }: { record: CrudRecord }) {
  const { collection, displayOf } = useCollection();
  return (
    <dl className="bcrud-dl" data-record={record.id}>
      {collection.fields.map((def) => {
        const Display = displayOf(def);
        return (
          <div key={def.name} className="bcrud-dl-row">
            <dt>{def.label ?? def.name}</dt>
            <dd>
              <Display def={def} value={record[def.name]} />
            </dd>
          </div>
        );
      })}
      <div className="bcrud-dl-row bcrud-meta">
        <dt>Created</dt>
        <dd>{new Date(record.createdAt).toLocaleString()}</dd>
      </div>
    </dl>
  );
}

function shortDate(iso: string): string {
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? "" : d.toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

// ---- the whole page ----

/** Create beside Read, the new record selected as it is saved: the page of a standalone collection app. */
export function CollectionView() {
  const [sel, setSel] = useState<string>();
  return (
    <div className="bcrud-page">
      <CreateView onCreated={(r) => setSel(r.id)} />
      <ReadView selectedId={sel} onSelect={setSel} />
    </div>
  );
}
