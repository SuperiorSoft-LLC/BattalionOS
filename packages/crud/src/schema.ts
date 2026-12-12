// SPDX-License-Identifier: MPL-2.0
// The collection definition: a JSON document that names a collection and its fields (docs/crud/DESIGN.md, "The collection
// schema"). `parseCollection` checks one and never throws: a bad definition comes back as a list of problems, each with
// the JSON path it is about, so an agent that wrote the file can fix it from the message alone.
import { KIND_OPTION_RULES, type OptionRule } from "./kinds";

/** The version of the collection format this package reads. A newer `format` is refused, never guessed at. */
export const COLLECTION_FORMAT = 1;

/** The record keys the package owns. A field may not use one of these names. */
export const META_KEYS = ["id", "createdAt", "updatedAt"] as const;

/** The field types this package ships. An app adds its own by giving a field component for the type (fields.tsx). */
export const BUILTIN_FIELD_TYPES = ["text", "number", "boolean", "date", "select", "multiline", "relation"] as const;

export interface FieldBase {
  /** The key of the value in a record: letters, digits and `_`, starting with a letter. */
  name: string;
  /** The field's type: `text`, or a type an app registers. */
  type: string;
  /** What the form and the list show. Defaults to `name`. */
  label?: string;
  /** A record without a value here is refused. */
  required?: boolean;
  /** One line under the input. */
  hint?: string;
  /** BLOG-1: no two records of the collection may hold the same value here (an empty value is not compared). The
   *  stores refuse a create or update that would repeat one, with code `invalid` and the field named. */
  unique?: boolean;
  /** Any further options of a custom field type, kept as written. */
  [option: string]: unknown;
}

export interface TextField extends FieldBase {
  type: "text";
  /** A text area instead of one line. */
  multiline?: boolean;
  minLength?: number;
  maxLength?: number;
  placeholder?: string;
  /** A regular expression (JS, `u` flag) the whole value must match. */
  pattern?: string;
  /** What a value that does not match is told. Default: "<label> is not in the right form". */
  patternMessage?: string;
  /** A named pattern: `email` (a pattern given beside it is checked too). */
  format?: "email" | "url";
  /** BLOG-1: when left empty, the value is made from this other field (`slugify`: lowercase words joined by "-"). */
  slugFrom?: string;
}

