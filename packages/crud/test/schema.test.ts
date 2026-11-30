// SPDX-License-Identifier: MPL-2.0
import { describe, expect, it } from "vitest";
import { checkValues, loadCollection, newId, parseCollection, readRecord, recordTitle } from "../src/index";

const notes = { format: 1, slug: "notes", label: "Notes", labelSingular: "Note", fields: [
  { name: "title", type: "text", label: "Title", required: true, maxLength: 20 },
  { name: "body", type: "text", label: "Body", multiline: true },
] };

function problems(doc: unknown, types?: string[]): string[] {
  const r = parseCollection(doc, types);
  return r.ok ? [] : r.problems.map((p) => `${p.path}: ${p.message}`);
}

describe("parseCollection", () => {
  it("reads a good definition and fills the defaults", () => {
    const c = loadCollection({ format: 1, slug: "tasks", fields: [{ name: "name", type: "text" }] });
    expect(c).toMatchObject({ slug: "tasks", label: "tasks", labelSingular: "tasks", titleField: "name" });
    expect(loadCollection(JSON.stringify(notes)).titleField).toBe("title");
  });

  it("lists every problem with its path", () => {
    const p = problems({ format: 2, slug: "Bad Slug", titleField: "nope", fields: [
      { name: "id", type: "text" },
      { name: "a", type: "text" },
      { name: "a", type: "text" },
      { name: "b", type: "rating" },
      { name: "c", type: "text", minLength: 5, maxLength: 2 },
      "x",
    ] });
    expect(p).toEqual([
      "format: format 2 is not supported (this package reads 1)",
      "slug: slug must be 1 to 64 lowercase letters, digits or '-', starting with a letter",
      'fields[0].name: "id" is kept for the record itself (id, createdAt, updatedAt)',
      'fields[2].name: "a" is used by an earlier field',
      'fields[3].type: type "rating" has no field component (known: text, number, boolean, date, select, multiline, relation)',
      "fields[4].minLength: minLength is more than maxLength",
      "fields[5]: a field must be an object",
      'titleField: titleField "nope" is not one of the fields',
    ]);
  });

  it("refuses what is not a collection, never throwing", () => {
    expect(problems("{oops")[0]).toMatch(/^: not JSON/);
    expect(problems([])).toEqual([": a collection must be a JSON object"]);
    expect(problems({ format: 1, slug: "x", fields: [] })).toEqual(["fields: fields must be a list of at least one field"]);
    expect(problems({ slug: "x", fields: [{ name: "a", type: "text" }] })).toEqual(["format: format is missing (this package reads 1)"]);
  });

  it("takes a field type the caller registers", () => {
    const doc = { format: 1, slug: "x", fields: [{ name: "stars", type: "rating", max: 5 }] };
    expect(problems(doc)).toHaveLength(1);
    expect(loadCollection(doc, ["text", "rating"]).fields[0]).toEqual({ name: "stars", type: "rating", max: 5 });
  });

  it("loadCollection throws one line with every problem", () => {
    expect(() => loadCollection({ format: 1, slug: "", fields: [] })).toThrow(/^bad collection: slug: .*; fields: /);
  });
});

describe("checkValues", () => {
  const c = loadCollection(notes);

  it("keeps only the fields, cleaned", () => {
    expect(checkValues(c, { title: "  Hi\nthere ", body: " a\nb ", id: "forged", extra: 1 })).toEqual({
      ok: true,
      values: { title: "Hi there", body: "a\nb" },
    });
  });

  it("says per field what is wrong", () => {
    expect(checkValues(c, { title: "   ", body: 5 })).toEqual({ ok: false, errors: { title: "Title is required", body: "Body must be text" } });
    expect(checkValues(c, { title: "x".repeat(21) })).toEqual({ ok: false, errors: { title: "Title takes at most 20 characters" } });
    expect(checkValues(c, null)).toEqual({ ok: false, errors: { title: "Title is required" } });
  });

  it("drops the NUL character", () => {
    expect(checkValues(c, { title: "a\u0000b" })).toEqual({ ok: true, values: { title: "ab" } });
  });
});

describe("records", () => {
  const c = loadCollection(notes);
  it("reads a stored record back through the same check", () => {
    const doc = { id: "abc", createdAt: "2026-01-01T00:00:00.000Z", updatedAt: "2026-01-01T00:00:00.000Z", title: "T", junk: true };
    expect(readRecord(c, doc)).toEqual({ ok: true, record: { id: "abc", createdAt: doc.createdAt, updatedAt: doc.updatedAt, title: "T" } });
    expect(readRecord(c, { ...doc, id: "../x" })).toEqual({ ok: false, reason: "no valid id" });
    expect(readRecord(c, { ...doc, title: "" })).toEqual({ ok: false, reason: "Title is required" });
    expect(readRecord(c, 3)).toEqual({ ok: false, reason: "not a JSON object" });
  });

  it("makes ids that sort by time", () => {
    const a = newId(1000, () => 0.5);
    const b = newId(20000, () => 0);
    expect(a < b).toBe(true);
    expect(a).toMatch(/^[0-9a-z]{9}-[0-9a-z]{8}$/);
  });

  it("titles a record by its title field", () => {
    expect(recordTitle(c, { id: "a", createdAt: "", updatedAt: "", title: "Hello" })).toBe("Hello");
    expect(recordTitle(c, { id: "a", createdAt: "", updatedAt: "" })).toBe("(untitled note)");
  });
});
