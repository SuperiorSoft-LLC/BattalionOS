// SPDX-License-Identifier: MPL-2.0
// WEB-7: the System section of Settings: the host against its limit, the cost of each app, the latency of each call, and who is
// signed in (counts only). It reads `os_telemetry_get` on a timer; the switch and "Clear telemetry" show only to a person who
// may change settings. Nothing here sends anything anywhere (design 6.4).
import { errText } from "./os";
import { useCallback, useEffect, useState } from "react";
import { Button, Chip, MeterBar, Switch } from "../kit";
import { appRows, bytes, callRows, hostView } from "./telemetryView";
import type { TelemetryApi, TelemetryState } from "./os";

/** How often the view reads the live minute. */
export const SYSTEM_REFRESH_MS = 5000;

export function SystemSettings({ api, refreshMs = SYSTEM_REFRESH_MS }: { api: TelemetryApi; refreshMs?: number }) {
  const [state, setState] = useState<TelemetryState | null>(null);
  const [error, setError] = useState<string | null>(null);
  const load = useCallback(() => void api.get().then((s) => (setState(s), setError(null)), (e) => setError(errText(e))), [api]);
  useEffect(() => {
    load();
    const t = setInterval(load, refreshMs);
    return () => clearInterval(t);
  }, [load, refreshMs]);
  const run = (p: Promise<unknown>) => void p.then(load, (e) => setError(errText(e)));
  if (!state) return <p className="text-sm text-muted-foreground" role="status">{error ?? "Reading…"}</p>;
  const now = state.now;
  const host = hostView(now);
  const apps = appRows(now);
  const calls = callRows(now, state.bucketMs).slice(0, 12);
  return (
    <div className="flex flex-col gap-3" data-system>
      <label className="flex items-center justify-between gap-2 text-sm">
        <span>Record how this system is doing (kept in this OS's own folder, never sent anywhere)</span>
        <Switch checked={state.on} disabled={!state.canChange} aria-label="Record system telemetry" onCheckedChange={(on) => run(api.set({ enabled: on }))} />
      </label>
      {!state.on && <p className="text-sm text-muted-foreground" data-system-off>Telemetry is off. Nothing is being recorded.</p>}
      {state.on && !now && <p className="text-sm text-muted-foreground" role="status">Waiting for the first sample…</p>}
      {state.on && now && (
        <>
          <div className="flex flex-col gap-2" data-system-host>
            <div className="flex items-center justify-between text-sm"><span>CPU</span><span className="font-mono text-xs">{host.cpu == null ? "n/a" : `${host.cpu.toFixed(0)}%`}{host.cpuLimit ? ` (limit ${host.cpuLimit} CPUs)` : ""}</span></div>
            <MeterBar value={host.cpu} size="sm" label="CPU" />
            <div className="flex items-center justify-between text-sm"><span>Memory</span><span className="font-mono text-xs">{bytes(host.memUsed)}{host.memLimit ? ` of ${bytes(host.memLimit)}` : ""}</span></div>
            <MeterBar value={host.mem} size="sm" label="Memory" />
            <p className="text-xs text-muted-foreground">Disk free {bytes(host.diskFree)} · {now.sessions} signed in, {now.active} active, {now.sockets} open sockets</p>
          </div>
          <div className="flex flex-col gap-1" data-system-apps role="list" aria-label="Apps">
            <h4 className="text-xs font-semibold uppercase text-muted-foreground">Apps</h4>
            {apps.length === 0 ? <p className="text-sm text-muted-foreground">No app is running.</p> : apps.map((a) => (
              <div key={`${a.user}/${a.app}`} role="listitem" className="flex items-center justify-between gap-2 text-sm" data-system-app={`${a.user}/${a.app}`}>
                <span className="truncate">{a.app} <span className="text-xs text-muted-foreground">{a.user}</span></span>
                <span className="flex shrink-0 items-center gap-2 font-mono text-xs">{a.cpu == null ? "n/a" : `${a.cpu.toFixed(0)}%`} · {bytes(a.rss)}{a.restarts > 0 && <Chip tone="amber">{a.restarts} restarts</Chip>}</span>
              </div>
            ))}
          </div>
          <div className="flex flex-col gap-1" data-system-calls role="list" aria-label="Calls">
            <h4 className="text-xs font-semibold uppercase text-muted-foreground">Calls this minute (ms: p50 / p95 / p99)</h4>
            {calls.length === 0 ? <p className="text-sm text-muted-foreground">No call yet.</p> : calls.map((c) => (
              <div key={c.name} role="listitem" className="flex items-center justify-between gap-2 text-sm" data-system-call={c.name}>
                <span className="truncate">{c.name}</span>
                <span className="shrink-0 font-mono text-xs">{c.n}× · {c.p50 ?? "-"} / {c.p95 ?? "-"} / {c.p99 ?? "-"}{c.errors > 0 && <Chip tone="amber">{c.errors} errors</Chip>}</span>
              </div>
            ))}
          </div>
        </>
      )}
      {state.canChange && (
        <div className="flex justify-end">
          <Button size="sm" variant="outline" data-system-clear onClick={() => run(api.clear())}>Clear telemetry</Button>
        </div>
      )}
      {error && <p className="text-sm text-danger" role="alert">{error}</p>}
    </div>
  );
}
