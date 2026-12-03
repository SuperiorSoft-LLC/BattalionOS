// SPDX-License-Identifier: Apache-2.0
// Updates: the version that runs, the newer one with what it brings, Update (opens the plan sheet with the diff), and Roll
// back while the previous copy is kept. The catalog's versions are listed so the person sees where they stand; any other
// version can be planned from its row (an older one is a downgrade the plan sheet asks to approve, CM-SEC4 / CM-UI4).
import { ArrowUpCircle, CheckCircle2, History } from "lucide-react";
import { Button, Chip, PanelCard } from "../../../vendor/kit";
import { newer, type Model } from "../../store";
import type { CatalogEntry, InstalledService } from "../../types";
import type { Actions } from "../../useServices";

export function UpdatesPanel({ s, entry, m, a }: { s: InstalledService; entry?: CatalogEntry; m: Model; a: Actions }) {
  const busy = Boolean(m.running[s.id]);
  const next = s.available ? entry?.versions.find((v) => v.version === s.available) : undefined;
  return (
    <div className="flex flex-col gap-3">
      <PanelCard>
        {s.available ? (
          <div className="flex flex-col gap-3 sm:flex-row sm:items-center">
            <ArrowUpCircle className="size-6 shrink-0 text-warn" />
            <div className="min-w-0 flex-1">
              <div className="font-medium">
                {s.name} {s.available} is available
              </div>
              <div className="text-sm text-muted-foreground">{next?.summary ?? `You run ${s.version}.`}</div>
              <div className="mt-1 text-xs text-muted-foreground">Its data is backed up first. If the new version is not healthy, it goes back on its own.</div>
            </div>
            <Button disabled={busy} onClick={() => a.plan({ op: "update", target: m.target!, service: s.id })}>
              Update to {s.available}…
            </Button>
          </div>
        ) : (
          <div className="flex items-center gap-3">
            <CheckCircle2 className="size-6 shrink-0 text-ok" />
            <div>
              <div className="font-medium">Up to date</div>
              <div className="text-sm text-muted-foreground">
                {s.name} {s.version} is the newest version in your catalogs.
              </div>
            </div>
          </div>
        )}
      </PanelCard>
      <PanelCard title="Roll back">
        {s.previous ? (
          <div className="flex flex-col gap-2 sm:flex-row sm:items-center">
            <History className="size-5 shrink-0 text-muted-foreground" />
            <p className="flex-1 text-sm">
              {s.previous} is kept, stopped, from the last update. Going back starts it again on the same data.
            </p>
            <Button variant="outline" disabled={busy} onClick={() => a.plan({ op: "rollback", target: m.target!, service: s.id })}>
              Roll back to {s.previous}…
            </Button>
          </div>
        ) : (
          <p className="text-sm text-muted-foreground">No earlier version is kept. After an update, the version before it stays here so you can go back.</p>
        )}
      </PanelCard>
      {entry && (
        <PanelCard title="Versions">
          <ul className="flex flex-col divide-y divide-border/60">
            {entry.versions.map((v) => (
              <li key={v.version} className="flex flex-wrap items-center gap-2 py-2 text-sm">
                <span className="w-16 font-mono">{v.version}</span>
                {v.version === s.version && <Chip tone="green">Running</Chip>}
                {v.version === s.previous && <Chip>Kept</Chip>}
                {!v.image.signedBy && <Chip tone="amber">Not signed</Chip>}
                <span className="min-w-0 flex-1 truncate text-xs text-muted-foreground">{v.summary ?? ""}</span>
                {v.version !== s.version && (
                  <Button size="xs" variant="ghost" disabled={busy} onClick={() => a.plan({ op: "update", target: m.target!, service: s.id, version: v.version })}>
                    {newer(v.version, s.version) ? `Update to ${v.version}…` : `Go back to ${v.version}…`}
                  </Button>
                )}
              </li>
            ))}
          </ul>
        </PanelCard>
      )}
    </div>
  );
}
