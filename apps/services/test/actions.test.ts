// SPDX-License-Identifier: Apache-2.0
// CM-A10: an agent's services_* calls through the app-actions seam (CAL-AGENT-1) against the mock engine. The OS hands a call
// to the page only after the person's Allow (a write) , so the test models the OS: a call is queued, and only `allow()` hands it over.
import { createBos, type Transport } from "@battalionos/app-api";
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { MAX_LOG_LINES, serviceActions } from "../src/actions";
import { servicesOver } from "../src/api";
import { mockEngine } from "../src/mock/engine";

const tick = () => new Promise((r) => setTimeout(r, 0));
const manifest = JSON.parse(readFileSync("app.json", "utf8")) as { actions: Record<string, { title: string; write?: boolean; preview?: string }> };

function rig() {
  const engine = mockEngine({ stepMs: 0, empty: true });
  const api = servicesOver(engine, async () => null);
  const queue: { rid: string; action: string; args: unknown }[] = [];
  const answers: Record<string, unknown>[] = [];
  const listeners = new Set<(m: Record<string, unknown>) => void>();
  const notify = () => listeners.forEach((l) => l({ bos: 1, event: "os_app_action" }));
  // The OS side of the seam: hands out the calls it has let through, once each, and takes the page's answers.
  const os: Transport = {
    send: async (cmd, a) => {
      if (cmd === "os_app_action_take") return queue.splice(0);
      if (cmd === "os_app_action_done") answers.push(a);
      return null;
    },
    listen: (fn) => (listeners.add(fn), () => void listeners.delete(fn)),
  };
  const bos = createBos(os);
  // The OS keeps a write waiting until Allow; the local transport hands out whatever is in `queue`, so hold calls back here.
  const held: typeof queue = [];
  let n = 0;
  const ask = (action: string, args: unknown, rid = `r${++n}`) => {
    const write = Boolean(manifest.actions[action]?.write);
    (write ? held : queue).push({ rid, action, args });
    if (!write) notify();
    return rid;
  };
  const allow = () => (queue.push(...held.splice(0)), notify());
  bos.onAction(serviceActions(api));
  const settle = async () => { for (let i = 0; i < 30; i++) await tick(); };
  return { engine, api, ask, allow, answers, settle, held, bos };
}

describe("app.json declares the services_* actions", () => {
  it("every tool of CLOUD-MANAGER 8.2 is declared, and writes are marked write", () => {
    const writes = ["services_install", "services_update", "services_rollback", "services_remove", "services_restart"];
    const reads = ["services_targets", "services_list", "services_status", "services_catalog", "services_logs", "services_plan", "services_plan_preview", "services_resolve"];
    for (const n of writes) expect(manifest.actions[n]?.write, n).toBe(true);
    for (const n of reads) expect(manifest.actions[n], n).toBeDefined(), expect(manifest.actions[n]!.write, n).toBeUndefined();
    expect(Object.keys(manifest.actions).sort()).toEqual([...writes, ...reads].sort());
    // Every declared action has a handler, and the other way round.
    expect(Object.keys(serviceActions(rig().api)).sort()).toEqual(Object.keys(manifest.actions).sort());
  });
});

