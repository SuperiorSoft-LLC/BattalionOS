// SPDX-License-Identifier: MPL-2.0
// PERSONAL-APPS-1: an agent built an app for this person. The prompt names it, the agent and the permissions the manifest asks for;
// nothing installs until Install is clicked. One prompt at a time; the next waiting one follows.
import { ShieldCheck } from "lucide-react";
import { useState } from "react";
import { AppDialog, Button, Chip, RefusalBanner } from "../kit";
import { AppIcon } from "./AppIcon";
import type { PersonalOffer } from "./os";
import { exportLines, installLabel, otherAgentNote, permissionLines, PRIVATE_LINE, promptLine, promptTitle } from "./personal";

export function PersonalPrompt({ offer, answer, later }: { offer: PersonalOffer; answer: (approve: boolean) => Promise<void>; later: () => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const perms = permissionLines(offer);
  const exportsList = exportLines(offer);
  const other = otherAgentNote(offer);
  const click = (approve: boolean) => {
    setBusy(true);
    setError(null);
    answer(approve).then(
      () => setBusy(false),
      (e) => {
        setBusy(false);
        setError(String(e));
      },
    );
  };
  return (
    <AppDialog
      open
      // Closing the dialog is not an answer: it is hidden for now and the request stays waiting (the agent is told it waits).
      onOpenChange={(open) => !open && !busy && later()}
      title={promptTitle(offer)}
      description="A personal app, made by an agent for you"
      footer={
        <div className="flex gap-2">
          <Button variant="ghost" disabled={busy} onClick={() => click(false)}>
            Decline
          </Button>
          <Button disabled={busy} onClick={() => click(true)} data-personal-install>
            {installLabel(offer)}
          </Button>
        </div>
      }
    >
      <div className="flex flex-col gap-3 text-sm" data-personal-prompt={offer.rid}>
        <div className="flex items-center gap-3">
          <span className="grid size-12 shrink-0 place-items-center rounded-xl border bg-card text-muted-foreground">
            <AppIcon icon={offer.icon ?? null} />
          </span>
          <div className="min-w-0">
            <div className="truncate font-semibold">{offer.name}</div>
            <div className="truncate font-mono text-xs text-muted-foreground">
              {offer.id} · {offer.version}
            </div>
          </div>
          <Chip tone="blue">{offer.kind === "update" ? "Update" : "New"}</Chip>
        </div>
        <p>{promptLine(offer)}</p>
        {offer.summary && <p className="text-muted-foreground">{offer.summary}</p>}
        {other && <p className="text-warn">{other}</p>}
        <div className="flex flex-col gap-1 rounded-lg border bg-card p-3">
          <span className="flex items-center gap-2 font-medium">
            <ShieldCheck className="size-4" /> Permissions it asks for
          </span>
          {perms.length === 0 ? (
            <span className="text-muted-foreground">None: it runs as a page with no extra access.</span>
          ) : (
            <ul className="flex flex-col gap-1" aria-label="Permissions">
              {perms.map((p) => (
                <li key={p.name}>
                  <span className="font-mono text-xs">{p.name}</span> <span className="text-muted-foreground">· {p.text}</span>
                </li>
              ))}
            </ul>
          )}
          <span className="text-xs text-muted-foreground">The OS enforces these exactly as for apps from the Armory catalog.</span>
        </div>
        {offer.uses?.map((title, i) => <p key={i}>Uses: {title}</p>)}
        {exportsList.length > 0 && (
          <div className="flex flex-col gap-1 rounded-lg border bg-card p-3">
            <span className="font-medium">Variables it gives every terminal and program</span>
            <ul className="flex flex-col gap-1" aria-label="Exported variables">
              {exportsList.map((x) => (
                <li key={x.name}>
                  <span className="font-mono text-xs">{x.name}</span> <span className="text-muted-foreground">· {x.text}</span>
                </li>
              ))}
            </ul>
          </div>
        )}
        <p className="text-xs text-muted-foreground">{PRIVATE_LINE}</p>
        {error && <RefusalBanner text={`Not installed: ${error}`} onDismiss={() => setError(null)} />}
      </div>
    </AppDialog>
  );
}
