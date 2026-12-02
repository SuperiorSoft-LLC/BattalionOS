// SPDX-License-Identifier: Apache-2.0
// Activity (CLOUD-MANAGER.md 4.8, 8.1): the audit log of the target (every accepted or refused command, automatic rollback,
// recovery and device change, with who signed it) and this device's own log of what it signed, each with its hash-chain
// check: a deleted or edited line breaks the chain and the page says so. The desktop draws a table; the phone sibling
// (Activity.phone.tsx) draws the same lines as cards from the same pieces below.
import { Bot, Laptop, Link2, Link2Off, Monitor, RefreshCw, ScrollText, Smartphone, Terminal } from "lucide-react";
import { useState, type ReactNode } from "react";
import { Button, Chip, cn, EmptyState } from "../../vendor/kit";
import type { ServicesApi } from "../api";
import { AUDIT_OP, currentTarget, refusalText, since, type Load, type Model } from "../store";
import type { AuditEntry, AuditLog, AuditSide } from "../types";
import { LoadError, Skeleton } from "./Lists";
import { useTargetLoad } from "./useTargetLoad";

/** The tab's state: which log, and its read. */
export function useActivity(m: Model, api: ServicesApi): { side: AuditSide; setSide: (s: AuditSide) => void; load: Load<AuditLog>; reload: () => void; refreshing: boolean } {
  const [side, setSide] = useState<AuditSide>("target");
  const target = m.target!;
  const r = useTargetLoad(() => api.audit(target, side), `${target}:${side}`, m.rev);
  return { side, setSide, ...r };
}

/** "Sam's phone updated Caddy", the line in words. */
export function auditText(e: AuditEntry): string {
  return `${AUDIT_OP[e.op] ?? e.op} ${e.subjectName ?? e.subject}`.trim();
}

export function ActorIcon({ e }: { e: AuditEntry }) {
  const cls = "size-3.5 shrink-0";
  if (e.actor === "engine") return <Bot className={cls} />;
  if (e.actor === "host-shell") return <Terminal className={cls} />;
  if (e.actorKind === "phone") return <Smartphone className={cls} />;
  if (e.actorKind === "laptop") return <Laptop className={cls} />;
  return <Monitor className={cls} />;
}

export function OutcomeChip({ e }: { e: AuditEntry }) {
  return e.outcome === "accepted" ? <Chip tone="green">Accepted</Chip> : <Chip tone="red">Refused</Chip>;
}

export function SideSwitch({ m, side, setSide, right }: { m: Model; side: AuditSide; setSide: (s: AuditSide) => void; right?: ReactNode }) {
  const t = currentTarget(m);
  const opts: { id: AuditSide; label: string }[] = [
    { id: "target", label: t?.kind === "local" ? "On This PC" : `On ${t?.label ?? "the server"}` },
    { id: "device", label: "Signed on this device" },
  ];
  return (
    <div className="flex items-center gap-2">
      <div role="radiogroup" aria-label="Which log" className="inline-flex rounded-lg border p-0.5">
        {opts.map((o) => (
          <button
            key={o.id}
            type="button"
            role="radio"
            aria-checked={side === o.id}
            onClick={() => setSide(o.id)}
            className={cn("rounded-md px-2.5 py-1 text-xs transition-colors focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:outline-none", side === o.id ? "bg-raised font-medium text-foreground" : "text-muted-foreground hover:text-foreground")}
          >
            {o.label}
          </button>
        ))}
      </div>
      <span className="ml-auto" />
      {right}
    </div>
  );
}

export function ChainBanner({ log }: { log: AuditLog }) {
  const n = log.entries.length;
  return log.chain.ok ? (
    <div className="flex items-center gap-2 rounded-lg border border-ok/40 bg-ok/5 px-3 py-2 text-xs text-ok" role="status">
      <Link2 className="size-3.5 shrink-0" />
      <span>
        Chain intact: {n} line{n === 1 ? "" : "s"}, each linked to the one before.
      </span>
    </div>
  ) : (
    <div className="flex items-center gap-2 rounded-lg border border-danger/60 bg-danger/10 px-3 py-2 text-xs text-danger" role="alert">
      <Link2Off className="size-3.5 shrink-0" />
      <span>The chain is broken at line {log.chain.brokenAt}: a line was edited or deleted after it was written. Lines from there on cannot be trusted.</span>
    </div>
  );
}

