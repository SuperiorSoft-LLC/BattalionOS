// SPDX-License-Identifier: Apache-2.0
// Backups: the snapshots of the service's data (newest first), "Back up now" (runs at once: it destroys nothing) and Restore
// (overwrites data, so it goes through the plan sheet).
import { Archive, DatabaseBackup } from "lucide-react";
import { Button, Chip, EmptyState, PanelCard } from "../../../vendor/kit";
import type { ServicesApi } from "../../api";
import { bytes, since, type Model } from "../../store";
import type { InstalledService } from "../../types";
import type { Actions } from "../../useServices";
import { LoadError, Skeleton } from "../Lists";
import { useLoad } from "../useLoad";

export function BackupsPanel({ api, target, s, m, a }: { api: ServicesApi; target: string; s: InstalledService; m: Model; a: Actions }) {
  const running = m.running[s.id];
  // Read again when an action on this service ends (a new snapshot from "Back up now" or an update).
  const { load, reload } = useLoad(() => api.backups(target, s.id), `${target}/${s.id}/${running ? "busy" : "idle"}/${s.version}`);
  return (
    <PanelCard
      title="Backups"
      action={
        <Button size="sm" variant="outline" disabled={Boolean(running)} onClick={() => a.backupNow(s.id)}>
          <DatabaseBackup /> {running?.op === "backup.run" ? "Backing up…" : "Back up now"}
        </Button>
      }
    >
      {load.status === "loading" && <Skeleton rows={2} />}
      {load.status === "error" && <LoadError text={load.error} retry={reload} />}
      {load.status === "ready" &&
        (load.data.length === 0 ? (
          <EmptyState icon={<Archive className="size-6" />} title="No backups yet" hint="Updates back up the data first by themselves. You can also back up now." />
        ) : (
          <ul className="flex flex-col divide-y divide-border/60" aria-label="Backups">
            {load.data.map((b) => (
              <li key={b.id} className="flex flex-wrap items-center gap-x-3 gap-y-1 py-2 text-sm">
                <span className="min-w-36">{new Date(b.at).toLocaleString([], { dateStyle: "medium", timeStyle: "short" })}</span>
                <span className="text-xs text-muted-foreground">{since(b.at)}</span>
                <Chip>{b.kind === "pre-update" ? "Before update" : "Manual"}</Chip>
                <span className="font-mono text-xs text-muted-foreground">
                  {b.version} · {bytes(b.sizeBytes)}
                </span>
                <Button size="xs" variant="ghost" className="ml-auto" disabled={Boolean(running)} onClick={() => a.plan({ op: "backup.restore", target, service: s.id, backup: b.id })}>
                  Restore…
                </Button>
              </li>
            ))}
          </ul>
        ))}
    </PanelCard>
  );
}
