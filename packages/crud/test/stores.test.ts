// SPDX-License-Identifier: MPL-2.0
// The stores against the SDK's own local backend (@battalionos/app-api localTransport): the OS's result shapes and
// refusal codes, without the OS.
import { createBos, localTransport, type LocalOptions } from "@battalionos/app-api";
import { describe, expect, it } from "vitest";
import { appStore, fsStore, loadCollection, memoryStore, readDefinition, refusalCode, StoreError, writeDefinitionIfMissing, type OsCall } from "../src/index";

const c = loadCollection({ format: 1, slug: "notes", label: "Notes", labelSingular: "Note", fields: [
  { name: "title", type: "text", required: true },
  { name: "body", type: "text", multiline: true },
] });

function os(opts?: LocalOptions): { call: OsCall; calls: string[] } {
  const t = localTransport(opts);
  const calls: string[] = [];
  return { calls, call: (cmd, args) => (calls.push(cmd), t.send(cmd, args)) };
}

const fixed = { now: () => new Date("2026-11-29T10:00:00.000Z") };

describe("fsStore", () => {
  it("creates one JSON file per record and reads it back", async () => {
    const o = os();
    let n = 0;
    const s = fsStore(o.call, c, { ...fixed, makeId: () => `id${++n}` });
    expect(await s.list()).toEqual({ records: [], invalid: [] }); // no folder yet: empty, not an error
    const rec = await s.create({ title: "First", body: "line 1\nline 2" });
    expect(rec).toEqual({ id: "id1", createdAt: "2026-11-29T10:00:00.000Z", updatedAt: "2026-11-29T10:00:00.000Z", title: "First", body: "line 1\nline 2" });
    const raw = (await o.call("os_fs_read", { path: "Collections/notes/records/id1.json" })) as { data: string };
    expect(JSON.parse(raw.data)).toEqual(rec);
    await s.create({ title: "Second" });
    expect((await s.list()).records.map((r) => r.title)).toEqual(["First", "Second"]);
    expect(await s.get("id2")).toMatchObject({ title: "Second" });
    expect(await s.get("missing")).toBeUndefined();
    expect(await s.get("../escape")).toBeUndefined();
    expect(s.where).toBe("files: Collections/notes");
  });

  it("refuses bad values before any write", async () => {
    const o = os();
    const s = fsStore(o.call, c);
    const e = await s.create({ title: " " }).catch((x) => x);
    expect(e).toBeInstanceOf(StoreError);
    expect(e).toMatchObject({ code: "invalid", fields: { title: "title is required" } });
    expect(o.calls).not.toContain("os_fs_write");
  });

  it("never overwrites: a taken id is retried with a new one", async () => {
    const o = os({ files: { "Collections/notes/records/same.json": "{}" } });
    const ids = ["same", "fresh"];
    const s = fsStore(o.call, c, { makeId: () => ids.shift()! });
    expect((await s.create({ title: "x" })).id).toBe("fresh");
    const kept = (await o.call("os_fs_read", { path: "Collections/notes/records/same.json" })) as { data: string };
    expect(kept.data).toBe("{}");
  });

  it("reports what it cannot read instead of dropping it, and skips other files", async () => {
    const good = { id: "a1", createdAt: "x", updatedAt: "x", title: "ok" };
    const o = os({ files: {
      "Collections/notes/records/a1.json": JSON.stringify(good),
      "Collections/notes/records/b2.json": "{not json",
      "Collections/notes/records/c3.json": JSON.stringify({ ...good, id: "c3", title: "" }),
      "Collections/notes/records/d4.json": JSON.stringify({ ...good, id: "other" }),
      "Collections/notes/records/readme.txt": "hi",
    } });
    const r = await fsStore(o.call, c).list();
    expect(r.records.map((x) => x.id)).toEqual(["a1"]);
    expect(r.invalid).toEqual([
      { key: "b2.json", reason: "not JSON" },
      { key: "c3.json", reason: "title is required" },
      { key: "d4.json", reason: 'its id is "other"' },
    ]);
  });

  it("follows list pages and reads big records in chunks", async () => {
    const files: Record<string, string> = {};
    const body = "y".repeat(300);
    for (let i = 0; i < 7; i++) files[`Collections/notes/records/r${i}.json`] = JSON.stringify({ id: `r${i}`, createdAt: "x", updatedAt: "x", title: `t${i}`, body });
    const o = os({ files, listMax: 2, readMaxBytes: 64 });
    const r = await fsStore(o.call, c, { readConcurrency: 3 }).list();
    expect(r.records.map((x) => x.title)).toEqual(["t0", "t1", "t2", "t3", "t4", "t5", "t6"]);
    expect(r.records[6]!.body).toBe(body);
    expect(o.calls.filter((x) => x === "os_fs_list").length).toBe(4);
  });

  it("turns an OS refusal into one line with its code", async () => {
    const refusing: OsCall = async (cmd) => {
      throw new Error(`${cmd} needs the files.write permission in app.json [permission]`);
    };
    const e = await fsStore(refusing, c).create({ title: "x" }).catch((x) => x);
    expect(e).toBeInstanceOf(StoreError);
    expect(e.code).toBe("permission");
    expect(e.message).toBe("cannot make Collections/notes/records: os_fs_mkdir needs the files.write permission in app.json [permission]");
    const l = await fsStore(refusing, c).list().catch((x) => x);
    expect(l.code).toBe("permission");
  });

  it("works on another root and another folder", async () => {
    const seen: Record<string, unknown>[] = [];
    const t = localTransport();
    const call: OsCall = (cmd, args) => (seen.push(args), t.send(cmd, { ...args, root: undefined }));
    await fsStore(call, c, { root: "Data/cols", fsRoot: "nas" }).create({ title: "x" });
    expect(seen.every((a) => a.root === "nas")).toBe(true);
    expect(seen.some((a) => typeof a.path === "string" && a.path.startsWith("Data/cols/notes/records/"))).toBe(true);
  });
});

