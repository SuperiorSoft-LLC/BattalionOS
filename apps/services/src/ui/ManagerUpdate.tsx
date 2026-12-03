// SPDX-License-Identifier: Apache-2.0
// CM-UI4 "Update manager" (CLOUD-MANAGER.md 7.6, slice C5): a server's cloud manager updates itself from a signed release.
//   1. "Choose release…": the OS picker for the release's service.json (its .minisig beside it);
//   2. the OS plans it (`os_services_manager_plan`, nothing sent): current -> new version, the digest-pinned image, who the
//      signature says signed it, the warnings, and the plan hash this device signs;
//      an older release is refused `downgrade` until the person ticks "Downgrade" (CM-SEC4 M2: the hash then covers it);
//   3. "Sign and update": `os_services_manager_update` with that hash; the OS re-plans and refuses `plan-changed` if the
//      file moved. The manager checks the signature against its pinned release key and hands over (takeover).
import { ArrowRight, FileUp, ShieldCheck, TriangleAlert } from "lucide-react";
import { useState } from "react";
import { errText, type ServicesApi } from "../api";
import { AppDialog, Button, cn, ProgressLine, RefusalBanner } from "../../vendor/kit";
import { codeOf, currentTarget, refusalText, type Model } from "../store";
import type { PlannedManager } from "../types";
import type { Actions } from "../useServices";
import { WarningText } from "./Approvals";

const shortDigest = (d: string) => (d.length > 20 ? `${d.slice(0, 19)}…${d.slice(-6)}` : d);

/** The plan of a manager update: current -> new, the image, the signature, the warnings. Pure (tests render it). */
export function ManagerPlanView({ planned }: { planned: PlannedManager }) {
  const p = planned.plan;
  return (
    <div className="flex flex-col gap-3">
      <div aria-label="Version" className="flex items-center justify-center gap-3 rounded-lg border bg-card px-3 py-4 font-mono">
        <span className="text-lg text-muted-foreground">{p.fromVersion ?? "unknown"}</span>
        <ArrowRight className="size-4 text-muted-foreground" />
        <span className={cn("text-lg font-semibold", p.downgrade ? "text-warn" : "text-foreground")}>{p.toVersion}</span>
      </div>
      {p.warnings.length > 0 && (
        <ul className="flex flex-col gap-1.5" aria-label="Warnings">
          {p.warnings.map((w, i) => (
            <li key={i} className={cn("flex gap-2 rounded-lg border px-3 py-2 text-sm [&_svg]:mt-0.5 [&_svg]:size-4 [&_svg]:shrink-0", w.level === "info" ? "border-info/40 bg-info/10 text-info" : w.level === "warn" ? "border-warn/50 bg-warn/10 text-warn" : "border-danger/60 bg-danger/10 text-danger")}>
              <TriangleAlert />
              <WarningText w={w} />
            </li>
          ))}
        </ul>
      )}
      <section aria-label="Release" className="flex flex-col gap-1.5">
        <h3 className="text-xs font-medium tracking-wide text-muted-foreground uppercase">Release</h3>
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1 rounded-lg border bg-card px-3 py-2">
          <span className="min-w-0 flex-1 truncate font-mono text-xs">{p.image.ref}</span>
          <span className="font-mono text-[11px] text-muted-foreground" title={p.image.digest}>
            {shortDigest(p.image.digest)}
          </span>
        </div>
        <p className="flex items-start gap-1.5 text-xs text-muted-foreground [&_svg]:mt-0.5 [&_svg]:size-3.5 [&_svg]:shrink-0 [&_svg]:text-ok">
          <ShieldCheck />
          <span>
            {p.signedAs ? `Signed as “${p.signedAs}”. ` : "Signed. "}
            The manager checks this signature against the release key it pins before it pulls the image, and refuses it otherwise.
          </span>
        </p>
      </section>
      <p className="text-xs text-muted-foreground">The new manager starts beside the old one and takes over; your services keep running. If it does not come up, the old one stays.</p>
      <p className="font-mono text-[10px] text-muted-foreground">plan {planned.planSha256.slice(0, 12)}</p>
    </div>
  );
}

