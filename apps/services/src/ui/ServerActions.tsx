// SPDX-License-Identifier: Apache-2.0
// CM-UI4: the server page's own buttons, beside its summary: "Update manager…" (an admin, the server online) and
// "Remove server…" (always: an offline server can still be forgotten). Nothing for This PC.
import { ArrowUpCircle, Trash2 } from "lucide-react";
import { Button, cn } from "../../vendor/kit";
import type { Target } from "../types";
import type { Actions } from "../useServices";

/** Why "Update manager" is not offered right now, or null when it is. */
export function managerUpdateBlocker(t: Target): string | null {
  if (!t.reachable) return "The server cannot be reached.";
  if (t.server?.pairing !== "paired") return "This device is not paired with its manager.";
  if (t.server.role !== "admin") return "Only an admin can update the manager.";
  return null;
}

export function ServerActions({ t, a, compact, removeOnly }: { t: Target | undefined; a: Actions; compact?: boolean; removeOnly?: boolean }) {
  if (t?.kind !== "ssh") return null;
  const blocked = managerUpdateBlocker(t);
  return (
    <div role="group" aria-label="Server" className={cn("flex shrink-0 gap-2", compact && "w-full [&>*]:flex-1")}>
      {!removeOnly && (
        <Button size="sm" variant="outline" disabled={Boolean(blocked)} title={blocked ?? `Manager ${t.server?.managerVersion ?? "version unknown"}`} onClick={() => a.serverDialog.open("manager-update")}>
          <ArrowUpCircle /> Update manager…
        </Button>
      )}
      <Button size="sm" variant="outline" className="text-danger hover:text-danger" onClick={() => a.serverDialog.open("remove-server")}>
        <Trash2 /> Remove server…
      </Button>
    </div>
  );
}
