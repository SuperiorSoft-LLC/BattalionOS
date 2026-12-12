// SPDX-License-Identifier: MPL-2.0
// COLL-SYNC-7 (phone): "<App> wants your PC's <title>. Sync <title> with <PC name>?" Allow / Not now. Not now is remembered; Settings >
// Sync turns it on later. The same AppDialog as every prompt.
import { RefreshCw } from "lucide-react";
import { useState } from "react";
import { AppDialog, Button, RefusalBanner } from "../kit";
import type { SyncApi, SyncSheetEntry } from "./sync";

export function SyncConsentSheet({ api, entry, done }: { api: SyncApi; entry: SyncSheetEntry; done: (sent: boolean) => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const click = (allow: boolean) => {
    setBusy(true);
    api.consent(entry.pc, entry.slug, entry.appId, allow).then(
      () => done(allow),
      (e) => {
        setBusy(false);
        setError(e instanceof Error ? e.message : String(e));
      },
    );
  };
  return (
    <AppDialog open onOpenChange={(o) => !o && !busy && click(false)} title={`Sync ${entry.title}?`} description="Your PC and this phone"
      footer={<div className="flex gap-2"><Button variant="ghost" disabled={busy} onClick={() => click(false)}>Not now</Button><Button disabled={busy} onClick={() => click(true)} data-sync-allow>Allow</Button></div>}>
      <div className="flex flex-col gap-3 text-sm" data-sync-sheet={entry.slug}>
        <p className="flex items-center gap-2"><RefreshCw className="size-4 shrink-0" /> {entry.text}</p>
        <p className="text-xs text-muted-foreground">Your PC asks you to allow it too. Turn it off any time in Settings; both copies stay.</p>
        {error && <RefusalBanner text={`Not sent: ${error}`} onDismiss={() => setError(null)} />}
      </div>
    </AppDialog>
  );
}
