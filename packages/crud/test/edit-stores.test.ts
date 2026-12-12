// SPDX-License-Identifier: MPL-2.0
// update / remove of every store, against the SDK's local backend (the OS's shapes and refusal codes).
import { localTransport } from "@battalionos/app-api";
import { describe, expect, it } from "vitest";
import { appStore, fsStore, loadCollection, memoryStore, StoreError, type OsCall, type RecordStore } from "../src/index";

const c = loadCollection({ format: 1, slug: "notes", fields: [
  { name: "title", type: "text", required: true },
  { name: "body", type: "text", multiline: true },
] });

let tick = 0;
const clock = { now: () => new Date(Date.UTC(2026, 10, 29, 10, 0, tick++)) };

function call(): { os: OsCall; calls: { cmd: string; args: Record<string, unknown> }[] } {
  const t = localTransport();
  const calls: { cmd: string; args: Record<string, unknown> }[] = [];
  return { calls, os: (cmd, args) => (calls.push({ cmd, args }), t.send(cmd, args)) };
}

const kinds: [string, () => { s: RecordStore; os?: OsCall }][] = [
  ["fsStore", () => { const o = call(); return { s: fsStore(o.os, c, clock), os: o.os }; }],
  ["appStore", () => { const o = call(); return { s: appStore(o.os, c, clock), os: o.os }; }],
  ["memoryStore", () => ({ s: memoryStore(c, clock) })],
];

describe.each(kinds)("%s update / remove", (_name, make) => {
  it("updates the values, keeps id and createdAt, sets updatedAt", async () => {
    const { s } = make();
    const a = await s.create({ title: "One", body: "b" });
    const u = await s.update!(a.id, { title: " Two ", extra: 1 }, { expectUpdatedAt: a.updatedAt });
    expect(u).toMatchObject({ id: a.id, createdAt: a.createdAt, title: "Two" });
    expect(u.updatedAt > a.updatedAt).toBe(true);
    expect(u).not.toHaveProperty("body"); // a field left out is cleared, like a form sending no value
    expect(u).not.toHaveProperty("extra");
    expect(await s.get(a.id)).toEqual(u);
  });

  it("refuses bad values, a stale read and a missing record with typed errors", async () => {
    const { s } = make();
    const a = await s.create({ title: "One" });
    await expect(s.update!(a.id, { title: "" })).rejects.toMatchObject({ code: "invalid", fields: { title: "title is required" } });
    await s.update!(a.id, { title: "Changed elsewhere" });
    const e = await s.update!(a.id, { title: "Mine" }, { expectUpdatedAt: a.updatedAt }).catch((x) => x);
    expect(e).toBeInstanceOf(StoreError);
    expect(e.code).toBe("conflict");
    expect((await s.get(a.id))!.title).toBe("Changed elsewhere");
    await expect(s.update!("nope", { title: "x" })).rejects.toMatchObject({ code: "not_found" });
  });

  it("removes a record; a second remove is not_found", async () => {
    const { s } = make();
    const a = await s.create({ title: "One" });
    const b = await s.create({ title: "Two" });
    await s.remove!(a.id);
    expect((await s.list()).records.map((r) => r.id)).toEqual([b.id]);
    expect(await s.get(a.id)).toBeUndefined();
    await expect(s.remove!(a.id)).rejects.toMatchObject({ code: "not_found" });
    await expect(s.remove!("../escape")).rejects.toMatchObject({ code: "not_found" });
  });
});

describe("fsStore files", () => {
  it("rewrites the record file in place and trashes it on remove", async () => {
    const o = call();
    const s = fsStore(o.os, c, { ...clock, makeId: () => "r1" });
    await s.create({ title: "One" });
    await s.update!("r1", { title: "Two" });
    const raw = (await o.os("os_fs_read", { path: "Collections/notes/records/r1.json" })) as { data: string };
    expect(JSON.parse(raw.data).title).toBe("Two");
    expect(o.calls.find((x) => x.cmd === "os_fs_write" && x.args.overwrite === true)).toBeTruthy();
    await s.remove!("r1");
    expect(o.calls.map((x) => x.cmd)).toContain("os_fs_trash");
    expect(o.calls.map((x) => x.cmd)).not.toContain("os_fs_delete");
  });

  it("deletes for good on a root with no trash", async () => {
    const o = call();
    const os: OsCall = async (cmd, args) => {
      if (cmd === "os_fs_trash") throw new Error("this root has no trash; remove it with os_fs_delete [unsupported]");
      return o.os(cmd, args);
    };
    const s = fsStore(os, c, { makeId: () => "r1" });
    await s.create({ title: "One" });
    await s.remove!("r1");
    expect((await s.list()).records).toEqual([]);
    expect(o.calls.map((x) => x.cmd)).toContain("os_fs_delete");
  });

  it("passes an OS refusal through with its code", async () => {
    const o = call();
    const os: OsCall = async (cmd, args) => {
      if (cmd === "os_fs_trash") throw new Error("needs files.write [permission]");
      return o.os(cmd, args);
    };
    const s = fsStore(os, c, { makeId: () => "r1" });
    await s.create({ title: "One" });
    await expect(s.remove!("r1")).rejects.toMatchObject({ code: "permission" });
    expect(o.calls.map((x) => x.cmd)).not.toContain("os_fs_delete");
  });
});
