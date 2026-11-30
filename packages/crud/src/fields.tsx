// SPDX-License-Identifier: MPL-2.0
// Field kinds: per field type, the check (records.ts), the input a form draws and how a read view shows a value.
// An app adds a type, or replaces `text`, by passing its own kinds to <CollectionProvider kinds={...}> (docs/crud/DESIGN.md,
// "Override or replace"). The markup mirrors the kit's Field block (label, control, one hint line).
import type { ComponentType, ReactNode } from "react";
import { textCheck, type FieldCheck } from "./records";
import { KIND_FIELDS } from "./kind-fields";
import type { OptionRule } from "./kinds";
import { fieldLabel, type FieldDef, type TextField } from "./schema";

export interface FieldInputProps {
  def: FieldDef;
  /** The id of the control (the label points at it). */
  id: string;
  value: unknown;
  onChange(value: unknown): void;
  error?: string;
  disabled?: boolean;
}

export interface FieldDisplayProps {
  def: FieldDef;
  value: unknown;
}

export interface FieldKind {
  check: FieldCheck;
  Input: ComponentType<FieldInputProps>;
  Display: ComponentType<FieldDisplayProps>;
  /** The rule for the kind's own options in a definition (`rulesOf(kinds)` hands these to `parseCollection`). */
  options?: OptionRule;
}

export function TextInput({ def, id, value, onChange, error, disabled }: FieldInputProps) {
  const f = def as TextField;
  const common = {
    id,
    name: f.name,
    className: "bcrud-input",
    value: typeof value === "string" ? value : "",
    placeholder: f.placeholder,
    maxLength: f.maxLength,
    required: f.required,
    disabled,
    "aria-invalid": error ? true : undefined,
    "aria-describedby": error ? `${id}-error` : f.hint ? `${id}-hint` : undefined,
  };
  return f.multiline ? (
    <textarea {...common} rows={5} onChange={(e) => onChange(e.target.value)} />
  ) : (
    <input {...common} type={f.format === "email" ? "email" : f.format === "url" ? "url" : "text"} onChange={(e) => onChange(e.target.value)} />
  );
}

export function TextDisplay({ def, value }: FieldDisplayProps) {
  if (typeof value !== "string" || value === "") return <span className="bcrud-empty">—</span>;
  return (def as TextField).multiline ? <div className="bcrud-text-multi">{value}</div> : <span>{value}</span>;
}

export const textKind: FieldKind = { check: textCheck, Input: TextInput, Display: TextDisplay };

/** The kinds this package ships. */
export const BUILTIN_KINDS: Readonly<Record<string, FieldKind>> = { text: textKind, ...KIND_FIELDS };

/** One labelled field: label, the kind's input, then the error or the hint. */
export function FieldRow({ def, id, children, error }: { def: FieldDef; id: string; children: ReactNode; error?: string }) {
  return (
    <div className="bcrud-field" data-field={def.name}>
      <label className="bcrud-label" htmlFor={id}>
        {fieldLabel(def)}
        {def.required && <span className="bcrud-required" aria-hidden="true"> *</span>}
      </label>
      {children}
      {error ? (
        <p className="bcrud-error-line" id={`${id}-error`} role="alert">
          {error}
        </p>
      ) : (
        def.hint && (
          <p className="bcrud-hint" id={`${id}-hint`}>
            {def.hint}
          </p>
        )
      )}
    </div>
  );
}