/** The patterns the `format` shorthand of a text field names. */
export const TEXT_FORMATS: Readonly<Record<string, { pattern: RegExp; message: string }>> = {
  email: { pattern: /^[^\s@]+@[^\s@.]+(\.[^\s@.]+)+$/u, message: "must be an email address" },
  url: { pattern: /^https?:\/\/[^\s/$.?#][^\s]*$/iu, message: "must be a web address (http:// or https://)" },
};

export type FieldDef = TextField | FieldBase;

export interface Collection {
  format: typeof COLLECTION_FORMAT;
  /** The collection's id: lowercase letters, digits and `-`. It is also its folder name. */
  slug: string;
  /** The plural name ("Notes"). Defaults to the slug. */
  label: string;
  /** The singular name ("Note"). Defaults to the label. */
  labelSingular: string;
  /** The field a list row shows as its title. Defaults to the first field. */
  titleField: string;
  fields: FieldDef[];
}

export interface Problem {
  /** A JSON path into the document (`fields[1].name`), or `""` for the whole document. */
  path: string;
  message: string;
}

export type Parsed<T> = { ok: true; value: T } | { ok: false; problems: Problem[] };

const SLUG = /^[a-z][a-z0-9-]{0,63}$/;
const NAME = /^[A-Za-z][A-Za-z0-9_]{0,63}$/;

function isObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function optString(o: Record<string, unknown>, key: string, path: string, problems: Problem[]): string | undefined {
  const v = o[key];
  if (v === undefined) return undefined;
  if (typeof v !== "string" || v.trim() === "") {
    problems.push({ path: path ? `${path}.${key}` : key, message: `${key} must be a non-empty string` });
    return undefined;
  }
  return v;
}

function optCount(o: Record<string, unknown>, key: string, path: string, problems: Problem[]): number | undefined {
  const v = o[key];
  if (v === undefined) return undefined;
  if (typeof v !== "number" || !Number.isInteger(v) || v < 0) {
    problems.push({ path: `${path}.${key}`, message: `${key} must be a whole number of 0 or more` });
    return undefined;
  }
  return v;
}

/**
 * Check a collection definition (already parsed from JSON, or the JSON text itself).
 * `knownTypes` are the field types the caller can show: the built-in ones plus any it registers. A field of another type
 * is a problem, so a definition never loads into a view that cannot draw it.
 */
export function parseCollection(
  input: unknown,
  knownTypes: readonly string[] = BUILTIN_FIELD_TYPES,
  /** The option rules per type (a kind's `options`, `rulesOf(kinds)`). Default: the built-in kinds' rules. */
  optionRules: Readonly<Record<string, OptionRule>> = KIND_OPTION_RULES,
): Parsed<Collection> {
  let doc = input;
  if (typeof input === "string") {
    try {
      doc = JSON.parse(input);
    } catch (e) {
      return { ok: false, problems: [{ path: "", message: `not JSON: ${(e as Error).message}` }] };
    }
  }
  const problems: Problem[] = [];
  if (!isObject(doc)) return { ok: false, problems: [{ path: "", message: "a collection must be a JSON object" }] };

  if (doc.format === undefined) problems.push({ path: "format", message: `format is missing (this package reads ${COLLECTION_FORMAT})` });
  else if (doc.format !== COLLECTION_FORMAT)
    problems.push({ path: "format", message: `format ${JSON.stringify(doc.format)} is not supported (this package reads ${COLLECTION_FORMAT})` });

  const slug = doc.slug;
  if (typeof slug !== "string" || !SLUG.test(slug))
    problems.push({ path: "slug", message: "slug must be 1 to 64 lowercase letters, digits or '-', starting with a letter" });

  const label = optString(doc, "label", "", problems);
  const labelSingular = optString(doc, "labelSingular", "", problems);

  const fields: FieldDef[] = [];
  if (!Array.isArray(doc.fields) || doc.fields.length === 0) {
    problems.push({ path: "fields", message: "fields must be a list of at least one field" });
  } else {
    const seen = new Set<string>();
    doc.fields.forEach((f, i) => {
      const p = `fields[${i}]`;
      if (!isObject(f)) {
        problems.push({ path: p, message: "a field must be an object" });
        return;
      }
      const before = problems.length;
      const name = f.name;
      if (typeof name !== "string" || !NAME.test(name)) {
        problems.push({ path: `${p}.name`, message: "name must be letters, digits or '_', starting with a letter (at most 64)" });
      } else if ((META_KEYS as readonly string[]).includes(name)) {
        problems.push({ path: `${p}.name`, message: `"${name}" is kept for the record itself (${META_KEYS.join(", ")})` });
      } else if (seen.has(name)) {
        problems.push({ path: `${p}.name`, message: `"${name}" is used by an earlier field` });
      } else seen.add(name);
      if (typeof f.type !== "string") problems.push({ path: `${p}.type`, message: "type must be a string" });
      else if (!knownTypes.includes(f.type))
        problems.push({ path: `${p}.type`, message: `type "${f.type}" has no field component (known: ${knownTypes.join(", ")})` });
      optString(f, "label", p, problems);
      optString(f, "hint", p, problems);
      if (f.required !== undefined && typeof f.required !== "boolean")
        problems.push({ path: `${p}.required`, message: "required must be true or false" });
      if (f.unique !== undefined && typeof f.unique !== "boolean")
        problems.push({ path: `${p}.unique`, message: "unique must be true or false" });
      if (f.type === "text") {
        const min = optCount(f, "minLength", p, problems);
        const max = optCount(f, "maxLength", p, problems);
        if (min !== undefined && max !== undefined && min > max)
          problems.push({ path: `${p}.minLength`, message: "minLength is more than maxLength" });
        if (f.multiline !== undefined && typeof f.multiline !== "boolean")
          problems.push({ path: `${p}.multiline`, message: "multiline must be true or false" });
        optString(f, "placeholder", p, problems);
        const pat = optString(f, "pattern", p, problems);
        if (pat !== undefined) {
          try {
            new RegExp(pat, "u");
          } catch {
            problems.push({ path: `${p}.pattern`, message: "pattern must be a regular expression" });
          }
        }
        optString(f, "patternMessage", p, problems);
        const from = optString(f, "slugFrom", p, problems);
        if (from !== undefined && (from === f.name || !Array.isArray(doc.fields) || !doc.fields.some((o) => isObject(o) && o.name === from)))
          problems.push({ path: `${p}.slugFrom`, message: `slugFrom "${from}" must name another field` });
        if (f.format !== undefined && (typeof f.format !== "string" || !(f.format in TEXT_FORMATS)))
          problems.push({ path: `${p}.format`, message: `format must be one of: ${Object.keys(TEXT_FORMATS).join(", ")}` });
      } else if (typeof f.type === "string" && knownTypes.includes(f.type)) optionRules[f.type]?.(f, p, problems);
      if (problems.length === before) fields.push({ ...f } as FieldDef);
    });
  }

  let titleField = typeof doc.titleField === "string" ? doc.titleField : undefined;
  if (doc.titleField !== undefined && typeof doc.titleField !== "string")
    problems.push({ path: "titleField", message: "titleField must be a field name" });
  else if (titleField !== undefined && Array.isArray(doc.fields) && !doc.fields.some((f) => isObject(f) && f.name === titleField))
    problems.push({ path: "titleField", message: `titleField "${titleField}" is not one of the fields` });

  if (problems.length) return { ok: false, problems };
  titleField ??= fields[0]!.name;
  const finalLabel = label ?? (slug as string);
  return {
    ok: true,
    value: { format: COLLECTION_FORMAT, slug: slug as string, label: finalLabel, labelSingular: labelSingular ?? finalLabel, titleField, fields },
  };
}

/** `parseCollection`, throwing one error that lists every problem. For code that ships its own, known-good definition. */
export function loadCollection(input: unknown, knownTypes?: readonly string[], optionRules?: Readonly<Record<string, OptionRule>>): Collection {
  const r = parseCollection(input, knownTypes, optionRules);
  if (r.ok) return r.value;
  throw new Error("bad collection: " + r.problems.map((p) => (p.path ? `${p.path}: ${p.message}` : p.message)).join("; "));
}

/** The label a field shows. */
export function fieldLabel(f: FieldDef): string {
  return f.label ?? f.name;
}
