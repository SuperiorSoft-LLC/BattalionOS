// SPDX-License-Identifier: Apache-2.0
// REF-PATH-0: the shared path case table (fixtures/path-cases.json), the `dev` column: what the local backend answers
// TODAY. It pins the drift from the OS (the `os` column, checked in crates/battalion-host/tests/fs.rs) so REF-PATH-2 can
// remove it on purpose; it is not the contract.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { createBos } from "../src/index";
import { localTransport } from "../src/local";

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
  it("the local and OS columns differ today (the F1 finding)", () => {
    expect(table.cases.filter((c) => c.os !== c.dev).length).toBeGreaterThan(0);
  });
});
