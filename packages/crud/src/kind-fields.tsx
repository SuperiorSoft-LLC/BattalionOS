// SPDX-License-Identifier: MPL-2.0
// The inputs and displays of the built-in kinds after `text` (CRUD-5). Native controls only (number, checkbox, date,
// select, textarea): no date or picker library, so the bundle stays light. A relation reads the records of the other
// collection through a `RelationSource` an app gives with <RelationSourceProvider> (mount() gives one over the files);
// without one, it falls back to a plain id box. docs/crud/DESIGN.md, "Field components".
import { createContext, useCallback, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import type { FieldDisplayProps, FieldInputProps, FieldKind } from "./fields";
import {
  booleanCheck, dateCheck, KIND_OPTION_RULES, markdownCheck, multilineCheck, numberCheck, relationCheck, selectCheck, selectOptions, tagsCheck,
  type MultilineField, type TagsField, type NumberField, type OptionRule, type RelationField, type DateField,
} from "./kinds";
import { renderMarkdown } from "./markdown";

/** The ARIA wiring every input shares with the text input (the label, the error line, the hint line). */
function aria({ def, id, error }: FieldInputProps) {
  return {
    id,
    name: def.name,
    required: def.required,
    "aria-invalid": error ? true : undefined,
    "aria-describedby": error ? `${id}-error` : def.hint ? `${id}-hint` : undefined,
  } as const;
}
const Empty = () => <span className="bcrud-empty">—</span>;

// ---- number ----

export function NumberInput(p: FieldInputProps) {
  const f = p.def as NumberField;
  return (
    <input
      {...aria(p)}
      className="bcrud-input"
      type="number"
      inputMode={f.integer ? "numeric" : "decimal"}
      min={f.min}
      max={f.max}
      step={f.step ?? (f.integer ? 1 : "any")}
      placeholder={f.placeholder}
      disabled={p.disabled}
      // The raw text goes to the check, so "12abc" is an error, not a silent 12.
      value={typeof p.value === "number" ? String(p.value) : typeof p.value === "string" ? p.value : ""}
      onChange={(e) => p.onChange(e.target.value)}
    />
  );
}
export function NumberDisplay({ value }: FieldDisplayProps) {
  return typeof value === "number" ? <span className="bcrud-number">{value.toLocaleString()}</span> : <Empty />;
}

// ---- boolean ----

export function BooleanInput(p: FieldInputProps) {
  return (
    <input
      {...aria(p)}
      className="bcrud-check"
      type="checkbox"
      disabled={p.disabled}
      checked={p.value === true}
      onChange={(e) => p.onChange(e.target.checked)}
    />
  );
}
export function BooleanDisplay({ value }: FieldDisplayProps) {
  return typeof value === "boolean" ? <span>{value ? "Yes" : "No"}</span> : <Empty />;
}

// ---- date ----

export function DateInput(p: FieldInputProps) {
  const f = p.def as DateField;
  return (
    <input
      {...aria(p)}
      className="bcrud-input"
      type="date"
      min={f.min}
      max={f.max}
      disabled={p.disabled}
      value={typeof p.value === "string" ? p.value : ""}
      onChange={(e) => p.onChange(e.target.value)}
    />
  );
}
export function DateDisplay({ value }: FieldDisplayProps) {
  if (typeof value !== "string" || value === "") return <Empty />;
  // A calendar day, not an instant: shown in UTC so no time zone moves it a day.
  const d = new Date(value + "T00:00:00Z");
  return <time dateTime={value}>{Number.isNaN(d.getTime()) ? value : d.toLocaleDateString(undefined, { timeZone: "UTC", dateStyle: "medium" })}</time>;
}

// ---- select ----

export function SelectInput(p: FieldInputProps) {
  return (
    <select {...aria(p)} className="bcrud-input" disabled={p.disabled} value={typeof p.value === "string" ? p.value : ""} onChange={(e) => p.onChange(e.target.value)}>
      <option value="">{p.def.required ? "Choose…" : "(none)"}</option>
      {selectOptions(p.def).map((o) => (
        <option key={o.value} value={o.value}>
          {o.label ?? o.value}
        </option>
      ))}
    </select>
  );
}
export function SelectDisplay({ def, value }: FieldDisplayProps) {
  if (typeof value !== "string" || value === "") return <Empty />;
  const o = selectOptions(def).find((x) => x.value === value);
  return <span>{o?.label ?? value}</span>;
}

// ---- multiline ----

export function MultilineInput(p: FieldInputProps) {
  const f = p.def as MultilineField;
  return (
    <textarea
      {...aria(p)}
      className="bcrud-input"
      rows={f.rows ?? 5}
      maxLength={f.maxLength}
      placeholder={f.placeholder}
      disabled={p.disabled}
      value={typeof p.value === "string" ? p.value : ""}
      onChange={(e) => p.onChange(e.target.value)}
    />
  );
}
export function MultilineDisplay({ value }: FieldDisplayProps) {
  return typeof value === "string" && value !== "" ? <div className="bcrud-text-multi">{value}</div> : <Empty />;
}

// ---- markdown (BLOG-1) ----

/** The source in a text area (the multiline input); the display renders it (markdown.ts, safe subset). */
export const MarkdownInput = MultilineInput;
export function MarkdownDisplay({ value }: FieldDisplayProps) {
  if (typeof value !== "string" || value === "") return <Empty />;
  return <div className="bcrud-markdown" dangerouslySetInnerHTML={{ __html: renderMarkdown(value) }} />;
}

// ---- tags (BLOG-1) ----

/** One text box, labels split on commas (the check folds blanks and duplicates). */
export function TagsInput(p: FieldInputProps) {
  const f = p.def as TagsField;
  const v = Array.isArray(p.value) ? p.value.join(", ") : typeof p.value === "string" ? p.value : "";
  return (
    <input {...aria(p)} className="bcrud-input" type="text" placeholder={(f.placeholder as string | undefined) ?? "label, another label"} disabled={p.disabled} value={v} onChange={(e) => p.onChange(e.target.value)} />
  );
}
export function TagsDisplay({ value }: FieldDisplayProps) {
  if (!Array.isArray(value) || value.length === 0) return <Empty />;
  return (
    <span className="bcrud-tags">
      {value.map((t) => (
        <span key={String(t)} className="bcrud-tag">
          {String(t)}
        </span>
      ))}
    </span>
  );
}

// ---- relation ----

/** One record of another collection, as a picker shows it. */
export interface RelationChoice { id: string; title: string }
/** The records of the collection with this slug. A rejection is shown as one line; the id box stays usable. */
export type RelationSource = ((slug: string) => Promise<RelationChoice[]>) & {
  /** Optional: forget what is cached for `slug` (every slug without one), so the next call reads again. */
  refresh?(slug?: string): void;
  /** Optional: call `onChange` when the records of `slug` may have changed (the cache is already dropped then).
   *  Resolves with the stop function. Without it, a picker re-reads when it gets focus. */
  watch?(slug: string, onChange: () => void): Promise<() => void>;
};

const RelationContext = createContext<RelationSource | undefined>(undefined);

/** Gives relation fields under it their choices. One read per slug while mounted (the source may cache more). */
export function RelationSourceProvider({ source, children }: { source: RelationSource; children: ReactNode }) {
  return <RelationContext.Provider value={source}>{children}</RelationContext.Provider>;
}

/** The choices of one related collection: `undefined` while loading or without a source. */
export function useRelationChoices(slug: string): { choices?: RelationChoice[]; error?: string; hasSource: boolean; refresh(): void } {
  const source = useContext(RelationContext);
  const [state, setState] = useState<{ choices?: RelationChoice[]; error?: string }>({});
  const [tick, setTick] = useState(0);
  const watching = useRef(false);
  // Follow the related collection: its records added or removed on this page or elsewhere show without a reopen.
  useEffect(() => {
    watching.current = false;
    if (!source?.watch) return;
    let stop: (() => void) | undefined;
    let gone = false;
    source.watch(slug, () => setTick((t) => t + 1)).then(
      (s) => (gone ? s() : ((stop = s), (watching.current = true))),
      () => {}, // no watch: the picker re-reads on focus instead
    );
    return () => {
      gone = true;
      watching.current = false;
      stop?.();
    };
  }, [source, slug]);
  const refresh = useCallback(() => {
    if (!source || watching.current) return;
    source.refresh?.(slug);
    setTick((t) => t + 1);
  }, [source, slug]);
  useEffect(() => {
    if (!source) return;
    let live = true;
    source(slug).then(
      (choices) => live && setState({ choices }),
      (e) => live && setState({ error: (e as Error)?.message ?? String(e) }),
    );
    return () => {
      live = false;
    };
  }, [source, slug, tick]);
  return { ...state, hasSource: source !== undefined, refresh };
}

export function RelationInput(p: FieldInputProps) {
  const f = p.def as RelationField;
  const { choices, error, hasSource, refresh } = useRelationChoices(f.collection);
  const value = typeof p.value === "string" ? p.value : "";
  if (!hasSource || error || !choices)
    return (
      <>
        <input {...aria(p)} className="bcrud-input" type="text" placeholder={`id in ${f.collection}`} disabled={p.disabled} value={value} onChange={(e) => p.onChange(e.target.value)} />
        {error && <p className="bcrud-hint">Could not list {f.collection}: {error}</p>}
      </>
    );
  const known = value === "" || choices.some((c) => c.id === value);
  return (
    <select {...aria(p)} className="bcrud-input" onFocus={refresh} disabled={p.disabled} value={value} onChange={(e) => p.onChange(e.target.value)}>
      <option value="">{choices.length ? (p.def.required ? "Choose…" : "(none)") : `(no records in ${f.collection})`}</option>
      {!known && <option value={value}>{value} (not found)</option>}
      {choices.map((c) => (
        <option key={c.id} value={c.id}>
          {c.title}
        </option>
      ))}
    </select>
  );
}
export function RelationDisplay({ def, value }: FieldDisplayProps) {
  const { choices } = useRelationChoices((def as RelationField).collection);
  if (typeof value !== "string" || value === "") return <Empty />;
  const hit = choices?.find((c) => c.id === value);
  return hit ? <span title={value}>{hit.title}</span> : <code className="bcrud-id">{value}</code>;
}

// ---- the registry entries ----

export const numberKind: FieldKind = { check: numberCheck, Input: NumberInput, Display: NumberDisplay, options: KIND_OPTION_RULES.number };
export const booleanKind: FieldKind = { check: booleanCheck, Input: BooleanInput, Display: BooleanDisplay, options: KIND_OPTION_RULES.boolean };
export const dateKind: FieldKind = { check: dateCheck, Input: DateInput, Display: DateDisplay, options: KIND_OPTION_RULES.date };
export const selectKind: FieldKind = { check: selectCheck, Input: SelectInput, Display: SelectDisplay, options: KIND_OPTION_RULES.select };
export const multilineKind: FieldKind = { check: multilineCheck, Input: MultilineInput, Display: MultilineDisplay, options: KIND_OPTION_RULES.multiline };
export const relationKind: FieldKind = { check: relationCheck, Input: RelationInput, Display: RelationDisplay, options: KIND_OPTION_RULES.relation };
export const markdownKind: FieldKind = { check: markdownCheck, Input: MarkdownInput, Display: MarkdownDisplay, options: KIND_OPTION_RULES.markdown };
export const tagsKind: FieldKind = { check: tagsCheck, Input: TagsInput, Display: TagsDisplay, options: KIND_OPTION_RULES.tags };

/** The kinds of this file (fields.tsx adds them to `BUILTIN_KINDS`). */
export const KIND_FIELDS: Readonly<Record<string, FieldKind>> = {
  number: numberKind, boolean: booleanKind, date: dateKind, select: selectKind, multiline: multilineKind, relation: relationKind,
};

/** BLOG-1: opt-in kinds. Register them like any custom kind: `kinds={EXTRA_KINDS}` on the provider or `mount()`, and
 *  `checksOf({...BUILTIN_KINDS, ...EXTRA_KINDS})` for a store you make yourself. */
export const EXTRA_KINDS: Readonly<Record<string, FieldKind>> = { markdown: markdownKind, tags: tagsKind };

/** The option rules of a set of kinds, for `parseCollection(doc, Object.keys(kinds), rulesOf(kinds))`. */
export function rulesOf(kinds: Readonly<Record<string, FieldKind>>): Record<string, OptionRule> {
  const out: Record<string, OptionRule> = {};
  for (const [t, k] of Object.entries(kinds)) if (k.options) out[t] = k.options;
  return out;
}
