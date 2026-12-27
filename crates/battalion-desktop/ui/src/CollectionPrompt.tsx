// SPDX-License-Identifier: MPL-2.0
// COLL-SYNC-4: a paired phone asks to sync one of this PC's app collections. The prompt reads "<device> wants to sync your <title>
// (N records)"; nothing is served until Allow is clicked (here, or with a signed answer on a phone whose "Approve installs from this
// phone" is on: first answer wins). Closing it is not an answer. The same AppDialog as the personal app prompt.
import { RefreshCw } from "lucide-react";
import { useState } from "react";
import { AppDialog, Button, RefusalBanner } from "../kit";
import type { CollectionRequest } from "./os";

/** The line under the prompt: what Allow does, and what it never does. */
export const COLLECTION_SCOPE_LINE = "Only the records of this collection travel, never other files. Turn it off any time in Settings; both copies stay.";

export function CollectionPrompt({ req, answer, later }: { req: CollectionRequest; answer: (allow: boolean) => Promise<void>; later: () => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const click = (allow: boolean) => {
    setBusy(true);
    setError(null);
    answer(allow).then(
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
      onOpenChange={(open) => !open && !busy && later()}
      title={`Sync ${req.title}?`}
      description="A paired phone asks for this PC's app data"
      footer={
        <div className="flex gap-2">
          <Button variant="ghost" disabled={busy} onClick={() => click(false)}>
            Decline
          </Button>
          <Button disabled={busy} onClick={() => click(true)} data-collection-allow>
            Allow
          </Button>
        </div>
      }
    >
      <div className="flex flex-col gap-3 text-sm" data-collection-prompt={req.rid}>
        <p className="flex items-center gap-2">
          <RefreshCw className="size-4 shrink-0" /> {req.prompt}.
        </p>
        <p className="text-xs text-muted-foreground">{COLLECTION_SCOPE_LINE}</p>
        {error && <RefusalBanner text={`Not answered: ${error}`} onDismiss={() => setError(null)} />}
      </div>
    </AppDialog>
  );
}
