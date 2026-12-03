// SPDX-License-Identifier: Apache-2.0
// Adopt (CLOUD-MANAGER.md 6): the target's containers that no manager runs, listed read-only. Compose projects show as a
// group and can be adopted together. "Watch" = status, logs, start/stop/restart (not read-only, CM-SEC4 L3), never
// recreated; "Manage" = the manager may
// recreate it for updates (refused for privileged, socket-mounting, host-network or digest-less containers, which can only
// be watched). Adopting and releasing are signed commands: both open the plan sheet. The same view serves the phone
// (`compact`): the cards stack and the buttons wrap.
import { Boxes, Container, Eye, FolderTree, HardDrive, Layers, Network, RefreshCw, Settings2, TriangleAlert } from "lucide-react";
import { Button, Chip, cn, EmptyState, StatusDot } from "../../vendor/kit";
import type { ServicesApi } from "../api";
import { since, type Model } from "../store";
import type { AdoptableContainer, AdoptMode } from "../types";
import type { Actions } from "../useServices";
import { LoadError, Skeleton } from "./Lists";
import { useTargetLoad } from "./useTargetLoad";

export interface AdoptGroup {
  /** The compose project, or null for a plain container. */
  project: string | null;
  containers: AdoptableContainer[];
}

/** Compose projects first (by name), then the plain containers, each as a group of one. */
/** CM-SEC4 L3: watch mode is not read-only. Shown in the tab and on every Watch button. */
export const WATCH_NOTE = "Watch is not read-only: a paired device can start, stop and restart the container. It is never recreated.";

export function groupAdoptable(list: AdoptableContainer[]): AdoptGroup[] {
  const projects = new Map<string, AdoptableContainer[]>();
  const plain: AdoptGroup[] = [];
  for (const c of list) {
    if (c.compose) projects.set(c.compose.project, [...(projects.get(c.compose.project) ?? []), c]);
    else plain.push({ project: null, containers: [c] });
  }
  return [...[...projects.entries()].sort(([a], [b]) => a.localeCompare(b)).map(([project, containers]) => ({ project, containers })), ...plain];
}

const stateDot = (c: AdoptableContainer) => (c.state === "running" ? (c.health === "unhealthy" ? "needs-input" : "done") : c.state === "restarting" ? "idle" : "waiting");

export function ContainerCard({ c, m, a, inGroup, compact }: { c: AdoptableContainer; m: Model; a: Actions; inGroup?: boolean; compact?: boolean }) {
  const binds = c.mounts.filter((x) => x.bind);
  const adopt = (mode: AdoptMode) => a.plan({ op: "adopt", target: m.target!, service: c.id, containers: [c.id], mode });
  return (
    <li className={cn("flex flex-col gap-2 p-3", inGroup ? "border-t first:border-t-0" : "rounded-lg border bg-card")}>
      <div className="flex items-start gap-3">
        <span className="mt-0.5 grid size-8 shrink-0 place-items-center rounded-md border bg-raised text-muted-foreground">
          <Container className="size-4" />
        </span>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
            <span className="font-medium">{c.name}</span>
            <Chip>
              <StatusDot status={stateDot(c)} className="size-1.5" />
              {c.state}
              {c.health !== "none" && c.state === "running" ? ` · ${c.health}` : ""}
            </Chip>
            {c.adopted && <Chip tone={c.adopted.mode === "manage" ? "green" : "blue"}>{c.adopted.mode === "manage" ? "Managed" : "Watching"}</Chip>}
          </div>
          <div className="truncate font-mono text-[11px] text-muted-foreground" title={c.image.digest ?? undefined}>
            {c.image.ref}
            {c.image.digest ? ` · ${c.image.digest.slice(0, 19)}…` : " · no registry digest"}
          </div>
        </div>
        {!compact && <span className="shrink-0 text-[11px] text-muted-foreground">made {since(c.created)}</span>}
      </div>
      <dl className="grid gap-x-4 gap-y-1 text-xs text-muted-foreground sm:grid-cols-2">
        {c.ports.length > 0 && (
          <div className="flex min-w-0 items-center gap-1.5">
            <Network className="size-3.5 shrink-0" />
            <dt className="sr-only">Ports</dt>
            <dd className="truncate font-mono">{c.ports.join(", ")}</dd>
          </div>
        )}
        {c.mounts.length > 0 && (
          <div className="flex min-w-0 items-center gap-1.5">
            <HardDrive className="size-3.5 shrink-0" />
            <dt className="sr-only">Mounts</dt>
            <dd className="truncate">
              {c.mounts.map((x, i) => (
                <span key={x.target}>
                  {i > 0 && ", "}
                  <span className={cn("font-mono", x.bind && "text-warn")} title={x.bind ? "Bind mount: a host folder, kept as it is" : "Volume"}>
                    {x.source}
                  </span>
                </span>
              ))}
            </dd>
          </div>
        )}
        {c.envNames.length > 0 && (
          <div className="flex min-w-0 items-center gap-1.5">
            <Settings2 className="size-3.5 shrink-0" />
            <dt className="sr-only">Environment</dt>
            <dd className="truncate" title={c.envNames.join(", ")}>
              {c.envNames.length} env value{c.envNames.length === 1 ? "" : "s"} (names only)
            </dd>
          </div>
        )}
        <div className="flex min-w-0 items-center gap-1.5">
          <FolderTree className="size-3.5 shrink-0" />
          <dt className="sr-only">Networks</dt>
          <dd className="truncate font-mono">{c.networks.join(", ")}</dd>
        </div>
      </dl>
      {binds.length > 0 && !c.watchOnly && <p className="text-[11px] text-warn">Bind mounts are kept as they are when managed.</p>}
      {!inGroup && (
        <div className="flex flex-wrap items-center gap-2">
          {c.adopted ? (
            <>
              <span className="text-xs text-muted-foreground">Adopted {since(c.adopted.at)}</span>
              <Button size="sm" variant="outline" className="ml-auto" onClick={() => a.plan({ op: "release", target: m.target!, service: c.id, containers: [c.id] })}>
                Release…
              </Button>
            </>
          ) : (
            <>
              <Button size="sm" variant="outline" onClick={() => adopt("watch")} title={WATCH_NOTE}>
                <Eye /> Watch…
              </Button>
              <Button size="sm" variant="outline" disabled={Boolean(c.watchOnly)} onClick={() => adopt("manage")} title={c.watchOnly}>
                <Layers /> Manage…
              </Button>
              {c.watchOnly && (
                <span className="flex items-center gap-1 text-[11px] text-muted-foreground">
                  <TriangleAlert className="size-3" /> Watch only (start, stop, restart): {c.watchOnly}
                </span>
              )}
            </>
          )}
        </div>
      )}
    </li>
  );
}

