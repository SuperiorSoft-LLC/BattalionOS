// SPDX-License-Identifier: Apache-2.0
// The plan sheet (CLOUD-MANAGER.md 8.1): every write shows exactly what will change before anything runs: the steps, the
// images (reference, digest, who signed it), whether it fits in memory, and the warnings. Allow applies that plan and only
// that plan (its hash); a plan the engine refuses offers no Allow. Drawn in the one modal, AppDialog.
import { Archive, ArrowRightLeft, CircleAlert, Download, Eye, FileCog, Globe, HardDrive, Info, KeyRound, Link2, Network, Play, RotateCcw, ShieldAlert, ShieldCheck, Smartphone, Trash2, TriangleAlert } from "lucide-react";
import type { ReactNode } from "react";
import { AppDialog, Button, cn, MeterBar, ProgressLine, RefusalBanner } from "../../vendor/kit";
import { allowLabel, currentTarget, megabytes, nameOf, needsApproval, OP_TITLE, type Model } from "../store";
import { isTrustOp, type ChangeKind, type PlanWarning } from "../types";
import type { Actions } from "../useServices";
import { Sec4Approvals, WarningText } from "./Approvals";

const KIND_ICON: Record<ChangeKind, ReactNode> = {
  device: <Smartphone />,
  adopt: <Eye />,
  pull: <Download />,
  create: <Play />,
  replace: <ArrowRightLeft />,
  remove: <Trash2 />,
  volume: <HardDrive />,
  network: <Network />,
  secret: <KeyRound />,
  route: <Globe />,
  backup: <Archive />,
  dependency: <Link2 />,
  restore: <RotateCcw />,
  config: <FileCog />,
};

const WARN: Record<PlanWarning["level"], { icon: ReactNode; cls: string }> = {
  info: { icon: <Info />, cls: "border-info/40 bg-info/10 text-info" },
  warn: { icon: <TriangleAlert />, cls: "border-warn/50 bg-warn/10 text-warn" },
  danger: { icon: <CircleAlert />, cls: "border-danger/60 bg-danger/10 text-danger" },
};

const shortDigest = (d: string) => (d.length > 20 ? `${d.slice(0, 19)}…${d.slice(-6)}` : d);

export function sheetTitle(m: Model): string {
  const s = m.sheet;
  if (!s) return "";
  const p = "planned" in s ? s.planned?.plan : undefined;
  // Adopt, release and device changes name their subject from the plan (a container, a compose project, a device).
  const name = isTrustOp(s.req.op) ? (p?.serviceName ?? s.req.device?.name ?? "") : nameOf(m, s.req.service);
  const to = p?.toVersion && (s.req.op === "install" || s.req.op === "update" || s.req.op === "rollback") ? ` ${p.toVersion}` : "";
  return `${OP_TITLE[s.req.op]} ${name}${to}`;
}

