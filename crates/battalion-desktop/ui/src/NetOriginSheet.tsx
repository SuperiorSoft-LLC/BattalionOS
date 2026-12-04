// SPDX-License-Identifier: MPL-2.0
// OS-GAP-NET-1: the OS's own prompt when an app asks to connect to a server the person typed (`net.request_origin`). It names the
// app (from the OS's record, never the app's words), the origin, the app's reason, and a warning for a local or unencrypted
// address that must be accepted before Allow works. Closing the sheet is "Don't allow".
import { Globe, TriangleAlert } from "lucide-react";
import { useState } from "react";
import { AppDialog, Button, Switch } from "../kit";
import { allowReady, originTitle, originWarnings } from "./netOrigin";
import type { NetOriginRequest } from "./os";

export function NetOriginSheet({ req, answer }: { req: NetOriginRequest; answer: (rid: string, allow: boolean) => Promise<void> }) {
  const [accepted, setAccepted] = useState(false);
  const [busy, setBusy] = useState(false);
  const warnings = originWarnings(req);
  const click = (allow: boolean) => {
    setBusy(true);
    void answer(req.rid, allow).finally(() => setBusy(false));
  };
  return (
    <AppDialog
      open
      onOpenChange={(open) => !open && !busy && click(false)}
      title={originTitle(req)}
      description="An app asks to reach a server through BattalionOS"
      footer={
        <div className="flex gap-2">
          <Button variant="ghost" disabled={busy} onClick={() => click(false)} data-net-deny>
            Don't allow
          </Button>
          <Button disabled={busy || !allowReady(req, accepted)} onClick={() => click(true)} data-net-allow>
            Allow
          </Button>
        </div>
      }
    >
      <div className="flex flex-col gap-3 text-sm" data-net-origin-prompt={req.rid}>
        <p className="flex items-center gap-2">
          <Globe className="size-4 shrink-0" />
          <span>
            <span className="font-semibold">{req.name}</span> wants to connect to
          </span>
        </p>
        <p className="rounded-lg border bg-card p-3 font-mono break-all" data-net-origin>
          {req.origin}
        </p>
        {req.reason && <p className="text-muted-foreground">“{req.reason}”</p>}
        <p className="text-muted-foreground">
          The app can then send requests to this server and read its answers. You can revoke this in Settings, Connections.
        </p>
        {warnings.map((w) => (
          <div key={w} role="status" className="flex gap-2 rounded-lg border border-warn/50 bg-warn/10 p-3 text-warn [&_svg]:mt-0.5 [&_svg]:size-4 [&_svg]:shrink-0">
            <TriangleAlert />
            <span>{w}</span>
          </div>
        ))}
        {warnings.length > 0 && (
          <label className="flex items-center gap-2">
            <Switch checked={accepted} onCheckedChange={setAccepted} aria-label="I understand, allow this address" data-net-accept />
            <span>I understand, allow this address</span>
          </label>
        )}
      </div>
    </AppDialog>
  );
}
