// SPDX-License-Identifier: MPL-2.0
// OS-GAP-NET-1: the Connections section of Settings: every origin the person allowed an app (`os_net_grants`), each with Revoke
// (`os_net_grant_revoke`; the app's next request there is refused).
import { useCallback, useEffect, useState } from "react";
import { Button, Chip } from "../kit";
import { grantLabel } from "./netOrigin";
import type { NetApi, NetGrant } from "./os";

export function NetGrantsSettings({ net }: { net: NetApi }) {
  const [list, setList] = useState<{ id: string; name: string; origins: NetGrant[] }[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const load = useCallback(() => void net.grants().then((l) => (setList(l), setError(null)), (e) => setError(String(e))), [net]);
  useEffect(load, [load]);
  const revoke = (id: string, origin: string) => void net.revoke(id, origin).then(load, (e) => setError(String(e)));
  if (!list) return <p className="text-sm text-muted-foreground" role="status">{error ?? "Reading…"}</p>;
  const rows = list.flatMap((a) => a.origins.map((g) => ({ app: a, g })));
  return (
    <div className="flex flex-col gap-2" aria-label="Connections" data-net-grants role="list">
      {rows.length === 0 ? (
        <p className="text-sm text-muted-foreground">No app may connect to a server you chose yet.</p>
      ) : (
        rows.map(({ app, g }) => (
          <div key={`${app.id} ${g.origin}`} role="listitem" className="flex items-center justify-between gap-2 text-sm" data-net-grant={`${app.id} ${g.origin}`}>
            <div className="flex min-w-0 flex-col">
              <span className="truncate font-medium">{app.name}</span>
              <span className="truncate font-mono text-xs text-muted-foreground">{g.origin}</span>
            </div>
            <div className="flex shrink-0 items-center gap-2">
              <Chip tone={g.localNet || g.insecure ? "amber" : "green"}>{grantLabel(g)}</Chip>
              <Button size="sm" variant="outline" onClick={() => revoke(app.id, g.origin)} data-net-revoke>
                Revoke
              </Button>
            </div>
          </div>
        ))
      )}
      {error && <p className="text-sm text-danger" role="alert">{error}</p>}
    </div>
  );
}
