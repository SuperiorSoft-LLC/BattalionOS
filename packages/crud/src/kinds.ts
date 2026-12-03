// SPDX-License-Identifier: MPL-2.0
// The built-in field kinds after `text` (CRUD-5): number, boolean, date, select, multiline and relation. For each, the
// check of one value and the rule for the kind's own options in a definition. Framework-free, so a script, a store and a
// test use the same rule; the inputs and displays are in kind-fields.tsx. This file imports nothing at run time, so
// schema.ts and records.ts can both read it without an import cycle. docs/crud/DESIGN.md, "Field components".
import type { FieldBase, FieldDef, Problem } from "./schema";
import type { FieldCheck } from "./records";

/** The rule for a kind's own options: push one problem per bad option (path `fields[i].<option>`). */
export type OptionRule = (field: Record<string, unknown>, path: string, problems: Problem[]) => void;

export interface NumberField extends FieldBase { type: "number"; min?: number; max?: number; integer?: boolean; step?: number; placeholder?: string }
export type BooleanField = FieldBase & { type: "boolean" };
export interface DateField extends FieldBase { type: "date"; /** YYYY-MM-DD */ min?: string; max?: string }
export interface SelectOption { value: string; label?: string }
export interface SelectField extends FieldBase { type: "select"; /** Strings, or {value, label}. */ options: (string | SelectOption)[] }
export interface MultilineField extends FieldBase { type: "multiline"; minLength?: number; maxLength?: number; placeholder?: string; rows?: number }
export interface RelationField extends FieldBase { type: "relation"; /** The slug of the collection the id points into. */ collection: string }
/** BLOG-1: long text written in Markdown, shown rendered (markdown.ts: a small, safe subset; raw HTML is shown as text). */
export interface MarkdownField extends FieldBase { type: "markdown"; minLength?: number; maxLength?: number; placeholder?: string; rows?: number }
/** BLOG-1: a list of short labels. Kept as a JSON array of unique, trimmed strings; a form may give "a, b, c". */
export interface TagsField extends FieldBase { type: "tags"; /** At most this many labels. */ maxItems?: number; /** Each label at most this long. */ maxLength?: number }

const label = (f: FieldDef) => f.label ?? f.name;
const DAY = /^(\d{4})-(\d{2})-(\d{2})$/;
const REL_ID = /^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$/; // records.ts ID (a copy: no run-time import, see the head)
const SLUG = /^[a-z][a-z0-9-]{0,63}$/;

/** `YYYY-MM-DD` that is a real calendar day. */
export function isDay(v: unknown): v is string {
  if (typeof v !== "string") return false;
  const m = DAY.exec(v);
  if (!m) return false;
  const d = new Date(Date.UTC(+m[1]!, +m[2]! - 1, +m[3]!));
  return d.getUTCFullYear() === +m[1]! && d.getUTCMonth() === +m[2]! - 1 && d.getUTCDate() === +m[3]!;
}

/** The options of a select field as {value, label}. */
export function selectOptions(f: FieldDef): SelectOption[] {
  const o = (f as SelectField).options;
  return Array.isArray(o) ? o.map((x) => (typeof x === "string" ? { value: x } : x)) : [];
}

// ---- checks ----

export const numberCheck: FieldCheck = {
  check(def, raw) {
    const f = def as NumberField;
    if (raw === undefined || raw === null || (typeof raw === "string" && raw.trim() === "")) return {};
    const n = typeof raw === "number" ? raw : typeof raw === "string" ? Number(raw.trim()) : NaN;
    if (!Number.isFinite(n)) return { error: `${label(f)} must be a number` };
    if (f.integer && !Number.isInteger(n)) return { error: `${label(f)} must be a whole number` };
    if (f.min !== undefined && n < f.min) return { error: `${label(f)} must be ${f.min} or more` };
    if (f.max !== undefined && n > f.max) return { error: `${label(f)} must be ${f.max} or less` };
    return { value: n };
  },
};

