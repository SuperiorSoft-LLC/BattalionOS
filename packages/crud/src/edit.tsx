// SPDX-License-Identifier: MPL-2.0
// Edit and Delete (docs/crud/DESIGN.md, "The view API"). Each comes in two layers, so an app takes only what it needs:
//
//   useEditRecord / useDeleteRecord   headless: state, the field check (checkValues), the store call, typed refusals
//   <EditView> / <DeleteView>         a thin default skin on top, drawn with the same field components as <CreateView>
//   <ManageView>                      Create beside Read, with Edit and Delete on the selected record (a whole app page)
//
// Every piece works alone under a <CollectionProvider>, on any store that has `update` / `remove` (fsStore, appStore,
// memoryStore, or the app's own). A store without them is refused with code `unsupported`, never a crash.
import { useCallback, useEffect, useId, useState, type ComponentType, type FormEvent, type ReactNode } from "react";
import { FieldRow } from "./fields";
import { checkValues, recordTitle, type CrudRecord, type Values } from "./records";
import { StoreError } from "./stores";
import { checksOf, CreateView, ReadView, RecordDetail, useCollection } from "./views";

function oneLine(e: unknown): string {
  return (e instanceof Error ? e.message : String(e)).split("\n")[0]!;
}

/** A record of the provider's list, by itself or by its id. */
export type RecordRef = CrudRecord | string;

function useRecordOf(ref: RecordRef): CrudRecord | undefined {
  const { records } = useCollection();
  return typeof ref === "string" ? records.find((r) => r.id === ref) : ref;
}

/** The field values of a record (its meta keys left out). */
function valuesOf(fields: { name: string }[], r: CrudRecord | undefined): Values {
  const v: Values = {};
  if (r) for (const f of fields) if (r[f.name] !== undefined) v[f.name] = r[f.name];
  return v;
}

// ---- Edit ----

export interface EditState {
  /** The record being edited, as last read; undefined when it is not (or no longer) in the list. */
  record: CrudRecord | undefined;
  values: Values;
  setValue(name: string, value: unknown): void;
  /** Per field: why the value is refused. */
  errors: Record<string, string>;
  /** One line for a person when the save was refused for a reason other than a field. */
  failure?: string;
  /** The store's code of that refusal (`conflict`, `not_found`, `unsupported`, `permission`, ...). */
  failureCode?: string;
  busy: boolean;
  /** True when the values differ from the record's. */
  dirty: boolean;
  /** Runs the field check without saving; true when every value passes. */
  validate(): boolean;
  /** Checks, then saves. Resolves with the saved record, or undefined after a refusal (see `errors` / `failure`). */
  save(): Promise<CrudRecord | undefined>;
  /** Back to the record's values. */
  reset(): void;
}

/** The headless edit of one record: everything <EditView> draws, with no markup. */
export function useEditRecord(ref: RecordRef): EditState {
  const { collection, store, kinds, reload } = useCollection();
  const record = useRecordOf(ref);
  const [values, setValues] = useState<Values>(() => valuesOf(collection.fields, record));
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [failure, setFailure] = useState<{ text: string; code: string }>();
  const [busy, setBusy] = useState(false);

  // Another record (or the same one saved elsewhere and reloaded) starts the form again.
  const key = record ? `${record.id}@${record.updatedAt}` : "";
  const [seen, setSeen] = useState(key);
  if (seen !== key) {
    setSeen(key);
    setValues(valuesOf(collection.fields, record));
    setErrors({});
  }

  const setValue = useCallback((name: string, value: unknown) => setValues((old) => ({ ...old, [name]: value })), []);

  const validate = useCallback(() => {
    const r = checkValues(collection, values, checksOf(kinds));
    setErrors(r.ok ? {} : r.errors);
    return r.ok;
  }, [collection, values, kinds]);

  const save = useCallback(async () => {
    if (busy) return undefined;
    setFailure(undefined);
    if (!record) {
      setFailure({ text: "This record is no longer there.", code: "not_found" });
      return undefined;
    }
    if (!store.update) {
      setFailure({ text: `This store (${store.where}) cannot change records.`, code: "unsupported" });
      return undefined;
    }
    if (!validate()) return undefined;
    setBusy(true);
    try {
      const saved = await store.update(record.id, values, { expectUpdatedAt: record.updatedAt });
      await reload();
      return saved;
    } catch (e) {
      if (e instanceof StoreError && e.fields) setErrors(e.fields);
      else setFailure({ text: oneLine(e), code: e instanceof StoreError ? e.code : "io" });
      return undefined;
    } finally {
      setBusy(false);
    }
  }, [busy, record, store, validate, values, reload]);

  const reset = useCallback(() => {
    setValues(valuesOf(collection.fields, record));
    setErrors({});
    setFailure(undefined);
  }, [collection, record]);

  const base = valuesOf(collection.fields, record);
  const dirty = collection.fields.some((f) => (values[f.name] ?? "") !== (base[f.name] ?? ""));

  return { record, values, setValue, errors, failure: failure?.text, failureCode: failure?.code, busy, dirty, validate, save, reset };
}

