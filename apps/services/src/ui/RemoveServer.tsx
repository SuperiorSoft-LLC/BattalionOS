// SPDX-License-Identifier: Apache-2.0
// CM-UI4 "Remove server": this PC forgets a server (its entry, connection and pinned host key, `os_services_server_remove`).
// The person chooses what happens to what runs there:
//   keep    (default) its services and data stay and keep running; the server can be added again later;
//   remove  each service is removed with its data first (plan -> apply with the plan's hash, `deleteData: true`, the
//           services that others use last), then the server is forgotten. One failure stops it and the server stays.
// A server that cannot be reached can only be forgotten.
import { Server, Trash2 } from "lucide-react";
import { useState } from "react";
import { errText, type ServicesApi } from "../api";
import { AppDialog, Button, cn, ProgressLine, RefusalBanner } from "../../vendor/kit";
import { currentTarget, installedList, refusalText, type Model } from "../store";
import type { InstalledService, OpDone } from "../types";
import type { Actions } from "../useServices";

export type RemoveChoice = "keep" | "remove";

/** The order services are removed in: a service another one uses goes after its users. */
export function removalOrder(list: InstalledService[]): InstalledService[] {
  const left = [...list];
  const out: InstalledService[] = [];
  while (left.length) {
    const i = left.findIndex((s) => !s.usedBy.some((u) => left.some((x) => x.id === u)));
    out.push(...left.splice(i < 0 ? 0 : i, 1));
  }
  return out;
}

/** Plan and apply one removal with its data, and wait for the engine's end event. */
async function removeOne(api: ServicesApi, target: string, s: InstalledService): Promise<void> {
  const req = { op: "remove" as const, target, service: s.id, deleteData: true };
  const { plan, planSha256 } = await api.plan(req);
  if (plan.refused) throw new Error(`${s.name}: ${plan.refused}`);
  let finish!: (d: OpDone) => void;
  const ended = new Promise<OpDone>((r) => (finish = r));
  const off = api.onDone((d) => void (d.target === target && d.service === s.id && finish(d)));
  try {
    await api.apply(req, planSha256);
    const done = await ended;
    if (!done.ok) throw new Error(`${s.name}: ${refusalText(done.error ?? "it could not be removed")}`);
  } finally {
    off();
  }
}

export function RemoveServerDialog({ m, a, api }: { m: Model; a: Actions; api: ServicesApi }) {
  const [choice, setChoice] = useState<RemoveChoice>("keep");
  const [step, setStep] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const t = currentTarget(m);
  if (m.serverDialog !== "remove-server" || !t || t.kind !== "ssh") return null;
  const services = removalOrder(installedList(m));
  const busy = step !== null;

  const close = () => {
    if (busy) return;
    setChoice("keep");
    setError(null);
    a.serverDialog.close();
  };
  const remove = async () => {
    setError(null);
    const withData = choice === "remove" && t.reachable ? services : [];
    try {
      for (const [i, s] of withData.entries()) {
        setStep(`Removing ${s.name} and its data (${i + 1} of ${withData.length})…`);
        await removeOne(api, t.id, s);
      }
      setStep(`Forgetting ${t.label}…`);
      await api.serverRemove(t.id);
      setStep(null);
      setChoice("keep");
      a.serverDialog.serverRemoved(t.label, withData.length);
    } catch (e) {
      setStep(null);
      setError(`${refusalText(errText(e))} ${t.label} was not removed.`);
    }
  };
  return (
    <AppDialog
      open
      onOpenChange={(o) => !o && close()}
      title={`Remove ${t.label}`}
      description={t.server ? `${t.server.user}@${t.server.host}${t.server.port === 22 ? "" : `:${t.server.port}`}` : undefined}
      footer={
        <div className="flex w-full flex-wrap items-center justify-end gap-2">
          <Button variant="ghost" onClick={close} disabled={busy}>
            Cancel
          </Button>
          <Button variant="destructive" onClick={() => void remove()} disabled={busy}>
            {busy ? "Removing…" : choice === "remove" && t.reachable && services.length ? "Remove services, data and server" : "Remove server"}
          </Button>
        </div>
      }
    >
      <RemoveServerBody label={t.label} reachable={t.reachable} services={services} choice={choice} onChoice={setChoice} step={step} error={error} onDismissError={() => setError(null)} />
    </AppDialog>
  );
}

/** The dialog's content (pure: tests render it). */
export function RemoveServerBody(p: { label: string; reachable: boolean; services: InstalledService[]; choice: RemoveChoice; onChoice(c: RemoveChoice): void; step: string | null; error: string | null; onDismissError(): void }) {
  const canRemoveData = p.reachable && p.services.length > 0;
  const choice = canRemoveData ? p.choice : "keep";
  const option = (value: RemoveChoice, title: string, hint: string, disabled = false) => (
    <label htmlFor={`remove-${value}`} className={cn("flex cursor-pointer items-start gap-2.5 rounded-lg border p-3 text-sm", choice === value ? (value === "remove" ? "border-danger/60 bg-danger/5" : "border-primary/60 bg-primary/5") : "bg-card", disabled && "cursor-default opacity-60")}>
      <input id={`remove-${value}`} type="radio" name="remove-server" className="mt-1 size-4 shrink-0" checked={choice === value} disabled={disabled || p.step !== null} onChange={() => p.onChoice(value)} />
      <span className="min-w-0">
        <span className="block font-medium">{title}</span>
        <span className="block text-xs text-muted-foreground">{hint}</span>
      </span>
    </label>
  );
  return (
    <div className="flex flex-col gap-3">
      <p className="text-sm">This PC forgets {p.label}: its connection, its pinned host key and this device's session there.</p>
      {p.error && <RefusalBanner text={p.error} onDismiss={p.onDismissError} />}
      <fieldset className="flex flex-col gap-2" aria-label="What happens to its services">
        {option("keep", "Keep its services and data", "Everything on the server keeps running. You can add the server again later.")}
        {option(
          "remove",
          "Remove its services and delete their data",
          !p.reachable ? `${p.label} cannot be reached, so its services cannot be removed from here.` : p.services.length === 0 ? "No services are installed there." : "Each service is removed first, with its volumes and data. This cannot be undone.",
          !canRemoveData,
        )}
      </fieldset>
      {choice === "remove" && (
        <section aria-label="Services to remove" className="flex flex-col gap-1 rounded-lg border border-danger/40 p-2">
          {p.services.map((s) => (
            <div key={s.id} className="flex items-center gap-2 px-1 py-1 text-sm">
              <Trash2 className="size-3.5 shrink-0 text-danger" />
              <span className="flex-1 truncate">
                {s.name} <span className="font-mono text-xs text-muted-foreground">{s.version}</span>
              </span>
              <span className="text-xs text-danger">and its data</span>
            </div>
          ))}
        </section>
      )}
      {choice === "keep" && (
        <p className="flex items-center gap-2 text-xs text-muted-foreground">
          <Server className="size-3.5 shrink-0" /> Its manager keeps this device in its device set until an admin revokes it.
        </p>
      )}
      {p.step && (
        <div className="flex flex-col gap-2 py-2" aria-live="polite">
          <ProgressLine value={null} />
          <span className="text-center text-sm text-muted-foreground">{p.step}</span>
        </div>
      )}
    </div>
  );
}
