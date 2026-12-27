// SPDX-License-Identifier: MPL-2.0
// WEB-7: the numbers of Settings > System, as plain functions over what `os_telemetry_get` and `os_telemetry_range` answer. No
// request body, path, argument or address is ever in those answers (the host keeps them out); this file only reads them.
import type { TelemetryRollup, TelemetryTiming } from "./os";

/** The upper bound (ms) of the histogram bucket that holds quantile `q` (0..1); null when nothing was timed. */
export function quantile(t: TelemetryTiming, bounds: number[], q: number): number | null {
  if (!t.n) return null;
  const want = Math.max(1, Math.ceil(t.n * q));
  let seen = 0;
  for (let i = 0; i < t.hist.length; i++) {
    seen += t.hist[i] ?? 0;
    if (seen >= want) return i < bounds.length ? (bounds[i] ?? null) : (bounds[bounds.length - 1] ?? 0) * 2;
  }
  return null;
}

/** A share of `limit` in percent, 0..100; null without a limit (an unbounded host has no "full"). */
export function share(used: number | null | undefined, limit: number | null | undefined): number | null {
  if (used == null || !limit) return null;
  return Math.max(0, Math.min(100, (used / limit) * 100));
}

export interface HostView {
  /** CPU use as a share of the container's CPUs when it has a limit, else of the machine. */
  cpu: number | null;
  cpuLimit: number | null;
  mem: number | null;
  memUsed: number | null;
  memLimit: number | null;
  diskFree: number | null;
}

/** The host row: CPU and memory read against the container's limit when there is one. */
export function hostView(r: TelemetryRollup | null): HostView {
  const h = r?.host;
  const cpuPct = h?.cpu ?? null;
  // `cpu` is a share of the whole machine; against a limit of c CPUs of n, the container's own share is cpu * n / c, which the
  // host cannot know here: the host sends the percent of the machine, and the view shows the limit beside it.
  return {
    cpu: cpuPct == null ? null : Math.max(0, Math.min(100, cpuPct)),
    cpuLimit: h?.cpu_limit ?? null,
    mem: share(h?.mem_used, h?.mem_limit),
    memUsed: h?.mem_used ?? null,
    memLimit: h?.mem_limit ?? null,
    diskFree: h?.disk_free ?? null,
  };
}

export interface AppRow { user: string; app: string; cpu: number | null; rss: number; restarts: number }

/** The per-(person, app) cost table: heaviest CPU first, then memory. */
export function appRows(r: TelemetryRollup | null): AppRow[] {
  return [...(r?.procs ?? [])].sort((a, b) => (b.cpu ?? 0) - (a.cpu ?? 0) || b.rss - a.rss).map(({ user, app, cpu, rss, restarts }) => ({ user, app, cpu, rss, restarts }));
}

export interface CallRow { name: string; n: number; errors: number; p50: number | null; p95: number | null; p99: number | null }

/** The slowest-first call table: one row per command or route class, with its error count and latency quantiles. */
export function callRows(r: TelemetryRollup | null, bounds: number[]): CallRow[] {
  const rows = (m: Record<string, TelemetryTiming> | undefined, prefix: string): CallRow[] =>
    Object.entries(m ?? {}).map(([name, t]) => ({
      name: prefix + name,
      n: t.n,
      errors: Object.values(t.err).reduce((a, b) => a + b, 0),
      p50: quantile(t, bounds, 0.5),
      p95: quantile(t, bounds, 0.95),
      p99: quantile(t, bounds, 0.99),
    }));
  return [...rows(r?.calls, ""), ...rows(r?.routes, "http ")].sort((a, b) => (b.p95 ?? -1) - (a.p95 ?? -1) || b.n - a.n);
}

/** "512 MB", "1.5 GB": binary units, one decimal from a gigabyte up. */
export function bytes(n: number | null | undefined): string {
  if (n == null) return "n/a";
  const mb = n / (1024 * 1024);
  return mb >= 1024 ? `${(mb / 1024).toFixed(1)} GB` : `${Math.round(mb)} MB`;
}