export interface EditViewProps {
  /** The record to edit, or its id in the provider's list. */
  record: RecordRef;
  /** Called with the saved record (the shared list already has it). */
  onSaved?(record: CrudRecord): void;
  /** Shows a Cancel button that calls this. */
  onCancel?(): void;
  /** The button text. Default "Save". */
  submitLabel?: string;
  /** Show "Edit <singular>" above the form. Default true. */
  heading?: boolean;
}

export function EditView({ record: ref, onSaved, onCancel, submitLabel = "Save", heading = true }: EditViewProps) {
  const { collection, inputOf, reload } = useCollection();
  const s = useEditRecord(ref);
  const base = useId();

  if (!s.record)
    return (
      <section className="bcrud-card bcrud-edit">
        <p className="bcrud-muted">This {collection.labelSingular.toLowerCase()} is no longer there.</p>
      </section>
    );

  async function submit(e: FormEvent) {
    e.preventDefault();
    const saved = await s.save();
    if (saved) onSaved?.(saved);
  }

  return (
    <form className="bcrud-card bcrud-edit" onSubmit={submit} noValidate aria-label={`Edit ${collection.labelSingular}`} data-record={s.record.id}>
      {heading && <h2 className="bcrud-title">Edit {collection.labelSingular.toLowerCase()}</h2>}
      {collection.fields.map((def) => {
        const Input = inputOf(def);
        const id = `${base}-${def.name}`;
        return (
          <FieldRow key={def.name} def={def} id={id} error={s.errors[def.name]}>
            <Input def={def} id={id} value={s.values[def.name]} error={s.errors[def.name]} disabled={s.busy} onChange={(v) => s.setValue(def.name, v)} />
          </FieldRow>
        );
      })}
      {s.failure && (
        <p className="bcrud-banner" role="alert" data-code={s.failureCode}>
          {s.failure}
          {s.failureCode === "conflict" && (
            <>
              {" "}
              <button className="bcrud-button bcrud-inline" type="button" onClick={() => void reload()}>
                Reload
              </button>
            </>
          )}
        </p>
      )}
      <div className="bcrud-actions">
        {onCancel && (
          <button className="bcrud-button" type="button" onClick={onCancel} disabled={s.busy}>
            Cancel
          </button>
        )}
        <button className="bcrud-button bcrud-primary" type="submit" disabled={s.busy}>
          {s.busy ? "Saving…" : submitLabel}
        </button>
      </div>
    </form>
  );
}

// ---- Delete ----

export interface DeleteState {
  record: CrudRecord | undefined;
  busy: boolean;
  failure?: string;
  failureCode?: string;
  /** Removes the record. Resolves true when it is gone (the shared list no longer has it). */
  remove(): Promise<boolean>;
}

/** The headless delete of one record: what <DeleteView> draws, with no markup. */
export function useDeleteRecord(ref: RecordRef): DeleteState {
  const { store, reload } = useCollection();
  const record = useRecordOf(ref);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<{ text: string; code: string }>();
  useEffect(() => setFailure(undefined), [record?.id]);

  const remove = useCallback(async () => {
    if (busy) return false;
    setFailure(undefined);
    if (!record) {
      setFailure({ text: "This record is no longer there.", code: "not_found" });
      return false;
    }
    if (!store.remove) {
      setFailure({ text: `This store (${store.where}) cannot delete records.`, code: "unsupported" });
      return false;
    }
    setBusy(true);
    try {
      await store.remove(record.id);
      await reload();
      return true;
    } catch (e) {
      const code = e instanceof StoreError ? e.code : "io";
      // Gone already (another app removed it): what the person asked for is true, so it counts as done.
      if (code === "not_found") {
        await reload();
        return true;
      }
      setFailure({ text: oneLine(e), code });
      return false;
    } finally {
      setBusy(false);
    }
  }, [busy, record, store, reload]);

  return { record, busy, failure: failure?.text, failureCode: failure?.code, remove };
}

