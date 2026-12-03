// SPDX-License-Identifier: MPL-2.0
// CAL-AGENT-1: an agent asks an app to change something (a write action). The prompt names the app, the agent, the app's title for
// the action and every argument exactly; nothing runs until Allow. Many items in one request are one prompt. Same dialog as the
// personal app prompt (PersonalPrompt.tsx). CM-UI2: when the app declares a `preview` for the action, the prompt shows the plan the
// app answered (PlanPreview.tsx); Allow waits for it, and a plan the app refuses offers only Decline. The phone sibling is
// ActionPrompt.phone.tsx; both share the body and the answer logic below.
import { Bot, TriangleAlert } from "lucide-react";
import { useState } from "react";
import { AppDialog, Button, Chip, RefusalBanner } from "../kit";
import { actionLine, actionTitle, allowDestructive, allowLabel, allowOffered, allowReady, argRows, itemCount, planOf, planState } from "./actions";
import { AppIcon } from "./AppIcon";
import type { ActionOffer } from "./os";
import { PlanLoading, PlanPreview } from "./PlanPreview";

export type ActionPromptProps = { offer: ActionOffer; answer: (approve: boolean) => Promise<void>; later: () => void };

/** The click on Allow / Decline: busy while the OS answers, and the error when it refuses. */
export function useActionAnswer(answer: (approve: boolean) => Promise<void>) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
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
  return { busy, error, click, clearError: () => setError(null) };
}

/** The exact arguments, each list item on its own row. */
export function ArgList({ args }: { args: unknown }) {
  const rows = argRows(args);
  return (
    <div className="flex max-h-72 flex-col gap-2 overflow-auto rounded-lg border bg-card p-3" aria-label="Arguments" data-action-args>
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
  );
}

/** What the person decides on: the app, the agent, then the plan (when the app answers one) or the arguments. */
export function ActionPromptBody({ offer, error, clearError }: { offer: ActionOffer; error: string | null; clearError: () => void }) {
  const n = itemCount(offer.args);
  const state = planState(offer);
  const plan = planOf(offer.preview);
  return (
    <div className="flex flex-col gap-3 text-sm" data-action-prompt={offer.rid} data-plan-state={state}>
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
      {state === "loading" && <PlanLoading app={offer.name} />}
      {state === "failed" && (
        <div role="status" className="flex gap-2 rounded-lg border border-warn/50 bg-warn/10 p-3 text-warn [&_svg]:mt-0.5 [&_svg]:size-4 [&_svg]:shrink-0" data-plan-failed>
          <TriangleAlert />
          <span>
            {offer.name} could not work out the plan: {offer.previewError}. Decide on the arguments below.
          </span>
        </div>
      )}
      {plan && (state === "ready" || state === "refused") ? (
        <>
          <PlanPreview plan={plan} />
          <details className="group">
            <summary className="cursor-pointer text-xs text-muted-foreground select-none">The exact arguments</summary>
            <div className="mt-2">
              <ArgList args={offer.args} />
            </div>
          </details>
        </>
      ) : (
        <ArgList args={offer.args} />
      )}
      {error && <RefusalBanner text={`Not done: ${error}`} onDismiss={clearError} />}
    </div>
  );
}

/** Decline, and Allow when it is offered: not for a refused plan; disabled while the plan is coming; red when data is lost. */
export function ActionButtons({ offer, busy, click, className }: { offer: ActionOffer; busy: boolean; click: (approve: boolean) => void; className?: string }) {
  const loading = planState(offer) === "loading";
  return (
    <div className={className ?? "flex gap-2"}>
      <Button variant="ghost" disabled={busy} onClick={() => click(false)} data-action-decline>
        Decline
      </Button>
      {allowOffered(offer) && (
        <Button variant={allowDestructive(offer) ? "destructive" : "default"} disabled={busy || !allowReady(offer)} onClick={() => click(true)} data-action-allow>
          {loading ? "Waiting for the plan…" : allowLabel(offer)}
        </Button>
      )}
    </div>
  );
}

export function ActionPrompt({ offer, answer, later }: ActionPromptProps) {
  const { busy, error, click, clearError } = useActionAnswer(answer);
  return (
    <AppDialog
      open
      // Closing the dialog is not an answer: it is hidden for now and the request stays waiting.
      onOpenChange={(open) => !open && !busy && later()}
      title={actionTitle(offer)}
      description="An agent asks an app to change something"
      footer={<ActionButtons offer={offer} busy={busy} click={click} />}
    >
      <ActionPromptBody offer={offer} error={error} clearError={clearError} />
    </AppDialog>
  );
}
