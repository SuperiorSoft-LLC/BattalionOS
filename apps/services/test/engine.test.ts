// SPDX-License-Identifier: Apache-2.0
// The mock engine answers the os_services_* calls with the documented shapes and keeps the engine's rules: lenient catalog,
// plan then apply with the plan's hash, a refused plan never applies, a failed update rolls back on its own.
import { describe, expect, it } from "vitest";
import { servicesOver } from "../src/api";
import { LOCAL, mockEngine, newer, planHash, readCatalog } from "../src/mock/engine";
import type { OpDone, Plan, Progress } from "../src/types";

const setup = (opts: Parameters<typeof mockEngine>[0] = {}) => {
  const t = mockEngine({ stepMs: 0, ...opts });
  const api = servicesOver(t, async () => null);
  const done: OpDone[] = [];
  const progress: Progress[] = [];
  api.onDone((d) => done.push(d));
  api.onProgress((p) => progress.push(p));
  // Resolves when the next apply ends (its os_services_done event).
  const settle = () => new Promise<OpDone>((r) => { const off = api.onDone((d) => (off(), r(d))); });
  return { t, api, done, progress, settle };
};

describe("the catalog file", () => {
  it("is read leniently: a bad entry is skipped with its reason, the rest listed", () => {
    const r = readCatalog({ schema: 1, entries: [{ id: "ok-one", name: "Ok", versions: [{ version: "1" }] }, { id: "Bad Id", name: "x", versions: [{}] }, { id: "ok-one", name: "dup", versions: [{}] }, { id: "none", name: "n", versions: [] }] }, "file:x");
    expect(r.entries.map((e) => e.id)).toEqual(["ok-one"]);
    expect(r.rejected.map((x) => x.id)).toEqual(["Bad Id", "ok-one", "none"]);
  });
  it("refuses a file that is not schema 1", () => {
    expect(readCatalog({ schema: 2, entries: [] }, "file:y").rejected[0]!.reason).toMatch(/schema 1/);
  });
  it("the shipped fixture lists five services and skips its one broken entry", async () => {
    const { api } = setup();
    const c = await api.catalog(LOCAL);
    expect(c.entries.map((e) => e.id)).toEqual(["starbase", "postgres", "caddy", "redis", "infantry-runner"]);
    expect(c.rejected).toHaveLength(1);
    expect(JSON.stringify(c)).not.toContain("x-mock");
  });
});

describe("targets", () => {
  // CM-B7 made servers real targets (was: one "Your servers" entry, coming soon). Droplets stay coming soon (phase D).
  it("lists This PC, the servers (online and offline) and droplets as coming soon", async () => {
    const ts = await setup().api.targets();
    expect(ts.map((t) => [t.id, t.reachable, Boolean(t.comingSoon)])).toEqual([
      [LOCAL, true, false],
      ["home-server", true, false],
      ["lab-box", false, false],
      ["droplets", false, true],
    ]);
  });
  it("Docker Desktop off: This PC is listed with the reason, and its calls are refused", async () => {
    const { api } = setup({ dockerOff: true });
    expect((await api.targets())[0]!.reason).toBe("Docker Desktop is not running.");
    await expect(api.list(LOCAL)).rejects.toThrow(/^runtime-down/);
  });
});