export interface DeleteViewProps {
  record: RecordRef;
  /** Called with the removed record's id. */
  onDeleted?(id: string): void;
  onCancel?(): void;
  /** The button text. Default "Delete". */
  confirmLabel?: string;
  /** The question, drawn yourself. Default "Delete “<title>”?" with one line on where it goes. */
  renderMessage?(record: CrudRecord): ReactNode;
}

/** The confirm step of a delete: the question, Cancel, and the destructive button. */
export function DeleteView({ record: ref, onDeleted, onCancel, confirmLabel = "Delete", renderMessage }: DeleteViewProps) {
  const { collection, store } = useCollection();
  const s = useDeleteRecord(ref);
  const titleId = useId();
  if (!s.record) return null;
  const rec = s.record;

  async function confirm() {
    if (await s.remove()) onDeleted?.(rec.id);
  }

  return (
    <section className="bcrud-card bcrud-delete" role="alertdialog" aria-labelledby={titleId} data-record={rec.id}>
      {renderMessage ? (
        <div id={titleId}>{renderMessage(rec)}</div>
      ) : (
        <>
          <h2 className="bcrud-title" id={titleId}>
            Delete “{recordTitle(collection, rec)}”?
          </h2>
          <p className="bcrud-muted">
            {store.where.startsWith("files:") ? "The file goes to the trash." : "This cannot be undone."}
          </p>
        </>
      )}
      {s.failure && (
        <p className="bcrud-banner" role="alert" data-code={s.failureCode}>
          {s.failure}
        </p>
      )}
      <div className="bcrud-actions">
        {onCancel && (
          <button className="bcrud-button" type="button" onClick={onCancel} disabled={s.busy}>
            Cancel
          </button>
        )}
        <button className="bcrud-button bcrud-danger" type="button" onClick={() => void confirm()} disabled={s.busy}>
          {s.busy ? "Deleting…" : confirmLabel}
        </button>
      </div>
    </section>
  );
}

// ---- the whole page ----

export interface ManageViewProps {
  /** Another edit view (same props as <EditView>). */
  edit?: ComponentType<EditViewProps>;
  /** Another delete view (same props as <DeleteView>). */
  remove?: ComponentType<DeleteViewProps>;
  /** Hide the create form. */
  create?: boolean;
}

/** Create beside Read, with Edit and Delete on the selected record: the page of a full collection app. */
export function ManageView({ edit: Edit = EditView, remove: Delete = DeleteView, create = true }: ManageViewProps) {
  const { store, can } = useCollection();
  const [sel, setSel] = useState<string>();
  const [mode, setMode] = useState<"view" | "edit" | "delete">("view");
  const select = (id: string) => {
    setSel(id);
    setMode("view");
  };

  return (
    <div className={create ? "bcrud-page" : undefined}>
      {create && <CreateView onCreated={(r) => select(r.id)} />}
      <ReadView
        selectedId={sel}
        onSelect={select}
        renderDetail={(r) =>
          mode === "edit" ? (
            <Edit record={r} heading={false} onSaved={() => setMode("view")} onCancel={() => setMode("view")} />
          ) : mode === "delete" ? (
            <>
              <RecordDetail record={r} />
              <Delete record={r} onDeleted={() => (setSel(undefined), setMode("view"))} onCancel={() => setMode("view")} />
            </>
          ) : (
            <>
              <RecordDetail record={r} />
              <div className="bcrud-actions">
                {store.update && can("update", r) && (
                  <button className="bcrud-button" type="button" onClick={() => (setSel(r.id), setMode("edit"))}>
                    Edit
                  </button>
                )}
                {store.remove && can("delete", r) && (
                  <button className="bcrud-button bcrud-danger-outline" type="button" onClick={() => (setSel(r.id), setMode("delete"))}>
                    Delete
                  </button>
                )}
              </div>
            </>
          )
        }
      />
    </div>
  );
}
