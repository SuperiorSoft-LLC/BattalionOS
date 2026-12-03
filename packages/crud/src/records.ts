// SPDX-License-Identifier: MPL-2.0
// Records: what a collection holds, and the check every write goes through. A value comes from a form, an agent or a
// file on disk; none of them is trusted. `checkValues` keeps only the collection's own fields, runs each field type's
// check, and says per field what is wrong. No framework here: the views, a script and a test all use the same check.
import { fieldLabel, TEXT_FORMATS, type Collection, type FieldDef, type TextField } from "./schema";
import { KIND_CHECKS } from "./kinds";

export interface RecordMeta {
  /** Unique in its collection. Sortable by creation time (see `newId`). */
  id: string;
  /** ISO 8601 UTC. */
  createdAt: string;
  updatedAt: string;
}

/** A record: the meta keys plus one value per field (a field with no value is left out). */
export type CrudRecord = RecordMeta & { [field: string]: unknown };

/** The values of a record, without the meta keys. */
export type Values = Record<string, unknown>;

/** How a field type checks and cleans one value. `undefined` back means "no value". */
export interface FieldCheck {
  check(def: FieldDef, raw: unknown): { value?: unknown; error?: string };
}

export const textCheck: FieldCheck = {
  check(def, raw) {
    const f = def as TextField;
    if (raw === undefined || raw === null) return {};
    if (typeof raw !== "string") return { error: `${fieldLabel(f)} must be text` };
    // One-line text loses its line breaks; every text loses the NUL character and surrounding space.
    let v = raw.replace(/\u0000/g, "");
    if (!f.multiline) v = v.replace(/[\r\n]+/g, " ");
    v = v.trim();
    if (v === "") return {};
    if (f.minLength !== undefined && v.length < f.minLength) return { error: `${fieldLabel(f)} needs at least ${f.minLength} characters` };
    if (f.maxLength !== undefined && v.length > f.maxLength) return { error: `${fieldLabel(f)} takes at most ${f.maxLength} characters` };
    const fmt = f.format !== undefined ? TEXT_FORMATS[f.format] : undefined;
    if (fmt && !fmt.pattern.test(v)) return { error: f.patternMessage ?? `${fieldLabel(f)} ${fmt.message}` };
    if (f.pattern !== undefined && !wholeMatch(f.pattern, v)) return { error: f.patternMessage ?? `${fieldLabel(f)} is not in the right form` };
    return { value: v };
  },
};

/** The whole value matches `pattern` (anchored here, so `[0-9]+` does not pass "a1"). A pattern that does not compile refuses. */
function wholeMatch(pattern: string, v: string): boolean {
  try {
    return new RegExp(`^(?:${pattern})$`, "u").test(v);
  } catch {
    return false;
  }
}

/** The checks of the built-in field types. An app adds its own beside these (`{...BUILTIN_CHECKS, rating: myCheck}`). */
export const BUILTIN_CHECKS: Readonly<Record<string, FieldCheck>> = { text: textCheck, ...KIND_CHECKS };

export type Checked = { ok: true; values: Values } | { ok: false; errors: Record<string, string> };

/**
 * Check the values for a new or changed record. Keys that are not fields of the collection are dropped (the meta keys
 * among them: the store sets those). A required field with no value is an error.
 */
export function checkValues(c: Collection, input: unknown, checks: Readonly<Record<string, FieldCheck>> = BUILTIN_CHECKS): Checked {
  const raw = typeof input === "object" && input !== null && !Array.isArray(input) ? (input as Record<string, unknown>) : {};
  const values: Values = {};
  const errors: Record<string, string> = {};
  for (const f of c.fields) {
    const check = checks[f.type];
    if (!check) {
      errors[f.name] = `no check for field type "${f.type}"`;
      continue;
    }
    let given = raw[f.name];
    // BLOG-1 `slugFrom`: an empty value is made from the other field.
    const from = (f as TextField).slugFrom;
    if (f.type === "text" && typeof from === "string" && (given === undefined || given === null || (typeof given === "string" && given.trim() === "")) && typeof raw[from] === "string")
      given = slugify(raw[from] as string) || undefined;
    const r = check.check(f, given);
    if (r.error) errors[f.name] = r.error;
    else if (r.value === undefined) {
      if (f.required) errors[f.name] = `${fieldLabel(f)} is required`;
    } else values[f.name] = r.value;
  }
  return Object.keys(errors).length ? { ok: false, errors } : { ok: true, values };
}

/**
 * A record read back from storage: the meta keys must be there and right, and the values are put through the same check.
 * A record that fails is not dropped silently: it comes back as `invalid` with the reason, so a view can show it.
 */
export function readRecord(c: Collection, doc: unknown, checks: Readonly<Record<string, FieldCheck>> = BUILTIN_CHECKS):
  | { ok: true; record: CrudRecord }
  | { ok: false; reason: string } {
  if (typeof doc !== "object" || doc === null || Array.isArray(doc)) return { ok: false, reason: "not a JSON object" };
  const d = doc as Record<string, unknown>;
  if (typeof d.id !== "string" || !ID.test(d.id)) return { ok: false, reason: "no valid id" };
  if (typeof d.createdAt !== "string" || typeof d.updatedAt !== "string") return { ok: false, reason: "no createdAt/updatedAt" };
  const r = checkValues(c, d, checks);
  if (!r.ok) return { ok: false, reason: Object.values(r.errors).join("; ") };
  return { ok: true, record: { id: d.id, createdAt: d.createdAt, updatedAt: d.updatedAt, ...r.values } };
}

/** An id: what `newId` makes, or any 1 to 64 safe characters (a record an agent wrote by hand). Also a safe file name. */
export const ID = /^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$/;

/**
 * A new id: the time in ms (base 36, fixed width, so ids sort by creation) and 8 random characters.
 * `now` and `random` are injectable for tests.
 */
export function newId(now: number = Date.now(), random: () => number = Math.random): string {
  let tail = "";
  for (let i = 0; i < 8; i++) tail += Math.floor(random() * 36).toString(36);
  return now.toString(36).padStart(9, "0") + "-" + tail;
}

/** BLOG-1: a url-safe name made from text: lowercase letters and digits, words joined by "-", accents dropped, at most 80. */
export function slugify(text: string): string {
  return text
    .normalize("NFKD")
    .replace(/\p{M}+/gu, "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 80)
    .replace(/-+$/, "");
}

/** BLOG-1: per `unique` field, why `values` may not be saved beside `records` (the record `exceptId` itself is skipped).
 *  Text is compared without case; an empty value is never compared. Empty object = no clash. */
export function uniqueErrors(c: Collection, records: readonly CrudRecord[], values: Values, exceptId?: string): Record<string, string> {
  const errors: Record<string, string> = {};
  const norm = (v: unknown) => (typeof v === "string" ? v.toLowerCase() : JSON.stringify(v));
  for (const f of c.fields) {
    const v = values[f.name];
    if (!f.unique || v === undefined || v === null || v === "") continue;
    if (records.some((r) => r.id !== exceptId && r[f.name] !== undefined && norm(r[f.name]) === norm(v)))
      errors[f.name] = `${fieldLabel(f)} "${String(v)}" is already used`;
  }
  return errors;
}

/** The title a list row shows. */
export function recordTitle(c: Collection, r: CrudRecord): string {
  const v = r[c.titleField];
  return typeof v === "string" && v !== "" ? v : `(untitled ${c.labelSingular.toLowerCase()})`;
}
