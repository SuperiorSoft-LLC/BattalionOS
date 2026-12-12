// SPDX-License-Identifier: MPL-2.0
// CRUD-5: a relation picker's choices over the shared files, read through the other collection's kept definition.
import { localTransport } from "@battalionos/app-api";
import { describe, expect, it } from "vitest";
import { filesRelationSource, fsStore, loadCollection, writeDefinitionIfMissing, type OsCall } from "../src/index";

const people = loadCollection({ format: 1, slug: "people", titleField: "name", fields: [{ name: "name", type: "text", required: true }] });

describe("filesRelationSource", () => {
  it("lists the other collection by its kept definition, caches, and refreshes", async () => {
    const t = localTransport();
    let reads = 0;
    const os: OsCall = (cmd, args) => (cmd === "os_fs_read" && reads++, t.send(cmd, args));
    await expect(filesRelationSource(os)("people")).rejects.toThrow('no collection "people"');
    await writeDefinitionIfMissing(os, people);
    const s = fsStore(os, people, { makeId: () => "ann1" });
    await s.create({ name: "Ann" });
    const src = filesRelationSource(os);
    expect(await src("people")).toEqual([{ id: "ann1", title: "Ann" }]);
    const before = reads;
    await src("people");
    expect(reads).toBe(before); // cached
    src.refresh("people");
    await src("people");
    expect(reads).toBeGreaterThan(before);
  });
});
