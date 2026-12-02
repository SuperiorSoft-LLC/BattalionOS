// SPDX-License-Identifier: Apache-2.0
// The targets: This PC, your servers (online or offline, with this device's role there) and "Add server"; droplets are
// listed as coming soon (phase D, never selectable). The list on the desktop, chips on the phone, and the summary line of
// the selected target (runtime, services, memory; for a server its address and manager).
import { Cloud, Monitor, Plus, Server } from "lucide-react";
import { Button, Chip, cn, MeterBar, StatusDot } from "../../vendor/kit";
import { currentTarget, installedList, megabytes, memoryUse, type Model } from "../store";
import type { Target } from "../types";
import type { Actions } from "../useServices";

const Icon = ({ t }: { t: Target }) => (t.kind === "local" ? <Monitor className="size-4" /> : t.kind === "droplet" ? <Cloud className="size-4" /> : <Server className="size-4" />);

/** The one line under a target's name, and its dot. */
export function stateOf(t: Target): { text: string; dot: "done" | "error" | "waiting" } {
  if (t.comingSoon) return { text: "Coming soon", dot: "waiting" };
  if (t.kind === "ssh") {
    if (!t.reachable) return { text: "Offline", dot: "error" };
    if (t.server?.pairing !== "paired") return { text: "Online · not paired", dot: "waiting" };
    return { text: `Online · ${t.server.role === "admin" ? "admin" : "member"}`, dot: "done" };
  }
  if (!t.reachable) return { text: t.reason ?? "Not reachable", dot: "error" };
  return { text: t.runtime ? `${t.runtime.engine} ${t.runtime.version}` : "Ready", dot: "done" };
}

function TargetButton({ t, active, onSelect }: { t: Target; active: boolean; onSelect: () => void }) {
  const s = stateOf(t);
  return (
    <button
      type="button"
      disabled={t.comingSoon}
      aria-current={active ? "page" : undefined}
      onClick={onSelect}
      title={t.server ? `${t.server.user}@${t.server.host}:${t.server.port}${t.reason ? ` · ${t.reason}` : ""}` : t.reason}
      className={cn(
        "relative flex items-center gap-2.5 rounded-md px-2.5 py-2 text-left transition-colors focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:outline-none",
        active ? "bg-raised text-foreground" : "text-muted-foreground hover:bg-raised/60 hover:text-foreground",
        t.comingSoon && "opacity-70",
      )}
    >
      {active && <span aria-hidden className="absolute inset-y-2 left-0 w-0.5 rounded-full bg-primary" />}
      <Icon t={t} />
      <span className="min-w-0 flex-1">
        <span className="block truncate text-sm font-medium text-foreground">{t.label}</span>
        <span className="flex items-center gap-1.5 truncate text-[11px]">
          <StatusDot status={s.dot} className="size-1.5" />
          <span className="truncate">{s.text}</span>
        </span>
      </span>
      {t.comingSoon && <Chip className="h-5 px-1.5 text-[10px]">Soon</Chip>}
    </button>
  );
}

