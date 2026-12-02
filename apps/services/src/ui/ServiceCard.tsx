// SPDX-License-Identifier: Apache-2.0
// One installed service in the Installed list: name, version, health, address, memory, "used by", and its update. The
// whole card opens the service page; the outcome of its last action shows under it until dismissed.
import { ArrowUpCircle, ChevronRight } from "lucide-react";
import { Chip, ProgressLine, RefusalBanner } from "../../vendor/kit";
import { megabytes, refusalText } from "../store";
import type { InstalledService, OpDone, Progress } from "../types";
import { HealthChip } from "./Health";
import { ServiceIcon } from "./ServiceIcon";

export function outcomeText(d: OpDone, name: string): { text: string; tone: "ok" | "danger" } {
  const verb = { install: "installed", update: "updated", rollback: "rolled back", remove: "removed", configure: "saved", "backup.restore": "restored", restart: "restarted", "backup.run": "backed up" }[d.op];
  if (d.ok) return { text: `${name} ${verb}.`, tone: "ok" };
  if (d.rolledBack) return { text: `Update failed: ${refusalText(d.error ?? "")} ${name} went back to the version it ran before; nothing was lost.`, tone: "danger" };
  return { text: `${name} not ${verb}: ${refusalText(d.error ?? "unknown error")}`, tone: "danger" };
}

export function ServiceCard({
  s,
  nameOf,
  running,
  outcome,
  onOpen,
  onDismiss,
  compact,
}: {
  s: InstalledService;
  nameOf: (id: string) => string;
  running?: Progress;
  outcome?: OpDone;
  onOpen: () => void;
  onDismiss: () => void;
  compact?: boolean;
}) {
  const o = outcome && outcomeText(outcome, s.name);
  return (
    <div className="flex flex-col gap-2">
      <button
        type="button"
        onClick={onOpen}
        aria-label={`${s.name} ${s.version}, open`}
        className="group flex w-full items-center gap-3 rounded-lg border bg-card p-3 text-left transition-colors hover:border-foreground/20 hover:bg-raised/40 focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:outline-none"
      >
        <ServiceIcon id={s.id} name={s.name} />
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
            <span className="truncate font-medium">{s.name}</span>
            <span className="font-mono text-xs text-muted-foreground">{s.version}</span>
            <HealthChip s={s} running={running} />
            {s.available && !running && (
              <Chip tone="amber">
                <ArrowUpCircle className="size-3" />
                {s.available}
              </Chip>
            )}
          </div>
          <div className="mt-0.5 flex flex-wrap gap-x-3 text-xs text-muted-foreground">
            {s.url ? <span className="truncate font-mono">{s.url.replace(/^https?:\/\//, "")}</span> : <span>Internal</span>}
            {!compact && s.state !== "stopped" && <span>{megabytes(s.memoryMb)}</span>}
            {s.usedBy.length > 0 && <span className="truncate">Used by {s.usedBy.map(nameOf).join(", ")}</span>}
          </div>
          {running && <ProgressLine value={running.percent} className="mt-2" />}
        </div>
        <ChevronRight className="size-4 shrink-0 text-muted-foreground transition-transform group-hover:translate-x-0.5" />
      </button>
      {o && (
        <div className="-mb-3">
          <RefusalBanner text={o.text} tone={o.tone} onDismiss={onDismiss} />
        </div>
      )}
    </div>
  );
}
