// SPDX-License-Identifier: MPL-2.0
// CM-UI2: the plan an app answered for a write, drawn on the OS Allow prompt in the look of the Services plan sheet
// (apps/services PlanSheet): a refusal, the warnings, what will change (red = data lost), the images and who signed them,
// and whether it fits in memory. Generic: a step's `kind` picks an icon when the OS knows it, else a plain dot. Theme tokens
// only, so light and dark both follow the kit.
import { Archive, ArrowRightLeft, Circle, CircleAlert, Download, FileCog, Globe, HardDrive, Info, KeyRound, Link2, Network, Play, RotateCcw, ShieldAlert, ShieldCheck, Trash2, TriangleAlert } from "lucide-react";
import type { ReactNode } from "react";
import { cn, MeterBar, ProgressLine } from "../kit";
import { megabytes, memoryShare, shortDigest, type Plan } from "./actions";

const KIND_ICON: Record<string, ReactNode> = {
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

const WARN: Record<"info" | "warn" | "danger", { icon: ReactNode; cls: string }> = {
  info: { icon: <Info />, cls: "border-info/40 bg-info/10 text-info" },
  warn: { icon: <TriangleAlert />, cls: "border-warn/50 bg-warn/10 text-warn" },
  danger: { icon: <CircleAlert />, cls: "border-danger/60 bg-danger/10 text-danger" },
};

const Heading = ({ children }: { children: ReactNode }) => <h3 className="mb-2 text-xs font-medium tracking-wide text-muted-foreground uppercase">{children}</h3>;

/** The plan is still coming from the app. */
export function PlanLoading({ app }: { app: string }) {
  return (
    <div className="flex flex-col gap-2 py-4" aria-live="polite" data-plan-loading>
      <ProgressLine value={null} />
      <span className="text-center text-sm text-muted-foreground">{app} is working out what will change…</span>
    </div>
  );
}

export function PlanPreview({ plan }: { plan: Plan }) {
  return (
    <div className="flex flex-col gap-4" data-plan-preview>
      {plan.refused && (
        <div role="alert" className="flex gap-2 rounded-lg border border-danger/60 bg-danger/10 p-3 text-sm text-danger [&_svg]:size-4 [&_svg]:shrink-0" data-plan-refused>
          <ShieldAlert />
          <span>{plan.refused}</span>
        </div>
      )}
      {plan.summary && <p className="text-sm">{plan.summary}</p>}
      {plan.warnings.length > 0 && (
        <ul className="flex flex-col gap-1.5" aria-label="Warnings">
          {plan.warnings.map((w, i) => (
            <li key={i} className={cn("flex gap-2 rounded-lg border px-3 py-2 text-sm [&_svg]:mt-0.5 [&_svg]:size-4 [&_svg]:shrink-0", WARN[w.level].cls)} data-plan-warning={w.level}>
              {WARN[w.level].icon}
              <span>{w.text}</span>
            </li>
          ))}
        </ul>
      )}
      {plan.changes.length > 0 && (
        <section aria-label="What will change">
          <Heading>What will change</Heading>
          <ol className="flex flex-col gap-0.5">
            {plan.changes.map((c, i) => (
              <li key={i} className="flex gap-3 rounded-md px-2 py-1.5" data-plan-change={c.destructive ? "destructive" : "plain"}>
                <span className={cn("mt-0.5 grid size-6 shrink-0 place-items-center rounded-md border bg-raised text-muted-foreground [&_svg]:size-3.5", c.destructive && "border-danger/50 bg-danger/10 text-danger")}>
                  {(c.kind && KIND_ICON[c.kind]) || <Circle />}
                </span>
                <span className="min-w-0 flex-1">
                  <span className={cn("block text-sm break-words", c.destructive && "font-medium text-danger")}>{c.text}</span>
                  {c.detail && <span className={cn("block truncate text-xs text-muted-foreground", c.detail.startsWith("sha256:") && "font-mono text-[11px]")}>{c.detail}</span>}
                </span>
              </li>
            ))}
          </ol>
        </section>
      )}
      {plan.images.length > 0 && (
        <section aria-label="Images">
          <Heading>Images</Heading>
          <ul className="flex flex-col gap-1.5">
            {plan.images.map((im, i) => (
              <li key={i} className="flex flex-wrap items-center gap-x-3 gap-y-1 rounded-lg border bg-card px-3 py-2" data-plan-image={im.signedBy ? "signed" : "unsigned"}>
                <span className="min-w-0 basis-full truncate font-mono text-xs sm:basis-auto sm:flex-1">{im.ref}</span>
                {im.digest && (
                  <span className="font-mono text-[11px] text-muted-foreground" title={im.digest}>
                    {shortDigest(im.digest)}
                  </span>
                )}
                <span className={cn("flex items-center gap-1 text-xs [&_svg]:size-3.5", im.signedBy ? "text-ok" : "text-warn")}>
                  {im.signedBy ? <ShieldCheck /> : <ShieldAlert />}
                  {im.signedBy ? `Signed by ${im.signedBy}` : "Not signed"}
                </span>
              </li>
            ))}
          </ul>
        </section>
      )}
      {plan.memory && (
        <section aria-label="Memory" className="flex flex-col gap-1.5" data-plan-memory={plan.memory.fits ? "fits" : "short"}>
          <div className="flex flex-wrap justify-between gap-x-2 text-xs">
            <span className="font-medium tracking-wide text-muted-foreground uppercase">Memory</span>
            <span className={cn("font-mono", plan.memory.fits ? "text-muted-foreground" : "text-danger")}>
              needs {megabytes(plan.memory.needMb)} · {megabytes(plan.memory.freeMb)} free
            </span>
          </div>
          <MeterBar value={memoryShare(plan.memory)} size="sm" label="Share of free memory this needs" />
        </section>
      )}
    </div>
  );
}