export function ReloadButton({ reload, refreshing }: { reload: () => void; refreshing: boolean }) {
  return (
    <Button size="icon-sm" variant="ghost" aria-label="Read again" onClick={reload} disabled={refreshing}>
      <RefreshCw className={cn(refreshing && "animate-spin")} />
    </Button>
  );
}

/** The loading, error and empty states both layouts share; null when there are lines to draw. */
export function activityState(load: Load<AuditLog>, reload: () => void): ReactNode | null {
  if (load.status === "loading") return <Skeleton rows={4} />;
  if (load.status === "error") return <LoadError text={load.error} retry={reload} />;
  if (!load.data.entries.length) return <EmptyState icon={<ScrollText className="size-6" />} title="No activity yet" hint="Every signed command, accepted or refused, is written here before it runs." />;
  return null;
}

export const isBroken = (log: AuditLog, e: AuditEntry) => !log.chain.ok && log.chain.brokenAt != null && e.seq >= log.chain.brokenAt;

export function ActivityTab({ m, api }: { m: Model; api: ServicesApi }) {
  const { side, setSide, load, reload, refreshing } = useActivity(m, api);
  const state = activityState(load, reload);
  return (
    <div className="flex flex-col gap-3">
      <SideSwitch m={m} side={side} setSide={setSide} right={<ReloadButton reload={reload} refreshing={refreshing} />} />
      {state ??
        (load.status === "ready" && (
          <>
            <ChainBanner log={load.data} />
            <div className="overflow-x-auto rounded-lg border bg-card">
              <table className="w-full text-sm" aria-label="Audit log">
                <thead className="border-b text-left text-[11px] tracking-wide text-muted-foreground uppercase">
                  <tr>
                    <th className="px-3 py-2 font-medium">#</th>
                    <th className="px-3 py-2 font-medium">When</th>
                    <th className="px-3 py-2 font-medium">Signed by</th>
                    <th className="px-3 py-2 font-medium">What</th>
                    {side === "device" && <th className="px-3 py-2 font-medium">Target</th>}
                    <th className="px-3 py-2 font-medium">Outcome</th>
                    <th className="px-3 py-2 font-medium">Plan</th>
                  </tr>
                </thead>
                <tbody>
                  {load.data.entries.map((e) => (
                    <tr key={e.seq} className={cn("border-b align-top last:border-b-0", isBroken(load.data, e) && "bg-danger/5")}>
                      <td className="px-3 py-2 font-mono text-[11px] text-muted-foreground">{e.seq}</td>
                      <td className="px-3 py-2 text-xs whitespace-nowrap text-muted-foreground" title={new Date(e.at).toLocaleString()}>
                        {since(e.at)}
                      </td>
                      <td className="px-3 py-2">
                        <span className="flex items-center gap-1.5">
                          <ActorIcon e={e} />
                          <span className="truncate">{e.actorName}</span>
                        </span>
                        {e.actorFingerprint && <span className="block font-mono text-[10px] text-muted-foreground">{e.actorFingerprint.slice(0, 16)}…</span>}
                      </td>
                      <td className="px-3 py-2">
                        <span className="block">{auditText(e)}</span>
                        {e.refusal && <span className="block text-xs text-danger">{refusalText(e.refusal)}</span>}
                      </td>
                      {side === "device" && <td className="px-3 py-2 text-xs text-muted-foreground">{e.target}</td>}
                      <td className="px-3 py-2">
                        <OutcomeChip e={e} />
                      </td>
                      <td className="px-3 py-2 font-mono text-[11px] text-muted-foreground" title={e.planSha256 ? `plan ${e.planSha256}\nline ${e.hash}` : `line ${e.hash}`}>
                        {e.planSha256 ? e.planSha256.slice(0, 10) : "—"}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </>
        ))}
    </div>
  );
}
