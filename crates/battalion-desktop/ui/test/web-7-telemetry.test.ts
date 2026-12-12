// SPDX-License-Identifier: MPL-2.0
// WEB-7: the numbers of Settings > System: quantiles from the histogram, the host against its limit, the app and call tables, and
// the Os seam (`hostOs.telemetry` sends the `os_telemetry_*` commands with the names the host serves).
import { describe, expect, it } from "vitest";
import { appRows, bytes, callRows, hostView, quantile, share } from "../src/telemetryView";
import type { TelemetryRollup, TelemetryTiming } from "../src/os";

const bounds = [1, 5, 20, 50, 100];
const timing = (hist: number[], err: Record<string, number> = {}): TelemetryTiming => ({ n: hist.reduce((a, b) => a + b, 0), err, bytes: 0, sum_ms: 0, hist });
const minute = (over: Partial<TelemetryRollup> = {}): TelemetryRollup => ({
  t: 0,
  samples: 3,
  host: { cpu: 42.4, cpu_max: 60, steal: 0, load: [0.5, 0.4, 0.3], mem_used: 384 * 1024 * 1024, mem_avail: null, mem_limit: 768 * 1024 * 1024, cpu_limit: 0.5, disk_used: null, disk_free: 2 * 1024 ** 3 },
  procs: [
    { user: "sam", app: "notes", cpu: 3, rss: 50e6, threads: 4, fds: 9, restarts: 0 },
    { user: "ann", app: "blog", cpu: 30, rss: 200e6, threads: 8, fds: 12, restarts: 2 },
  ],
  calls: { os_catalog: timing([8, 1, 1, 0, 0, 0]), os_update_state: timing([0, 0, 0, 0, 0, 4], { denied: 1 }) },
  routes: { call: timing([0, 9, 0, 0, 0, 0]) },
  sessions: 3,
  active: 2,
  sockets: 4,
  ...over,
});

describe("quantile", () => {
  it("is the upper bound of the bucket holding the quantile", () => {
    const t = timing([8, 1, 1, 0, 0, 0]);
    expect(quantile(t, bounds, 0.5)).toBe(1);
    expect(quantile(t, bounds, 0.9)).toBe(5);
    expect(quantile(t, bounds, 0.99)).toBe(20);
  });
  it("answers twice the last bound for the slowest bucket, and null for nothing timed", () => {
    expect(quantile(timing([0, 0, 0, 0, 0, 3]), bounds, 0.5)).toBe(200);
    expect(quantile(timing([0, 0, 0, 0, 0, 0]), bounds, 0.5)).toBeNull();
  });
});

describe("the host row", () => {
  it("reads memory against the container limit and shows the CPU limit beside the CPU", () => {
    const h = hostView(minute());
    expect(h.mem).toBe(50);
    expect(h.cpu).toBeCloseTo(42.4);
    expect(h.cpuLimit).toBe(0.5);
    expect(h.diskFree).toBe(2 * 1024 ** 3);
  });
  it("has no memory share without a limit (an unbounded host has no 'full'), and survives no sample at all", () => {
    expect(hostView(minute({ host: { ...minute().host, mem_limit: null } })).mem).toBeNull();
    expect(hostView(null)).toMatchObject({ cpu: null, mem: null, memUsed: null });
    expect(share(5, 0)).toBeNull();
    expect(share(200, 100)).toBe(100);
  });
  it("formats bytes", () => {
    expect(bytes(512 * 1024 * 1024)).toBe("512 MB");
    expect(bytes(1.5 * 1024 ** 3)).toBe("1.5 GB");
    expect(bytes(null)).toBe("n/a");
  });
});

describe("the tables", () => {
  it("lists the heaviest app first", () => {
    expect(appRows(minute()).map((a) => `${a.user}/${a.app}`)).toEqual(["ann/blog", "sam/notes"]);
    expect(appRows(null)).toEqual([]);
  });
  it("lists the slowest call first with its errors, routes marked as http", () => {
    const rows = callRows(minute(), bounds);
    expect(rows.map((r) => r.name)).toEqual(["os_update_state", "os_catalog", "http call"]);
    expect(rows[0]).toMatchObject({ n: 4, errors: 1, p95: 200 });
    expect(rows[1]).toMatchObject({ n: 10, p50: 1, p95: 20 });
  });
});

describe("hostOs.telemetry", () => {
  it("sends the commands the host serves, with the arguments named as the host reads them", async () => {
    const seen: [string, unknown][] = [];
    (globalThis as { __TAURI__?: unknown }).__TAURI__ = { core: { invoke: async (cmd: string, args: unknown) => (seen.push([cmd, args]), null) }, event: { listen: async () => () => {} }, window: { getCurrentWindow: () => ({ label: "main" }) } };
    const { hostOs } = await import("../src/os");
    await hostOs.telemetry!.get();
    await hostOs.telemetry!.range(10, 20, "hour");
    await hostOs.telemetry!.set({ enabled: true });
    await hostOs.telemetry!.clear();
    expect(seen.map((s) => s[0])).toEqual(["os_telemetry_get", "os_telemetry_range", "os_telemetry_set", "os_telemetry_clear"]);
    expect(seen[1]![1]).toEqual({ from: 10, to: 20, group: "hour" });
    expect(seen[2]![1]).toEqual({ enabled: true });
    delete (globalThis as { __TAURI__?: unknown }).__TAURI__;
  });
});