export function TargetList({ m, a }: { m: Model; a: Actions }) {
  if (m.targets.status === "loading")
    return (
      <div className="flex flex-col gap-1 p-2" aria-busy="true">
        {[0, 1].map((i) => (
          <div key={i} className="h-12 animate-pulse rounded-md bg-raised/60" />
        ))}
      </div>
    );
  if (m.targets.status === "error") return <p className="p-3 text-xs text-danger">{m.targets.error}</p>;
  const local = m.targets.data.filter((t) => t.kind === "local");
  const servers = m.targets.data.filter((t) => t.kind === "ssh");
  const later = m.targets.data.filter((t) => t.kind === "droplet");
  const row = (t: Target) => <TargetButton key={t.id} t={t} active={t.id === m.target} onSelect={() => a.selectTarget(t.id)} />;
  return (
    <nav aria-label="Targets" className="flex min-h-0 flex-col gap-1 overflow-y-auto p-2">
      {local.map(row)}
      <div className="flex items-center px-2 pt-3 pb-1 text-[11px] font-medium tracking-wide text-muted-foreground uppercase">
        <span className="flex-1">Servers</span>
        {servers.length > 0 && <span className="font-mono normal-case">{servers.filter((t) => t.reachable).length}/{servers.length} online</span>}
      </div>
      {servers.map(row)}
      {servers.length === 0 && <p className="px-2.5 pb-1 text-[11px] text-muted-foreground">None yet. A server you own connects over SSH with this device's key.</p>}
      <Button variant="ghost" size="sm" className="justify-start text-muted-foreground" onClick={a.addServer.open}>
        <Plus /> Add server…
      </Button>
      {later.length > 0 && <div className="mt-2 flex flex-col gap-1 border-t pt-2">{later.map(row)}</div>}
    </nav>
  );
}

/** The phone's target row: the selectable targets as chips; coming-soon ones shown, disabled. */
export function TargetChips({ m, a }: { m: Model; a: Actions }) {
  if (m.targets.status !== "ready") return null;
  return (
    <div role="radiogroup" aria-label="Targets" className="flex gap-2 overflow-x-auto px-3 pb-2">
      {m.targets.data.filter((t) => !t.comingSoon).map((t) => (
        <button
          key={t.id}
          type="button"
          role="radio"
          aria-checked={t.id === m.target}
          disabled={t.comingSoon}
          onClick={() => a.selectTarget(t.id)}
          className={cn(
            "flex h-8 shrink-0 items-center gap-1.5 rounded-full border px-3 text-xs",
            t.id === m.target ? "border-primary/60 bg-primary/10 text-foreground" : "text-muted-foreground",
            t.comingSoon && "opacity-60",
          )}
        >
          <Icon t={t} />
          {t.label}
          {t.kind === "ssh" && <StatusDot status={stateOf(t).dot} className="size-1.5" />}
          {t.kind === "ssh" && <span className="sr-only">{stateOf(t).text}</span>}
        </button>
      ))}
      <button type="button" onClick={a.addServer.open} className="flex h-8 shrink-0 items-center gap-1 rounded-full border border-dashed px-3 text-xs text-muted-foreground">
        <Plus className="size-3.5" /> Server
      </button>
    </div>
  );
}

export function TargetSummary({ m, compact }: { m: Model; compact?: boolean }) {
  const t = currentTarget(m);
  if (!t) return null;
  const { usedMb, totalMb } = memoryUse(m);
  const n = installedList(m).length;
  const pct = totalMb ? Math.round((usedMb / totalMb) * 100) : null;
  return (
    <div className={cn("flex flex-col gap-2", !compact && "sm:flex-row sm:items-center sm:gap-4")}>
      <div className="min-w-0 flex-1">
        <h1 className="truncate text-lg font-semibold tracking-tight">{t.label}</h1>
        <p className="truncate text-xs text-muted-foreground">
          {t.reachable && t.runtime ? `${t.runtime.engine} ${t.runtime.version} · ${t.runtime.os} · ${n} service${n === 1 ? "" : "s"}` : (t.reason ?? "Not reachable")}
        </p>
        {t.server && (
          <p className="truncate font-mono text-[11px] text-muted-foreground" title={`host key ${t.server.hostKeyFingerprint}`}>
            {t.server.user}@{t.server.host}
            {t.server.port === 22 ? "" : `:${t.server.port}`}
            {t.server.managerVersion ? ` · manager ${t.server.managerVersion}` : ""}
            {t.server.role ? ` · you: ${t.server.role}` : ""}
          </p>
        )}
      </div>
      {t.reachable && totalMb != null && (
        <div className={cn("flex flex-col gap-1", compact ? "w-full" : "sm:w-56")}>
          <div className="flex justify-between text-[11px] text-muted-foreground">
            <span>Memory</span>
            <span className="font-mono">
              {megabytes(usedMb)} / {megabytes(totalMb)}
            </span>
          </div>
          <MeterBar value={pct} size="sm" label="Memory used by services" />
        </div>
      )}
    </div>
  );
}
