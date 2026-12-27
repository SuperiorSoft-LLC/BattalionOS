// SPDX-License-Identifier: MPL-2.0
// PAIR-FIX-1: "Loading..." ends: after `OPEN_WAIT_MS` it says the desktop did not load and offers "Try again" (the page is read again).
import { useEffect, useState } from "react";
import { Button } from "../kit";
import { OPEN_WAIT_MS } from "./remoteReady";

export const DID_NOT_LOAD = "This desktop did not load. Check that BattalionOS is running and that you can reach it, then try again.";

export function DidNotLoad({ text = DID_NOT_LOAD }: { text?: string }) {
  return (
    <div className="absolute inset-0 z-10 grid place-items-center bg-background p-4 text-foreground" role="alert" data-did-not-load>
      <div className="flex max-w-md flex-col items-center gap-3 text-center text-sm">
        <p className="break-words">{text}</p>
        <Button onClick={() => globalThis.location.reload()} data-load-again>Try again</Button>
      </div>
    </div>
  );
}

export function LoadingCover({ waitMs = OPEN_WAIT_MS }: { waitMs?: number }) {
  const [late, setLate] = useState(waitMs <= 0);
  useEffect(() => {
    const t = setTimeout(() => setLate(true), waitMs);
    return () => clearTimeout(t);
  }, [waitMs]);
  if (late) return <DidNotLoad />;
  return <div className="absolute inset-0 z-10 grid place-items-center bg-background/80 text-sm text-muted-foreground" role="status" aria-busy="true">Loading…</div>;
}
