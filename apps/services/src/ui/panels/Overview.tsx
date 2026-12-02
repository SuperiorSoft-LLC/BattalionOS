// SPDX-License-Identifier: Apache-2.0
// Overview: what runs (state, since when, memory against its limit, the pinned image), what it is tied to, restart / stop /
// start, and Remove ("Keep data" on by default; deleting data needs the service's name typed, CLOUD-MANAGER.md 8.1).
import { Play, RotateCw, Square, Trash2 } from "lucide-react";
import { useId, useState } from "react";
import { Button, Input, Label, MeterBar, PanelCard, Switch } from "../../../vendor/kit";
import { megabytes, since, type Model } from "../../store";
import type { InstalledService } from "../../types";
import type { Actions } from "../../useServices";

function Row({ k, children }: { k: string; children: React.ReactNode }) {
  return (
    <div className="grid grid-cols-[8rem_1fr] gap-2 py-1.5 text-sm max-sm:grid-cols-1 max-sm:gap-0.5">
      <dt className="text-muted-foreground">{k}</dt>
      <dd className="min-w-0 break-words">{children}</dd>
    </div>
  );
}

export function OverviewPanel({ s, m, a, nameOf }: { s: InstalledService; m: Model; a: Actions; nameOf: (id: string) => string }) {
  const busy = Boolean(m.running[s.id]);
  const pct = s.memoryLimitMb ? Math.round((s.memoryMb / s.memoryLimitMb) * 100) : null;
  return (
    <div className="flex flex-col gap-3">
      <PanelCard
        title="Status"
        action={
          <div className="flex gap-1.5">
            {s.state === "stopped" ? (
              <Button size="sm" variant="outline" disabled={busy} onClick={() => a.start(s.id)}>
                <Play /> Start
              </Button>
            ) : (
              <>
                <Button size="sm" variant="outline" disabled={busy} onClick={() => a.restart(s.id)}>
                  <RotateCw /> Restart
                </Button>
                <Button size="sm" variant="ghost" disabled={busy} onClick={() => a.stop(s.id)}>
                  <Square /> Stop
                </Button>
              </>
            )}
          </div>
        }
      >
        <dl className="divide-y divide-border/60">
          {s.state === "failed" && s.reason && <Row k="Problem">{s.reason}</Row>}
          <Row k="Address">{s.url ? <span className="font-mono text-xs">{s.url}</span> : "Internal: other services only"}</Row>
          {s.startedAt && s.state !== "stopped" && <Row k="Running since">{since(s.startedAt)}</Row>}
          {s.state !== "stopped" && (
            <Row k="Memory">
              <div className="flex max-w-sm flex-col gap-1">
                <span className="font-mono text-xs">
                  {megabytes(s.memoryMb)}
                  {s.memoryLimitMb ? ` of ${megabytes(s.memoryLimitMb)} limit` : ""}
                </span>
                {pct != null && <MeterBar value={pct} size="sm" label={`${s.name} memory`} />}
              </div>
            </Row>
          )}
          <Row k="Depends on">{s.depends.length ? s.depends.map(nameOf).join(", ") : "Nothing"}</Row>
          <Row k="Used by">{s.usedBy.length ? s.usedBy.map(nameOf).join(", ") : "Nothing"}</Row>
        </dl>
      </PanelCard>
      <PanelCard title="Image">
        <dl className="divide-y divide-border/60">
          <Row k="Reference">
            <span className="font-mono text-xs">{s.image.ref}</span>
          </Row>
          <Row k="Digest">
            <span className="font-mono text-[11px] break-all text-muted-foreground">{s.image.digest}</span>
          </Row>
          <Row k="Signed by">{s.image.signedBy ?? <span className="text-warn">Not signed by its publisher (the digest is pinned)</span>}</Row>
        </dl>
      </PanelCard>
      <RemoveCard s={s} m={m} a={a} busy={busy} nameOf={nameOf} />
    </div>
  );
}

function RemoveCard({ s, m, a, busy, nameOf }: { s: InstalledService; m: Model; a: Actions; busy: boolean; nameOf: (id: string) => string }) {
  const [keep, setKeep] = useState(true);
  const [typed, setTyped] = useState("");
  const id = useId();
  const blockedBy = s.usedBy.map(nameOf);
  const confirmed = keep || typed.trim() === s.name;
  return (
    <PanelCard title="Remove">
      <div className="flex flex-col gap-3 text-sm">
        {blockedBy.length > 0 ? (
          <p className="text-muted-foreground">
            {blockedBy.join(", ")} {blockedBy.length === 1 ? "depends" : "depend"} on {s.name}. Remove {blockedBy.length === 1 ? "it" : "them"} first.
          </p>
        ) : (
          <>
            <div className="flex items-center justify-between gap-3">
              <Label htmlFor={`${id}-keep`} className="flex flex-col items-start gap-0.5">
                <span>Keep data</span>
                <span className="text-xs font-normal text-muted-foreground">Install it again later and everything is still there.</span>
              </Label>
              <Switch id={`${id}-keep`} checked={keep} onCheckedChange={(v) => (setKeep(v), setTyped(""))} />
            </div>
            {!keep && (
              <div className="flex flex-col gap-1">
                <Label htmlFor={`${id}-name`} className="text-xs text-danger">
                  Type {s.name} to delete its data for good
                </Label>
                <Input id={`${id}-name`} value={typed} onChange={(e) => setTyped(e.target.value)} autoComplete="off" className="max-w-xs" />
              </div>
            )}
          </>
        )}
        <Button
          size="sm"
          variant="destructive"
          className="self-start"
          disabled={busy || blockedBy.length > 0 || !confirmed}
          onClick={() => a.plan({ op: "remove", target: m.target!, service: s.id, deleteData: !keep })}
        >
          <Trash2 /> {keep ? `Remove ${s.name}…` : `Remove ${s.name} and its data…`}
        </Button>
      </div>
    </PanelCard>
  );
}