export function PlanSheet({ m, a }: { m: Model; a: Actions }) {
  const s = m.sheet;
  const t = currentTarget(m);
  const planned = s && "planned" in s ? s.planned : undefined;
  const p = planned?.plan;
  const allow = s ? allowLabel(s.req) : { text: "", destructive: false };
  const applying = s?.status === "applying";
  const canAllow = s?.status === "ready" && !p?.refused;
  return (
    <AppDialog
      open={Boolean(s)}
      onOpenChange={(o) => !o && !applying && a.closeSheet()}
      title={sheetTitle(m)}
      description={s && isTrustOp(s.req.op) ? `On ${t?.label ?? "this target"}. This device signs the command; nothing changes until you do.` : `On ${t?.label ?? "this target"}. Nothing runs until you allow it.`}
      footer={
        <div className="flex w-full flex-wrap items-center justify-end gap-2">
          {planned && <span className="mr-auto hidden font-mono text-[10px] text-muted-foreground sm:inline">plan {planned.planSha256.slice(0, 12)}</span>}
          <Button variant="ghost" onClick={a.closeSheet} disabled={applying}>
            Cancel
          </Button>
          <Button variant={allow.destructive ? "destructive" : "default"} disabled={!canAllow} onClick={a.allow} autoFocus={!allow.destructive}>
            {applying ? "Starting…" : allow.text}
          </Button>
        </div>
      }
    >
      {s?.status === "planning" && (
        <div className="flex flex-col gap-2 py-6" aria-live="polite">
          <ProgressLine value={null} />
          <span className="text-center text-sm text-muted-foreground">Working out what will change…</span>
        </div>
      )}
      {s?.status === "error" && !needsApproval(s) && <RefusalBanner text={s.error} onDismiss={a.closeSheet} />}
      {needsApproval(s) && s?.status === "error" && (
        <div className="flex flex-col gap-3">
          <div role="alert" className="flex gap-2 rounded-lg border border-warn/50 bg-warn/10 p-3 text-sm text-warn [&_svg]:size-4 [&_svg]:shrink-0">
            <ShieldAlert />
            <span>{s.error}</span>
          </div>
          <Sec4Approvals sheet={s} onApprove={a.approve} />
        </div>
      )}
      {p && (
        <div className="flex flex-col gap-4">
          {p.refused && (
            <div role="alert" className="flex gap-2 rounded-lg border border-danger/60 bg-danger/10 p-3 text-sm text-danger [&_svg]:size-4 [&_svg]:shrink-0">
              <ShieldAlert />
              <span>{p.refused}</span>
            </div>
          )}
          {p.warnings.length > 0 && (
            <ul className="flex flex-col gap-1.5" aria-label="Warnings">
              {p.warnings.map((w, i) => (
                <li key={i} className={cn("flex gap-2 rounded-lg border px-3 py-2 text-sm [&_svg]:mt-0.5 [&_svg]:size-4 [&_svg]:shrink-0", WARN[w.level].cls)}>
                  {w.code === "signature-removed" || w.code === "key-changed" ? <ShieldAlert /> : WARN[w.level].icon}
                  <WarningText w={w} />
                </li>
              ))}
            </ul>
          )}
          <Sec4Approvals sheet={s} onApprove={a.approve} />
          <section aria-label="What will change">
            <h3 className="mb-2 text-xs font-medium tracking-wide text-muted-foreground uppercase">What will change</h3>
            <ol className="flex flex-col gap-0.5">
              {p.changes.map((c, i) => (
                <li key={i} className="flex gap-3 rounded-md px-2 py-1.5 hover:bg-raised/40">
                  <span className={cn("mt-0.5 grid size-6 shrink-0 place-items-center rounded-md border bg-raised text-muted-foreground [&_svg]:size-3.5", c.destructive && "border-danger/50 bg-danger/10 text-danger")}>{KIND_ICON[c.kind]}</span>
                  <span className="min-w-0 flex-1">
                    <span className={cn("block text-sm", c.destructive && "font-medium text-danger")}>{c.text}</span>
                    {c.detail && <span className={cn("block truncate text-xs text-muted-foreground", c.detail.startsWith("sha256:") && "font-mono text-[11px]")}>{c.detail}</span>}
                  </span>
                </li>
              ))}
            </ol>
          </section>
          {p.images.length > 0 && (
            <section aria-label="Images">
              <h3 className="mb-2 text-xs font-medium tracking-wide text-muted-foreground uppercase">Images</h3>
              <ul className="flex flex-col gap-1.5">
                {p.images.map((im) => (
                  <li key={im.digest} className="flex flex-wrap items-center gap-x-3 gap-y-1 rounded-lg border bg-card px-3 py-2">
                    <span className="min-w-0 flex-1 truncate font-mono text-xs">{im.ref}</span>
                    <span className="font-mono text-[11px] text-muted-foreground" title={im.digest}>
                      {shortDigest(im.digest)}
                    </span>
                    <span className={cn("flex items-center gap-1 text-xs [&_svg]:size-3.5", im.signedBy ? "text-ok" : "text-warn")}>
                      {im.signedBy ? <ShieldCheck /> : <ShieldAlert />}
                      {im.signedBy ? `Signed by ${im.signedBy}` : "Not signed"}
                    </span>
                  </li>
                ))}
              </ul>
            </section>
          )}
          {p.memory.needMb > 0 && (
            <section aria-label="Memory" className="flex flex-col gap-1.5">
              <div className="flex justify-between text-xs">
                <span className="font-medium tracking-wide text-muted-foreground uppercase">Memory</span>
                <span className={cn("font-mono", p.memory.fits ? "text-muted-foreground" : "text-danger")}>
                  needs {megabytes(p.memory.needMb)} · {megabytes(p.memory.freeMb)} free
                </span>
              </div>
              <MeterBar value={p.memory.freeMb > 0 ? Math.min(100, Math.round((p.memory.needMb / p.memory.freeMb) * 100)) : 100} size="sm" label="Share of free memory this needs" />
            </section>
          )}
        </div>
      )}
    </AppDialog>
  );
}
