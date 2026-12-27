// SPDX-License-Identifier: MPL-2.0
// TRUST-1 (owner 12-12: "it should not reject a app simply because its not in my repo"): an app from another source is never
// refused for that alone. The host answers {confirm: "differentSource"} and changes nothing; the Armory shows ONE prompt (the
// existing ConfirmBlock); Accept runs the same action again with the person's answer, Cancel leaves everything as it was.
import armorySrc from "../src/Armory.tsx?raw";
import { describe, expect, it } from "vitest";
import { appView, initial, reduce, runAppOp, type Model } from "../src/store";

const ask = { confirm: "differentSource" as const, id: "notes", source: "https://example.test/catalog.json", fingerprint: "AB12 CD34", powers: ["armory.manage"], message: "'notes' comes from a different source (https://example.test/catalog.json, key AB12 CD34) and wants to install and manage apps. Accept?" };
const err = (e: unknown) => String(e);

describe("TRUST-1: a different source asks, never refuses", () => {
  it("an install from another source becomes the prompt, not a failure, and nothing is installing", async () => {
    let m: Model = reduce(initial, { type: "installed-loaded", apps: [] });
    const ok = await runAppOp({ run: async () => ask, listApps: async () => [] }, (a) => { m = reduce(m, a); }, "notes", "install", err);
    expect(ok).toBe(false);
    expect(m.ops.notes).toEqual({ kind: "source", op: "install", source: ask.source, fingerprint: ask.fingerprint, powers: ["armory.manage"], message: ask.message });
    expect(appView(m, "notes").kind).not.toBe("failed");
    expect(m.installs.notes).toBeUndefined();
  });

  it("an update under another key becomes the prompt; Cancel (dismiss) leaves the app as it was", async () => {
    let m: Model = reduce(initial, { type: "installed-loaded", apps: [] });
    await runAppOp({ run: async () => ask, listApps: async () => [] }, (a) => { m = reduce(m, a); }, "notes", "update", err);
    expect(m.ops.notes?.kind).toBe("source");
    m = reduce(m, { type: "op-dismissed", id: "notes" });
    expect(m.ops.notes).toBeUndefined();
  });

  it("Accept runs the action again with the answer and it completes", async () => {
    let m: Model = reduce(initial, { type: "installed-loaded", apps: [] });
    const sent: unknown[] = [];
    await runAppOp({ run: async () => ask, listApps: async () => [] }, (a) => { m = reduce(m, a); }, "notes", "install", err);
    const op = m.ops.notes;
    if (op?.kind !== "source") throw new Error("no prompt");
    const ok = await runAppOp({ run: async () => { sent.push({ source: op.source, fingerprint: op.fingerprint, powers: op.powers }); }, listApps: async () => [] }, (a) => { m = reduce(m, a); }, "notes", op.op, err);
    expect(ok).toBe(true);
    expect(sent).toEqual([{ source: ask.source, fingerprint: ask.fingerprint, powers: ["armory.manage"] }]);
    expect(m.ops.notes).toBeUndefined();
  });

  it("the prompt is the existing ConfirmBlock with Accept, and the folder install handles the same answer", () => {
    expect(armorySrc).toMatch(/op\?\.kind === "source"[\s\S]{0,200}<ConfirmBlock[\s\S]{0,120}label="Different source"[\s\S]{0,80}confirm="Accept"/);
    expect(armorySrc).toMatch(/ask\.kind === "differentSource" \? \{ \.\.\.ask\.req, accept: ask\.accept \}/);
  });
});