export function ManagerUpdateDialog({ m, a, api }: { m: Model; a: Actions; api: ServicesApi }) {
  const [release, setRelease] = useState<string | null>(null);
  const [planned, setPlanned] = useState<PlannedManager | null>(null);
  const [downgrade, setDowngrade] = useState(false);
  const [askDowngrade, setAskDowngrade] = useState(false);
  const [busy, setBusy] = useState<"planning" | "signing" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const t = currentTarget(m);
  if (m.serverDialog !== "manager-update" || !t) return null;

  const reset = () => {
    setRelease(null);
    setPlanned(null);
    setDowngrade(false);
    setAskDowngrade(false);
    setError(null);
  };
  const close = () => {
    if (busy) return;
    reset();
    a.serverDialog.close();
  };
  const plan = async (url: string, allowDowngrade: boolean) => {
    setBusy("planning");
    setError(null);
    setPlanned(null);
    try {
      const p = await api.managerPlan(t.id, url, allowDowngrade);
      setPlanned(p);
      if (p.plan.downgrade) setAskDowngrade(true);
    } catch (e) {
      const text = errText(e);
      if (codeOf(text) === "downgrade") setAskDowngrade(true);
      setError(refusalText(text));
    } finally {
      setBusy(null);
    }
  };
  const choose = async () => {
    const url = await api.pickManagerRelease().catch((e) => (setError(refusalText(errText(e))), null));
    if (!url) return;
    setRelease(url);
    setDowngrade(false);
    setAskDowngrade(false);
    await plan(url, false);
  };
  const tick = (v: boolean) => {
    setDowngrade(v);
    if (release) void plan(release, v);
  };
  const sign = async () => {
    if (!release || !planned) return;
    setBusy("signing");
    setError(null);
    try {
      await api.managerUpdate(t.id, release, planned.planSha256, planned.plan.downgrade);
      const version = planned.plan.toVersion;
      reset();
      a.serverDialog.managerUpdated(version);
    } catch (e) {
      const text = errText(e);
      setError(refusalText(text));
      // The release moved under the person: show its new plan, never sign what they did not see.
      if (codeOf(text) === "plan-changed") void plan(release, downgrade);
    } finally {
      setBusy(null);
    }
  };
  const current = t.server?.managerVersion;
  return (
    <AppDialog
      open
      onOpenChange={(o) => !o && close()}
      title={`Update the manager of ${t.label}`}
      description={current ? `It runs manager ${current}. Choose a signed release to update it to.` : "Choose a signed manager release to update it to."}
      footer={
        <div className="flex w-full flex-wrap items-center justify-end gap-2">
          <Button variant="ghost" onClick={close} disabled={Boolean(busy)}>
            Cancel
          </Button>
          <Button onClick={() => void sign()} disabled={!planned || Boolean(busy)} variant={planned?.plan.downgrade ? "destructive" : "default"}>
            {busy === "signing" ? "Signing…" : planned?.plan.downgrade ? `Sign and downgrade to ${planned.plan.toVersion}` : planned ? `Sign and update to ${planned.plan.toVersion}` : "Sign and update"}
          </Button>
        </div>
      }
    >
      <ManagerUpdateBody release={release} planned={planned} busy={busy} error={error} askDowngrade={askDowngrade} downgrade={downgrade} onChoose={() => void choose()} onDowngrade={tick} onDismissError={() => setError(null)} />
    </AppDialog>
  );
}

/** The dialog's content by step (pure: tests render each). */
export function ManagerUpdateBody(p: {
  release: string | null;
  planned: PlannedManager | null;
  busy: "planning" | "signing" | null;
  error: string | null;
  askDowngrade: boolean;
  downgrade: boolean;
  onChoose(): void;
  onDowngrade(v: boolean): void;
  onDismissError(): void;
}) {
  const file = p.release ? decodeURI(p.release.replace(/^file:\/+/, "")).split("/").slice(-2).join("/") : null;
  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" variant={p.release ? "outline" : "default"} onClick={p.onChoose} disabled={Boolean(p.busy)} autoFocus>
          <FileUp /> {p.release ? "Choose another release…" : "Choose release…"}
        </Button>
        {file ? <span className="min-w-0 truncate font-mono text-xs text-muted-foreground" title={p.release ?? ""}>{file}</span> : <span className="text-xs text-muted-foreground">A manager release is a service.json with its .minisig beside it.</span>}
      </div>
      {/* A downgrade refusal is answered by the box below, not shown as an error. */}
      {p.error && !(p.askDowngrade && !p.downgrade && !p.planned) && <RefusalBanner text={p.error} onDismiss={p.onDismissError} />}
      {p.askDowngrade && (
        <label htmlFor="manager-downgrade" className="flex cursor-pointer items-start gap-2.5 rounded-lg border border-warn/50 bg-warn/5 p-3 text-sm">
          <input id="manager-downgrade" type="checkbox" className="mt-1 size-4 shrink-0 accent-[var(--color-warn)]" checked={p.downgrade} disabled={Boolean(p.busy)} onChange={(e) => p.onDowngrade(e.target.checked)} />
          <span>
            <span className="block font-medium">Downgrade</span>
            <span className="block text-xs text-muted-foreground">This release is older than the manager that runs. Tick this only to go back on purpose; your signature then covers the downgrade itself.</span>
          </span>
        </label>
      )}
      {p.busy === "planning" && (
        <div className="flex flex-col gap-2 py-4" aria-live="polite">
          <ProgressLine value={null} />
          <span className="text-center text-sm text-muted-foreground">Reading the release…</span>
        </div>
      )}
      {p.planned && <ManagerPlanView planned={p.planned} />}
    </div>
  );
}
