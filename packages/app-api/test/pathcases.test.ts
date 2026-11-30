// SPDX-License-Identifier: Apache-2.0
// REF-PATH-0/2: the shared path case table (fixtures/path-cases.json), the `dev` column: what the local backend answers.
// Since REF-PATH-2 it follows the OS's rules (the `os` column, checked against check_rel in crates/battalion-host/tests/fs.rs).
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { createBos } from "../src/index";
import { localTransport } from "../src/local";
import { checkRel } from "../src/pathrule";

const table = JSON.parse(readFileSync(new URL("../../../fixtures/path-cases.json", import.meta.url), "utf8")) as {
  cases: { path: string; os: string; dev: string }[];
};

describe("REF-PATH-0 local backend vs the shared path table", () => {
  for (const c of table.cases) {
    it(`${JSON.stringify(c.path)} -> ${c.dev}`, async () => {
      const bos = createBos(localTransport());
      // A path that is not refused reaches the (empty) tree and is not found.
      const want = c.dev === "ok" ? "not_found" : c.dev;
      await expect(bos.fs.readText(c.path)).rejects.toMatchObject({ code: want });
    });
  }
  it("the local and OS columns agree on every case (REF-PATH-2)", () => {
    expect(table.cases.filter((c) => c.os !== c.dev)).toEqual([]);
  });
  it("checkRel answers the os column directly", () => {
    for (const c of table.cases) expect("refused" in checkRel(c.path) ? "bad_path" : "ok", JSON.stringify(c.path)).toBe(c.os);
    expect("refused" in checkRel("a".repeat(1025))).toBe(true);
  });
});
