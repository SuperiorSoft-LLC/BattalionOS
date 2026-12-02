// SPDX-License-Identifier: Apache-2.0
// Logs: the last lines, a filter, "Follow" (reads again every few seconds while on) and Download (the lines shown, as text).
import { Download, RefreshCw, ScrollText } from "lucide-react";
import { useEffect, useId, useMemo, useRef, useState } from "react";
import { Button, cn, EmptyState, Input, Label, Switch } from "../../../vendor/kit";
import type { ServicesApi } from "../../api";
import type { InstalledService, LogLine } from "../../types";
import { LoadError, Skeleton } from "../Lists";
import { useLoad } from "../useLoad";

export const LOG_TAIL = 200;
export const FOLLOW_MS = 3000;

export function filterLines(lines: LogLine[], q: string): LogLine[] {
  const needle = q.trim().toLowerCase();
  return needle ? lines.filter((l) => l.text.toLowerCase().includes(needle)) : lines;
}

export function LogsPanel({ api, target, s }: { api: ServicesApi; target: string; s: InstalledService }) {
  const { load, reload, refreshing } = useLoad(() => api.logs(target, s.id, LOG_TAIL), `${target}/${s.id}`);
  const [q, setQ] = useState("");
  const [follow, setFollow] = useState(false);
  const id = useId();
  const end = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!follow) return;
    const t = setInterval(reload, FOLLOW_MS);
    return () => clearInterval(t);
  }, [follow, reload]);
  const lines = useMemo(() => (load.status === "ready" ? filterLines(load.data, q) : []), [load, q]);
  useEffect(() => {
    if (follow) end.current?.scrollIntoView({ block: "end" });
  }, [lines, follow]);

  const download = () => {
    const text = lines.map((l) => `${l.at} ${l.stream} ${l.text}`).join("\n");
    const url = URL.createObjectURL(new Blob([text], { type: "text/plain" }));
    const el = Object.assign(document.createElement("a"), { href: url, download: `${s.id}.log` });
    el.click();
    URL.revokeObjectURL(url);
  };

  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center gap-2">
        <Input aria-label="Filter the log" placeholder="Filter" value={q} onChange={(e) => setQ(e.target.value)} className="h-8 max-w-56 flex-1" />
        <div className="flex items-center gap-1.5">
          <Switch id={`${id}-follow`} checked={follow} onCheckedChange={setFollow} />
          <Label htmlFor={`${id}-follow`} className="text-xs">
            Follow
          </Label>
        </div>
        <div className="ml-auto flex gap-1">
          <Button size="sm" variant="ghost" onClick={reload} aria-label="Read the log again">
            <RefreshCw className={cn(refreshing && "animate-spin")} />
          </Button>
          <Button size="sm" variant="outline" disabled={!lines.length} onClick={download}>
            <Download /> Download
          </Button>
        </div>
      </div>
      {load.status === "loading" && <Skeleton rows={2} />}
      {load.status === "error" && <LoadError text={load.error} retry={reload} />}
      {load.status === "ready" &&
        (load.data.length === 0 ? (
          <EmptyState icon={<ScrollText className="size-6" />} title="No log lines yet" hint="Lines show here as soon as the service writes any." />
        ) : (
          <div role="log" aria-label={`${s.name} log`} aria-live={follow ? "polite" : "off"} className="max-h-[60vh] overflow-auto rounded-lg border bg-panel p-2 font-mono text-[11.5px] leading-relaxed">
            {lines.length === 0 && <div className="p-2 text-muted-foreground">No line matches “{q}”.</div>}
            {lines.map((l, i) => (
              <div key={i} className="flex gap-3 rounded px-1 hover:bg-raised/50">
                <span className="shrink-0 text-muted-foreground/70 tabular-nums">{new Date(l.at).toLocaleTimeString([], { hour12: false })}</span>
                <span className={cn("min-w-0 break-all whitespace-pre-wrap", l.stream === "stderr" && "text-warn")}>{l.text}</span>
              </div>
            ))}
            <div ref={end} />
          </div>
        ))}
    </div>
  );
}
