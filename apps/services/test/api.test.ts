// SPDX-License-Identifier: Apache-2.0
// The page's calls under the OS: each is an os_services_* frame call with `target` and `service`; apply carries the plan's
// hash; "Add catalog file…" picks with the OS picker and sends a file: url; events reach the right listener.
import type { Transport } from "@battalionos/app-api";
import { describe, expect, it } from "vitest";
import { CMD, fileUrl, servicesOver } from "../src/api";

function fake() {
  const sent: [string, Record<string, unknown>][] = [];
  const listeners = new Set<(m: Record<string, unknown>) => void>();
  const t: Transport = {
    send: async (cmd, args) => (sent.push([cmd, args]), null),
    listen: (fn) => (listeners.add(fn), () => void listeners.delete(fn)),
  };
  return { t, sent, emit: (m: Record<string, unknown>) => listeners.forEach((l) => l(m)) };
}

describe("the Services api over the OS frame", () => {
  it("names every call os_services_*", async () => {
    const f = fake();
    const api = servicesOver(f.t, async () => "D:\\Catalogs\\catalog.json");
    await api.targets();
    await api.list("this-pc");
    await api.catalog("this-pc");
    await api.logs("this-pc", "starbase", 50);
    await api.backups("this-pc", "starbase");
    await api.backupNow("this-pc", "starbase");
    await api.plan({ op: "update", target: "this-pc", service: "starbase" });
    await api.apply({ op: "update", target: "this-pc", service: "starbase" }, "abc");
    await api.restart("this-pc", "starbase");
    await api.start("this-pc", "starbase");
    await api.stop("this-pc", "starbase");
    expect(await api.pickCatalogFile()).toBe("file:///D:/Catalogs/catalog.json");
    await api.catalogProbe("file:///D:/Catalogs/catalog.json");
    await api.catalogTrust({ keyId: "6F8ADF0B3874237E", publicKey: "RWR+k", label: "SuperiorSoft" });
    await api.catalogAdd("file:///D:/Catalogs/catalog.json", true);
    expect(f.sent.map(([c]) => c)).toEqual([CMD.targets, CMD.list, CMD.catalog, CMD.logs, CMD.backups, CMD.backupRun, CMD.plan, CMD.apply, CMD.restart, CMD.start, CMD.stop, CMD.catalogProbe, CMD.catalogTrust, CMD.catalogAdd]);
    expect(f.sent.every(([c]) => c.startsWith("os_services_"))).toBe(true);
    expect(f.sent[7]![1]).toEqual({ op: "update", target: "this-pc", service: "starbase", planSha256: "abc" });
    expect(f.sent[11]![1]).toEqual({ url: "file:///D:/Catalogs/catalog.json" });
    expect(f.sent[12]![1]).toEqual({ keyId: "6F8ADF0B3874237E", publicKey: "RWR+k", label: "SuperiorSoft" });
    expect(f.sent[13]![1]).toEqual({ url: "file:///D:/Catalogs/catalog.json", allowUnsigned: true });
  });

  it("a cancelled picker sends nothing", async () => {
    const f = fake();
    expect(await servicesOver(f.t, async () => null).pickCatalogFile()).toBeNull();
    expect(f.sent).toEqual([]);
  });

  it("events reach their listeners without the envelope", () => {
    const f = fake();
    const api = servicesOver(f.t, async () => null);
    const got: unknown[] = [];
    api.onProgress((p) => got.push(["p", p]));
    api.onDone((d) => got.push(["d", d]));
    api.onChanged((t) => got.push(["c", t]));
    f.emit({ bos: 1, event: "os_services_progress", target: "this-pc", service: "x", step: "pull", text: "t", percent: 10, op: "install" });
    f.emit({ bos: 1, event: "os_services_done", target: "this-pc", service: "x", op: "install", ok: true });
    f.emit({ bos: 1, event: "os_services_changed", target: "this-pc" });
    f.emit({ bos: 1, event: "os_theme", tokens: {} });
    expect(got).toEqual([
      ["p", { target: "this-pc", service: "x", step: "pull", text: "t", percent: 10, op: "install" }],
      ["d", { target: "this-pc", service: "x", op: "install", ok: true }],
      ["c", "this-pc"],
    ]);
  });

  it("file urls", () => {
    expect(fileUrl("/srv/catalogs/c.json")).toBe("file:///srv/catalogs/c.json");
    expect(fileUrl("D:\\My Files\\c.json")).toBe("file:///D:/My%20Files/c.json");
  });
});
