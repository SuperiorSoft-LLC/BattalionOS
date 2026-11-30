// SPDX-License-Identifier: MPL-2.0
// CRUD-6: collection.schema.json is the rule set `bos-pack bake` (Rust) reads. This keeps it equal to parseCollection:
// the same constants, and the same verdict on every shared case (collection-cases.json, also run by the Rust tests).
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { BUILTIN_FIELD_TYPES, COLLECTION_FORMAT, META_KEYS, parseCollection } from "../src/schema";

const root = join(__dirname, "..");
const schema = JSON.parse(readFileSync(join(root, "collection.schema.json"), "utf8"));
const cases: { name: string; ok: boolean; doc: unknown }[] = JSON.parse(readFileSync(join(__dirname, "collection-cases.json"), "utf8"));

describe("collection.schema.json", () => {
  it("has the constants of schema.ts", () => {
    expect(schema.properties.format.const).toBe(COLLECTION_FORMAT);
    expect(schema.$defs.field.properties.name.not.enum).toEqual([...META_KEYS]);
    expect(schema.$defs.field.properties.type.enum).toEqual([...BUILTIN_FIELD_TYPES]);
  });
  for (const c of cases)
    it(`case ${c.name}: ${c.ok ? "ok" : "refused"} like parseCollection`, () => expect(parseCollection(c.doc).ok).toBe(c.ok));
  for (const f of readdirSync(join(root, "starters")).filter((n) => n.endsWith(".json")))
    it(`starter ${f} passes`, () => expect(parseCollection(readFileSync(join(root, "starters", f), "utf8")).ok).toBe(true));
});