/** `false` is a value: a required boolean only refuses a missing one. */
export const booleanCheck: FieldCheck = {
  check(def, raw) {
    if (raw === undefined || raw === null) return {};
    if (typeof raw !== "boolean") return { error: `${label(def)} must be true or false` };
    return { value: raw };
  },
};

export const dateCheck: FieldCheck = {
  check(def, raw) {
    const f = def as DateField;
    if (raw === undefined || raw === null || raw === "") return {};
    if (!isDay(raw)) return { error: `${label(f)} must be a date (YYYY-MM-DD)` };
    if (f.min !== undefined && raw < f.min) return { error: `${label(f)} must be on or after ${f.min}` };
    if (f.max !== undefined && raw > f.max) return { error: `${label(f)} must be on or before ${f.max}` };
    return { value: raw };
  },
};

export const selectCheck: FieldCheck = {
  check(def, raw) {
    if (raw === undefined || raw === null || raw === "") return {};
    if (typeof raw !== "string" || !selectOptions(def).some((o) => o.value === raw)) return { error: `${label(def)} must be one of the choices` };
    return { value: raw };
  },
};

/** Text that keeps its line breaks: the same cleaning and lengths as `text` with `multiline: true`. */
export const multilineCheck: FieldCheck = {
  check(def, raw) {
    const f = def as MultilineField;
    if (raw === undefined || raw === null) return {};
    if (typeof raw !== "string") return { error: `${label(f)} must be text` };
    const v = raw.replace(/\u0000/g, "").trim();
    if (v === "") return {};
    if (f.minLength !== undefined && v.length < f.minLength) return { error: `${label(f)} needs at least ${f.minLength} characters` };
    if (f.maxLength !== undefined && v.length > f.maxLength) return { error: `${label(f)} takes at most ${f.maxLength} characters` };
    return { value: v };
  },
};

/** The id of a record of `collection`. Whether that record still exists is the view's business, not the check's. */
export const relationCheck: FieldCheck = {
  check(def, raw) {
    if (raw === undefined || raw === null || raw === "") return {};
    if (typeof raw !== "string" || !REL_ID.test(raw)) return { error: `${label(def)} must be the id of a record` };
    return { value: raw };
  },
};

/** Markdown is text with its line breaks kept: the `multiline` rule (the rendering is the display's business). */
export const markdownCheck: FieldCheck = { check: (def, raw) => multilineCheck.check(def, raw) };

/** Labels: an array of strings, or one string split on commas. Trimmed, blanks dropped, duplicates (any case) folded. */
export const tagsCheck: FieldCheck = {
  check(def, raw) {
    const f = def as TagsField;
    if (raw === undefined || raw === null || raw === "") return {};
    const list = typeof raw === "string" ? raw.split(",") : Array.isArray(raw) ? raw : undefined;
    if (!list || list.some((t) => typeof t !== "string")) return { error: `${label(f)} must be a list of labels` };
    const out: string[] = [];
    const seen = new Set<string>();
    for (const t of list as string[]) {
      const v = t.replace(/[\u0000\r\n]+/g, " ").trim();
      if (v === "" || seen.has(v.toLowerCase())) continue;
      if (f.maxLength !== undefined && v.length > f.maxLength) return { error: `${label(f)}: "${v}" takes more than ${f.maxLength} characters` };
      seen.add(v.toLowerCase());
      out.push(v);
    }
    if (out.length === 0) return {};
    if (f.maxItems !== undefined && out.length > f.maxItems) return { error: `${label(f)} takes at most ${f.maxItems} labels` };
    return { value: out };
  },
};

/** The checks of the kinds in this file (records.ts adds them to `BUILTIN_CHECKS`). */
export const KIND_CHECKS: Readonly<Record<string, FieldCheck>> = {
  number: numberCheck, boolean: booleanCheck, date: dateCheck, select: selectCheck, multiline: multilineCheck, relation: relationCheck,
};

/** BLOG-1: the checks of the opt-in kinds (`EXTRA_KINDS`): not built in, so existing definitions and bos-pack read as before. */
export const EXTRA_CHECKS: Readonly<Record<string, FieldCheck>> = { markdown: markdownCheck, tags: tagsCheck };

// ---- option rules ----

