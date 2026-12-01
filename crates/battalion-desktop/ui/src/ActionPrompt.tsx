// SPDX-License-Identifier: MPL-2.0
// CAL-AGENT-1: an agent asks an app to change something (a write action). The prompt names the app, the agent, the app's title for
// the action and every argument exactly; nothing runs until Allow. Many items in one request are one prompt. Same dialog as the
// personal app prompt (PersonalPrompt.tsx).
import { Bot } from "lucide-react";
import { useState } from "react";
import { AppDialog, Button, Chip, RefusalBanner } from "../kit";
import { actionLine, actionTitle, allowLabel, argRows, itemCount } from "./actions";
import { AppIcon } from "./AppIcon";
import type { ActionOffer } from "./os";

export function ActionPrompt({ offer, answer, later }: { offer: ActionOffer; answer: (approve: boolean) => Promise<void>; later: () => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const rows = argRows(offer.args);
  const n = itemCount(offer.args);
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
      // Closing the dialog is not an answer: it is hidden for now and the request stays waiting.
      onOpenChange={(open) => !open && !busy && later()}
      title={actionTitle(offer)}
      description="An agent asks an app to change something"
      footer={
        <div className="flex gap-2">
          <Button variant="ghost" disabled={busy} onClick={() => click(false)} data-action-decline>
            Decline
          </Button>
          <Button disabled={busy} onClick={() => click(true)} data-action-allow>
            {allowLabel(offer)}
          </Button>
        </div>
      }
    >
      <div className="flex flex-col gap-3 text-sm" data-action-prompt={offer.rid}>
        <div className="flex items-center gap-3">
          <span className="grid size-12 shrink-0 place-items-center rounded-xl border bg-card text-muted-foreground">
            <AppIcon icon={offer.icon ?? null} />
          </span>
          <div className="min-w-0">
            <div className="truncate font-semibold">{offer.name}</div>
            <div className="truncate font-mono text-xs text-muted-foreground">
              {offer.id} · {offer.action}
            </div>
          </div>
          {n > 1 && <Chip tone="blue">{n} items</Chip>}
        </div>
        <p className="flex items-center gap-2">
          <Bot className="size-4 shrink-0" /> {actionLine(offer)}
        </p>
        <div className="flex max-h-72 flex-col gap-2 overflow-auto rounded-lg border bg-card p-3" aria-label="What will change">
          {rows.length === 0 ? (
            <span className="text-muted-foreground">No details.</span>
          ) : (
            rows.map((r, i) => (
              <div key={i} className="flex flex-col gap-0.5 border-b pb-2 last:border-b-0 last:pb-0">
                {r.label && <span className="font-mono text-xs text-muted-foreground">{r.label}</span>}
                {r.fields.map(([k, v]) => (
                  <span key={k} className="break-words">
                    <span className="font-mono text-xs text-muted-foreground">{k}</span> {v}
                  </span>
                ))}
              </div>
            ))
          )}
        </div>
        {error && <RefusalBanner text={`Not done: ${error}`} onDismiss={() => setError(null)} />}
      </div>
    </AppDialog>
  );
}