function ComposeGroup({ g, m, a, compact }: { g: AdoptGroup; m: Model; a: Actions; compact?: boolean }) {
  const ids = g.containers.map((c) => c.id);
  const adopted = g.containers.filter((c) => c.adopted);
  const only = g.containers.find((c) => c.watchOnly);
  const all = adopted.length === g.containers.length;
  const subject = `compose:${g.project}`;
  return (
    <li className="rounded-lg border bg-card" aria-label={`Compose project ${g.project}`}>
      <div className="flex flex-wrap items-center gap-2 border-b px-3 py-2">
        <Boxes className="size-4 text-muted-foreground" />
        <span className="text-sm font-medium">{g.project}</span>
        <Chip>compose · {g.containers.length}</Chip>
        <div className={cn("flex flex-wrap gap-2", compact ? "w-full" : "ml-auto")}>
          {all ? (
            <Button size="sm" variant="outline" onClick={() => a.plan({ op: "release", target: m.target!, service: subject, containers: ids })}>
              Release group…
            </Button>
          ) : adopted.length === 0 ? (
            <>
              <Button size="sm" variant="outline" title={WATCH_NOTE} onClick={() => a.plan({ op: "adopt", target: m.target!, service: subject, containers: ids, mode: "watch" })}>
                <Eye /> Watch group…
              </Button>
              <Button size="sm" variant="outline" disabled={Boolean(only)} title={only ? `${only.name}: ${only.watchOnly}` : undefined} onClick={() => a.plan({ op: "adopt", target: m.target!, service: subject, containers: ids, mode: "manage" })}>
                <Layers /> Manage group…
              </Button>
            </>
          ) : (
            <span className="text-xs text-muted-foreground">Partly adopted outside this group</span>
          )}
        </div>
      </div>
      <p className="flex gap-1.5 border-b bg-warn/5 px-3 py-1.5 text-[11px] text-warn">
        <TriangleAlert className="mt-px size-3 shrink-0" />
        Once managed, running docker compose up for {g.project} will fight the manager. Use one or the other.
      </p>
      <ul>
        {g.containers.map((c) => (
          <ContainerCard key={c.id} c={c} m={m} a={a} inGroup compact={compact} />
        ))}
      </ul>
    </li>
  );
}

export function AdoptTab({ m, a, api, compact }: { m: Model; a: Actions; api: ServicesApi; compact?: boolean }) {
  const target = m.target!;
  const { load, reload, refreshing } = useTargetLoad(() => api.adoptable(target), target, m.rev);
  if (load.status === "loading") return <Skeleton rows={3} />;
  if (load.status === "error") return <LoadError text={load.error} retry={reload} />;
  const groups = groupAdoptable(load.data);
  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-center gap-2 text-xs text-muted-foreground">
        <span className="min-w-0 flex-1">
          Containers no manager runs yet. Listed read-only: nothing changes until you adopt one, and env values are never read here. {WATCH_NOTE}
        </span>
        <Button size="icon-sm" variant="ghost" aria-label="Read again" onClick={reload} disabled={refreshing}>
          <RefreshCw className={cn(refreshing && "animate-spin")} />
        </Button>
      </div>
      {groups.length === 0 ? (
        <EmptyState icon={<Container className="size-6" />} title="Nothing to adopt" hint="Every container on this target is already run by Services." />
      ) : (
        <ul className="flex flex-col gap-2" aria-label="Adoptable containers">
          {groups.map((g) => (g.project ? <ComposeGroup key={`p-${g.project}`} g={g} m={m} a={a} compact={compact} /> : <ContainerCard key={g.containers[0]!.id} c={g.containers[0]!} m={m} a={a} compact={compact} />))}
        </ul>
      )}
    </div>
  );
}