describe("plan, then apply", () => {
  it("install plans its dependency, images, volumes and route; apply needs the same hash", async () => {
    const { api, t, done, settle } = setup({ empty: true });
    const req = { op: "install" as const, target: LOCAL, service: "starbase" };
    const { plan, planSha256 } = await api.plan(req);
    expect(plan.toVersion).toBe("1.1.0");
    expect(plan.changes.map((c) => c.kind)).toEqual(["dependency", "pull", "pull", "network", "volume", "secret", "create", "route"]);
    expect(plan.images).toHaveLength(2);
    expect(planSha256).toMatch(/^[0-9a-f]{64}$/);
    await expect(api.apply(req, "0".repeat(64))).rejects.toThrow(/^plan-changed/);
    { const w = settle(); await api.apply(req, planSha256); await w; }
    expect(done.at(-1)).toMatchObject({ service: "starbase", op: "install", ok: true });
    expect(t.state().map((s) => s.id).sort()).toEqual(["postgres", "starbase"]);
    expect((await api.list(LOCAL)).find((s) => s.id === "postgres")!.usedBy).toEqual(["starbase"]);
  });

  it("the hash is stable across key order", () => {
    const p: Plan = { op: "install", target: "a", service: "b", serviceName: "B", changes: [], images: [], memory: { needMb: 1, freeMb: 2, fits: true }, warnings: [] };
    const q: Plan = { warnings: [], memory: { fits: true, freeMb: 2, needMb: 1 }, images: [], changes: [], serviceName: "B", service: "b", target: "a", op: "install" };
    expect(planHash(p)).toBe(planHash(q));
  });

  it("an unsigned image is a warning in the plan", async () => {
    const { plan } = await setup().api.plan({ op: "install", target: LOCAL, service: "infantry-runner" });
    expect(plan.warnings.map((w) => w.text).join()).toMatch(/not signed/);
  });

  it("removing a service others depend on is refused, and never applies", async () => {
    const { api } = setup();
    const req = { op: "remove" as const, target: LOCAL, service: "postgres" };
    const { plan, planSha256 } = await api.plan(req);
    expect(plan.refused).toMatch(/StarbaseCMS depends on PostgreSQL/);
    await expect(api.apply(req, planSha256)).rejects.toThrow(/^refused/);
  });

  it("remove with deleteData marks the volumes destructive", async () => {
    const { plan } = await setup().api.plan({ op: "remove", target: LOCAL, service: "starbase", deleteData: true });
    expect(plan.changes.filter((c) => c.destructive).map((c) => c.text)).toEqual(["Delete volume bos-starbase-uploads"]);
  });

  it("update backs up, keeps the previous copy, and offers rollback after", async () => {
    const { api, done, settle } = setup();
    const req = { op: "update" as const, target: LOCAL, service: "starbase" };
    const { plan, planSha256 } = await api.plan(req);
    expect([plan.fromVersion, plan.toVersion]).toEqual(["1.0.0", "1.1.0"]);
    expect(plan.changes.some((c) => c.kind === "backup")).toBe(true);
    { const w = settle(); await api.apply(req, planSha256); await w; }
    const s = (await api.list(LOCAL)).find((x) => x.id === "starbase")!;
    expect([s.version, s.previous, s.available]).toEqual(["1.1.0", "1.0.0", undefined]);
    expect((await api.backups(LOCAL, "starbase"))[0]!.kind).toBe("pre-update");
    const rb = await api.plan({ op: "rollback", target: LOCAL, service: "starbase" });
    { const w = settle(); await api.apply({ op: "rollback", target: LOCAL, service: "starbase" }, rb.planSha256); await w; }
    expect((await api.list(LOCAL)).find((x) => x.id === "starbase")!.version).toBe("1.0.0");
    expect(done.map((d) => d.ok)).toEqual([true, true]);
  });

  it("an update whose new version is not healthy rolls back on its own", async () => {
    const { api, done, settle } = setup();
    // Put redis 7.4.0 in, then update to the 7.4.1 the fixture marks as failing its health check.
    const ins = await api.plan({ op: "install", target: LOCAL, service: "redis", version: "7.4.0" });
    { const w = settle(); await api.apply({ op: "install", target: LOCAL, service: "redis", version: "7.4.0" }, ins.planSha256); await w; }
    const up = await api.plan({ op: "update", target: LOCAL, service: "redis" });
    { const w = settle(); await api.apply({ op: "update", target: LOCAL, service: "redis" }, up.planSha256); await w; }
    expect(done.at(-1)).toMatchObject({ ok: false, rolledBack: true });
    expect((await api.list(LOCAL)).find((x) => x.id === "redis")!.version).toBe("7.4.0");
  });

  it("configure changes a setting; a secret is stored but never sent back", async () => {
    const { api, settle } = setup();
    const req = { op: "configure" as const, target: LOCAL, service: "starbase", settings: { SITE_NAME: "Blog", SMTP_PASSWORD: "hunter2" } };
    const { plan, planSha256 } = await api.plan(req);
    expect(plan.changes[1]!.text).toBe("Set Mail password (sealed)");
    { const w = settle(); await api.apply(req, planSha256); await w; }
    const st = (await api.list(LOCAL)).find((x) => x.id === "starbase")!.settings;
    expect(st.find((x) => x.key === "SITE_NAME")!.value).toBe("Blog");
    expect(st.find((x) => x.key === "SMTP_PASSWORD")).toMatchObject({ value: "", set: true });
    expect(JSON.stringify(await api.list(LOCAL))).not.toContain("hunter2");
  });

  it("restart reports progress and ends healthy; a second action while busy is refused", async () => {
    const { api, progress, done, settle } = setup({ stepMs: 5 });
    const w = settle();
    await api.restart(LOCAL, "caddy");
    await expect(api.restart(LOCAL, "caddy")).rejects.toThrow(/^busy/);
    await w;
    expect(progress.filter((p) => p.service === "caddy").map((p) => p.step)).toEqual(["start", "health"]);
    expect(done.at(-1)).toMatchObject({ service: "caddy", ok: true });
  });

  it("logs are bounded by tail", async () => {
    expect(await setup().api.logs(LOCAL, "starbase", 10)).toHaveLength(10);
  });
});

describe("versions", () => {
  it("compares numerically", () => {
    expect(newer("1.10.0", "1.9.2")).toBe(true);
    expect(newer("17.2", "17.0")).toBe(true);
    expect(newer("1.0.0", "1.0.0")).toBe(false);
  });
});