describe("the kept definition", () => {
  it("is written once beside the records and never replaced", async () => {
    const o = os();
    expect(await readDefinition(o.call, "notes")).toBeUndefined();
    expect(await writeDefinitionIfMissing(o.call, c)).toBe(true);
    expect(await readDefinition(o.call, "notes")).toEqual(c);
    expect(await writeDefinitionIfMissing(o.call, { ...c, label: "Changed" })).toBe(false);
    expect(await readDefinition(o.call, "notes")).toMatchObject({ label: "Notes" });
  });

  it("a definition that is not JSON is a clear refusal", async () => {
    const o = os({ files: { "Collections/notes/collection.json": "{" } });
    await expect(readDefinition(o.call, "notes")).rejects.toMatchObject({ code: "bad_definition" });
  });
});

describe("appStore and memoryStore", () => {
  it("appStore keeps records under crud/<slug>/ in the app's own store", async () => {
    const o = os();
    const s = appStore(o.call, c, { makeId: () => "k1" });
    await s.create({ title: "in store" });
    expect(await o.call("os_store_list", { prefix: "" })).toEqual(["crud/notes/k1"]);
    expect((await s.list()).records.map((r) => r.title)).toEqual(["in store"]);
    expect(await s.get("k1")).toMatchObject({ title: "in store" });
  });

  it("memoryStore holds records for the page only", async () => {
    const s = memoryStore(c);
    await s.create({ title: "m" });
    expect((await s.list()).records).toHaveLength(1);
  });

  it("works through bos.call of the SDK client, whose refusals are typed errors", async () => {
    const bos = createBos(localTransport({ files: { "Collections/notes/records/same.json": "{}" } }), "local");
    const ids = ["same", "next"];
    const s = fsStore((cmd, args) => bos.call(cmd, args), c, { makeId: () => ids.shift()! });
    expect((await s.create({ title: "x" })).id).toBe("next"); // mkdir's `exists` and the taken id are both understood
    expect(await s.get("gone")).toBeUndefined(); // `not_found`
    expect(await fsStore((cmd, args) => bos.call(cmd, args), loadCollection({ format: 1, slug: "empty", fields: [{ name: "a", type: "text" }] })).list()).toEqual({ records: [], invalid: [] });
  });

  it("refusalCode reads the code at the end of the OS text", () => {
    expect(refusalCode(new Error("no such file [not_found]"))).toBe("not_found");
    expect(refusalCode(new Error("plain"))).toBe("");
  });
});
