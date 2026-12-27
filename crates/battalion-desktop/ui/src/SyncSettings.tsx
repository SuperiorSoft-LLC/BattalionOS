// SPDX-License-Identifier: MPL-2.0
// COLL-SYNC-7: Settings > Sync, desktop and phone. Per paired device and collection: on/off, last sync, "needs a pick" (opens the
// pick sheet), deleted records with Restore, Sync now. The PC also shows "Sync app data with my phone". Every value comes from the host.
import { RefreshCw } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { Button, EmptyState, Field, Switch } from "../kit";
import { PickSheet } from "./PickSheet";
import { consentOn, linkLine, linkOn, needPickText, pcConsentText, recordName, seenText, SHARE_HINT, SHARE_LABEL, type SyncApi, type SyncDeleted, type SyncLink, type SyncStatus } from "./sync";

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));

function Deleted({ api, slug, refresh }: { api: SyncApi; slug: string; refresh: () => void }) {
  const [items, setItems] = useState<SyncDeleted[] | null>(null);
  const load = useCallback(() => api.deleted(slug).then(setItems, () => setItems([])), [api, slug]);
  useEffect(() => void load(), [load]);
  if (!items?.length) return null;
  return (
    <div className="mt-2 flex flex-col gap-1" aria-label={`Deleted records of ${slug}`}>
      <span className="text-xs text-muted-foreground">Deleted records</span>
      {items.map((d) => (
        <div key={d.id} className="flex items-center justify-between gap-2 text-sm" data-deleted={d.id}>
          <span className="truncate">{recordName(d.values, d.id)}</span>
          <Button size="sm" variant="outline" onClick={() => void api.restore(slug, d.id).then(() => (load(), refresh()))}>Restore</Button>
        </div>
      ))}
    </div>
  );
}

export function SyncSettings({ api }: { api: SyncApi }) {
  const [status, setStatus] = useState<SyncStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pick, setPick] = useState<{ peer: string; slug: string; title: string } | null>(null);
  const refresh = useCallback(() => api.status().then((s) => (setStatus(s), setError(null)), (e) => setError(errText(e))), [api]);
  useEffect(() => void refresh(), [refresh]);
  const run = (p: Promise<unknown>) => p.then(() => refresh(), (e) => setError(errText(e)));

  if (!status) return <p className="text-sm text-muted-foreground" role="status">{error ?? "Reading…"}</p>;
  const now = Date.now();
  const empty = !status.phone.length && !status.pc.consents.length;
  const line = (l: SyncLink) => linkLine(l, now);
  return (
    <div className="flex flex-col gap-3" aria-label="Sync">
      <Field id="sync-share" label={SHARE_LABEL} hint={SHARE_HINT}>
        <Switch id="sync-share" checked={status.pc.share} onCheckedChange={(on) => void run(api.setShare(on))} aria-label={SHARE_LABEL} />
      </Field>
      {error && <p className="text-sm text-danger" role="alert">{error}</p>}
      {empty && <EmptyState icon={<RefreshCw className="size-5" />} title="Nothing to sync yet" hint="An app that keeps its data in a collection asks here once you pair a phone or a PC." />}
      {status.phone.map((l) => (
        <div key={`${l.pc}/${l.slug}`} className="rounded-lg border bg-card p-3" data-sync-link={`${l.pc}/${l.slug}`}>
          <div className="flex items-center gap-2">
            <div className="min-w-0 flex-1">
              <div className="truncate font-medium">{l.title} <span className="text-xs text-muted-foreground">with {l.pcName}</span></div>
              <div className="text-xs text-muted-foreground" role="status">{line(l)}</div>
            </div>
            <Button size="sm" variant="outline" disabled={!linkOn(l)} onClick={() => void run(api.now(l.slug))}><RefreshCw className="size-3" /> Sync now</Button>
            <Switch checked={linkOn(l)} disabled={l.pcSpeaks === false} aria-label={`Sync ${l.title} with ${l.pcName}`} onCheckedChange={(on) => void run(api.set("phone", l.pc, l.slug, on, l.appId))} />
          </div>
          {l.conflicts > 0 && <Button size="sm" variant="link" onClick={() => setPick({ peer: l.pc, slug: l.slug, title: l.title })}>{needPickText(l.conflicts)}</Button>}
          <Deleted api={api} slug={l.slug} refresh={refresh} />
        </div>
      ))}
      {(status.migrationPicks ?? []).map((m) => (
        <div key={`migration/${m.slug}`} className="rounded-lg border bg-card p-3" data-sync-migration={m.slug}>
          <div className="truncate font-medium">{m.title} <span className="text-xs text-muted-foreground">moved from this device</span></div>
          <Button size="sm" variant="link" onClick={() => setPick({ peer: m.peer, slug: m.slug, title: m.title })}>{needPickText(m.conflicts)}</Button>
        </div>
      ))}
      {status.pc.consents.map((c) => (
        <div key={`${c.deviceId}/${c.slug}`} className="rounded-lg border bg-card p-3" data-sync-device={`${c.deviceId}/${c.slug}`}>
          <div className="flex items-center gap-2">
            <div className="min-w-0 flex-1">
              <div className="truncate font-medium">{c.title} <span className="text-xs text-muted-foreground">with {c.deviceName}</span></div>
              <div className="text-xs text-muted-foreground" role="status">{c.state === "pending" ? pcConsentText(c.deviceName, c.title, c.records) : c.state === "granted" ? `${c.records} records` : "Off. Both copies stay"}</div>
            </div>
            <Switch checked={consentOn(c)} disabled={c.state === "pending"} aria-label={`Sync ${c.title} with ${c.deviceName}`} onCheckedChange={(on) => void run(api.set("pc", c.deviceId, c.slug, on))} />
          </div>
          <Deleted api={api} slug={c.slug} refresh={refresh} />
        </div>
      ))}
      {status.enabled !== false && !!status.connections?.length && (
        <div className="rounded-lg border bg-card p-3" aria-label="Connections">
          <div className="font-medium">Connections</div>
          {status.connections.map((c) => (
            <div key={c.id} className="text-xs text-muted-foreground" data-sync-connection={c.id}>
              {c.name} · {c.client ?? "version unknown"} · {seenText(c.lastSeen, now)}{c.doing ? ` · ${c.doing}` : ""}
            </div>
          ))}
        </div>
      )}
      {status.enabled !== false && !!status.log?.length && (
        <div className="rounded-lg border bg-card p-3" aria-label="Sync activity">
          <div className="font-medium">Sync activity</div>
          <div className="max-h-48 overflow-auto font-mono text-xs text-muted-foreground">
            {[...status.log].reverse().map((l, i) => (
              <div key={i} data-sync-log={l.kind}>{new Date(l.at).toLocaleTimeString()} · {l.device} · {l.slug || "-"} · {l.kind} · {l.detail}</div>
            ))}
          </div>
        </div>
      )}
      {pick && <PickSheet api={api} {...pick} onClose={() => setPick(null)} onChanged={refresh} />}
    </div>
  );
}
