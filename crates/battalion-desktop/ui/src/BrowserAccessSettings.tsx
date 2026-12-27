// SPDX-License-Identifier: MPL-2.0
// UNIFY-WEB-1: Settings > Browser access. The desktop serves the browser version of itself: open the address it shows from another
// browser, sign in, and use this same OS. Off by default; 127.0.0.1 only unless "Other devices on this network" is on. Sign-in is
// always required (login must be on). Reads and changes `os_browser_access_*` (right `os.settings`).
import { useCallback, useEffect, useState } from "react";
import { Button, Field, Input, Switch } from "../kit";
import type { BrowserAccessApi, BrowserAccessState } from "./os";

export function BrowserAccessSettings({ api }: { api: BrowserAccessApi }) {
  const [state, setState] = useState<BrowserAccessState | null>(null);
  const [port, setPort] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const take = useCallback((s: BrowserAccessState) => (setState(s), setPort(String(s.port)), setError(s.error)), []);
  useEffect(() => void api.get().then(take, (e) => setError(String(e?.message ?? e))), [api, take]);
  const change = (patch: { enabled?: boolean; port?: number; lan?: boolean }) => {
    setBusy(true);
    void api.set(patch).then(take, (e) => (setError(String(e?.message ?? e)), api.get().then((s) => (setState(s), setPort(String(s.port))), () => {})))
      .finally(() => setBusy(false));
  };
  if (!state) return <p className="text-sm text-muted-foreground" role="status">{error ?? "Reading…"}</p>;
  const portNumber = Number(port);
  const portOk = Number.isInteger(portNumber) && portNumber > 0 && portNumber <= 65535;
  return (
    <div className="flex flex-col gap-3" data-browser-access>
      <label className="flex items-center justify-between gap-2 text-sm">
        <span>Open this BattalionOS from a browser (sign-in required)</span>
        <Switch checked={state.enabled} disabled={busy || (!state.enabled && !state.loginOn)} aria-label="Browser access" onCheckedChange={(on) => change({ enabled: on })} />
      </label>
      {!state.loginOn && <p className="text-sm text-muted-foreground" data-browser-access-login>Turn login on and give yourself a password (Users) first: a browser always signs in.</p>}
      <label className="flex items-center justify-between gap-2 text-sm">
        <span>Other devices on this network can open it (plain HTTP: use only on a network you trust)</span>
        <Switch checked={state.lan} disabled={busy} aria-label="Allow other devices on this network" onCheckedChange={(lan) => change({ lan })} />
      </label>
      <Field id="browser-access-port" label="Port" hint={`Default ${state.defaultPort}.`}>
        <div className="flex items-center gap-2">
          <Input id="browser-access-port" inputMode="numeric" className="w-28" value={port} aria-label="Port" onChange={(e) => setPort(e.target.value)} onKeyDown={(e) => e.key === "Enter" && portOk && change({ port: portNumber })} />
          <Button size="sm" variant="outline" disabled={busy || !portOk || portNumber === state.port} onClick={() => change({ port: portNumber })}>Use port</Button>
        </div>
      </Field>
      {state.running && (
        <div className="flex flex-col gap-1" data-browser-access-urls>
          <span className="text-sm">Open in a browser:</span>
          {state.urls.map((u) => <code key={u} className="text-sm break-all select-all">{u}</code>)}
          {!state.webShell && <p className="text-xs text-muted-foreground">This install carries no browser shell (the "web" folder beside the program), so the address answers sign-in and the /v1 API only.</p>}
        </div>
      )}
      {state.enabled && !state.running && !error && <p className="text-sm text-muted-foreground" role="status">Not serving.</p>}
      {error && <p className="text-sm text-danger" role="alert">{error}</p>}
    </div>
  );
}