function bad(problems: Problem[], path: string, key: string, message: string) {
  problems.push({ path: `${path}.${key}`, message });
}
function optNumber(f: Record<string, unknown>, key: string, path: string, problems: Problem[]): number | undefined {
  const v = f[key];
  if (v === undefined) return undefined;
  if (typeof v !== "number" || !Number.isFinite(v)) return bad(problems, path, key, `${key} must be a number`), undefined;
  return v;
}
function optCount(f: Record<string, unknown>, key: string, path: string, problems: Problem[]): number | undefined {
  const v = f[key];
  if (v === undefined) return undefined;
  if (typeof v !== "number" || !Number.isInteger(v) || v < 0) return bad(problems, path, key, `${key} must be a whole number of 0 or more`), undefined;
  return v;
}
function optFlag(f: Record<string, unknown>, key: string, path: string, problems: Problem[]) {
  if (f[key] !== undefined && typeof f[key] !== "boolean") bad(problems, path, key, `${key} must be true or false`);
}
function optText(f: Record<string, unknown>, key: string, path: string, problems: Problem[]) {
  const v = f[key];
  if (v !== undefined && (typeof v !== "string" || v.trim() === "")) bad(problems, path, key, `${key} must be a non-empty string`);
}

export const KIND_OPTION_RULES: Readonly<Record<string, OptionRule>> = {
  number(f, p, problems) {
    const min = optNumber(f, "min", p, problems);
    const max = optNumber(f, "max", p, problems);
    if (min !== undefined && max !== undefined && min > max) bad(problems, p, "min", "min is more than max");
    optFlag(f, "integer", p, problems);
    const step = optNumber(f, "step", p, problems);
    if (step !== undefined && step <= 0) bad(problems, p, "step", "step must be more than 0");
    optText(f, "placeholder", p, problems);
  },
  boolean() {},
  date(f, p, problems) {
    for (const k of ["min", "max"]) if (f[k] !== undefined && !isDay(f[k])) bad(problems, p, k, `${k} must be a date (YYYY-MM-DD)`);
    if (isDay(f.min) && isDay(f.max) && f.min > f.max) bad(problems, p, "min", "min is after max");
  },
  select(f, p, problems) {
    const o = f.options;
    if (!Array.isArray(o) || o.length === 0) return bad(problems, p, "options", "options must be a list of at least one choice");
    const seen = new Set<string>();
    o.forEach((x, i) => {
      const v = typeof x === "string" ? x : typeof x === "object" && x !== null ? (x as SelectOption).value : undefined;
      const l = typeof x === "object" && x !== null ? (x as SelectOption).label : undefined;
      if (typeof v !== "string" || v === "") bad(problems, p, `options[${i}]`, "a choice is a non-empty string or {value, label}");
      else if (seen.has(v)) bad(problems, p, `options[${i}]`, `"${v}" is an earlier choice`);
      else seen.add(v);
      if (l !== undefined && typeof l !== "string") bad(problems, p, `options[${i}].label`, "label must be a string");
    });
  },
  multiline(f, p, problems) {
    const min = optCount(f, "minLength", p, problems);
    const max = optCount(f, "maxLength", p, problems);
    if (min !== undefined && max !== undefined && min > max) bad(problems, p, "minLength", "minLength is more than maxLength");
    const rows = optCount(f, "rows", p, problems);
    if (rows === 0) bad(problems, p, "rows", "rows must be 1 or more");
    optText(f, "placeholder", p, problems);
  },
  relation(f, p, problems) {
    if (typeof f.collection !== "string" || !SLUG.test(f.collection)) bad(problems, p, "collection", "collection must be the slug of another collection");
  },
  markdown(f, p, problems) {
    KIND_OPTION_RULES.multiline!(f, p, problems);
  },
  tags(f, p, problems) {
    const n = optCount(f, "maxItems", p, problems);
    if (n === 0) bad(problems, p, "maxItems", "maxItems must be 1 or more");
    const l = optCount(f, "maxLength", p, problems);
    if (l === 0) bad(problems, p, "maxLength", "maxLength must be 1 or more");
  },
};