describe("services_install, with the person's Allow in front", () => {
  it("installs nothing until Allow; then plans, applies with the plan's hash and answers the plan and the result", async () => {
    const r = rig();
    const rid = r.ask("services_install", { service: "starbase" });
    await r.settle();
    expect(r.answers).toEqual([]);
    expect(await r.api.list("this-pc")).toEqual([]); // waiting for Allow: nothing changed

    r.allow();
    await r.settle();
    const done = r.answers.find((a) => a.rid === rid)!;
    expect(done.ok).toBe(true);
    const out = done.result as { plan: { op: string; service: string; changes: unknown[] }; result: { ok: boolean } };
    expect(out.plan.op).toBe("install");
    expect(out.plan.service).toBe("starbase");
    expect(out.plan.changes.length).toBeGreaterThan(0);
    expect(out.result.ok).toBe(true);
    expect((await r.api.list("this-pc")).map((s) => s.id)).toContain("starbase");
  });

  it("a Declined call is never handed over, so nothing is installed", async () => {
    const r = rig();
    r.ask("services_install", { service: "starbase" });
    await r.settle();
    r.held.splice(0); // Decline
    await r.settle();
    expect(r.answers).toEqual([]);
    expect(await r.api.list("this-pc")).toEqual([]);
  });

  it("services_plan is a read: it answers at once and installs nothing", async () => {
    const r = rig();
    const rid = r.ask("services_plan", { op: "install", service: "starbase" });
    await r.settle();
    const done = r.answers.find((a) => a.rid === rid)!;
    expect(done.ok).toBe(true);
    expect((done.result as { op: string }).op).toBe("install");
    expect(await r.api.list("this-pc")).toEqual([]);
  });

  it("a refused request fails with the reason and applies nothing", async () => {
    const r = rig();
    const rid = r.ask("services_install", { service: "no-such-service" });
    r.allow();
    await r.settle();
    expect(r.answers.find((a) => a.rid === rid)!.ok).toBe(false);
    expect(await r.api.list("this-pc")).toEqual([]);
  });

  it("update and remove run the same way; deleteData must be a boolean", async () => {
    const r = rig();
    r.ask("services_install", { service: "caddy" });
    r.allow();
    await r.settle();
    const bad = r.ask("services_remove", { service: "caddy", deleteData: "yes" });
    r.allow();
    await r.settle();
    expect(r.answers.find((a) => a.rid === bad)!).toMatchObject({ ok: false, error: "deleteData must be true or false" });
    const rm = r.ask("services_remove", { service: "caddy", deleteData: false });
    r.allow();
    await r.settle();
    expect(r.answers.find((a) => a.rid === rm)!.ok).toBe(true);
    expect(await r.api.list("this-pc")).toEqual([]);
  });
});

describe("the read actions", () => {
  it("list, status, catalog, logs (bounded) and resolve answer; resolve gives a url and a target, never settings", async () => {
    const engine = mockEngine({ stepMs: 0 });
    const api = servicesOver(engine, async () => null);
    const h = serviceActions(api);
    const list = (await h.services_list({})) as { id: string }[];
    expect(list.map((s) => s.id)).toContain("starbase");
    expect(await h.services_status({ service: "starbase" })).toMatchObject({ id: "starbase", state: "running" });
    expect(((await h.services_catalog({})) as { entries: unknown[] }).entries.length).toBeGreaterThan(0);
    expect(((await h.services_logs({ service: "starbase", tail: 100000 })) as unknown[]).length).toBeLessThanOrEqual(MAX_LOG_LINES);
    const found = (await h.services_resolve({ name: "starbase" })) as Record<string, unknown>;
    expect(Object.keys(found).sort()).toEqual(["target", "url"]);
    await expect(h.services_resolve({ name: "nope" })).rejects.toThrow(/not installed/);
    await expect(h.services_status({ service: "nope" })).rejects.toThrow(/not installed/);
  });
});

describe("CM-A7b: the Allow prompt shows the plan (app.json preview)", () => {
  it("install, update, rollback and remove name services_plan_preview, a read; restart has no plan", () => {
    for (const w of ["services_install", "services_update", "services_rollback", "services_remove"]) expect(manifest.actions[w]!.preview, w).toBe("services_plan_preview");
    expect(manifest.actions.services_plan_preview!.write).toBeUndefined();
    expect(manifest.actions.services_restart!.preview).toBeUndefined();
  });

  it("answers the PlanPreview of call.previewOf with the write's arguments, and changes nothing", async () => {
    const r = rig();
    const h = serviceActions(r.api);
    const p = (await h.services_plan_preview({ service: "starbase" }, { previewOf: "services_install" })) as {
      summary: string; changes: { text: string; kind?: string }[]; memory: { fits: boolean }; refused?: string;
    };
    expect(p.summary).toMatch(/^Install /);
    expect(p.changes.length).toBeGreaterThan(0);
    expect(p.changes.every((c) => typeof c.text === "string")).toBe(true);
    expect(p.memory).toBeDefined();
    expect(p.refused).toBeUndefined();
    expect(await r.api.list("this-pc")).toEqual([]); // a preview installs nothing
  });

  it("an op with no plan is refused", async () => {
    const h = serviceActions(rig().api);
    await expect(h.services_plan_preview({ service: "caddy" }, { previewOf: "services_restart" })).rejects.toThrow(/no plan/);
  });
});
