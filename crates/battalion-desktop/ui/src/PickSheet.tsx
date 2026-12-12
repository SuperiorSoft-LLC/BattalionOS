// SPDX-License-Identifier: MPL-2.0
// COLL-SYNC-7: the pick sheet. Both versions of a record that changed on both devices, side by side, labels from collection.json,
// changed fields marked, and the four choices of DESIGN 3.4. Generic: it knows no app. The same AppDialog as every sheet.
import { useCallback, useEffect, useState } from "react";
import { RefreshCw } from "lucide-react";
import { AppDialog, Button, Chip, EmptyState, RefusalBanner } from "../kit";
import { fieldRows, needPickText, PICK_CHOICES, pickCall, recordName, type FieldSide, type Pick, type SyncApi, type SyncConflict } from "./sync";

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));

export function PickSheet({ api, peer, slug, title, onClose, onChanged }: { api: SyncApi; peer: string; slug: string; title: string; onClose: () => void; onChanged?: () => void }) {
  const [items, setItems] = useState<SyncConflict[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [perField, setPerField] = useState<string | null>(null);
  const [chosen, setChosen] = useState<Record<string, FieldSide>>({});

  const load = useCallback(() => api.conflicts(peer, slug).then(setItems, (e) => setError(errText(e))), [api, peer, slug]);
  useEffect(() => void load(), [load]);

  const cur = items?.[0];
  const rows = cur ? fieldRows(cur) : [];
  const choose = (pick: Pick) => {
    if (!cur) return;
    if (pick === "fields" && perField !== cur.id) return setPerField(cur.id);
    setBusy(true);
    const [p, s, id, pk, f] = pickCall(cur, peer, slug, pick, chosen);
    api.resolve(p, s, id, pk, f).then(
      () => {
        setBusy(false);
        setError(null);
        setPerField(null);
        setChosen({});
        onChanged?.();
        void load();
      },
      (e) => {
        setBusy(false);
        setError(errText(e));
      },
    );
  };

  return (
    <AppDialog open onOpenChange={(o) => !o && !busy && onClose()} wide title={items ? needPickText(items.length) : `${title}`} description={`${title}: changed on both devices`} footer={<Button variant="ghost" onClick={onClose}>Close</Button>}>
      <div className="flex flex-col gap-3" data-pick-sheet={slug}>
        {error && <RefusalBanner text={`Not saved: ${error}`} onDismiss={() => setError(null)} />}
        {items && !cur && <EmptyState icon={<RefreshCw className="size-5" />} title="Nothing needs a pick" />}
        {cur && (
          <>
            <p className="font-medium" data-pick-record={cur.id}>{recordName(cur.mine ?? cur.theirs, cur.id)}</p>
            <div className="overflow-x-auto rounded-lg border">
              <table className="w-full min-w-[20rem] text-sm">
                <thead>
                  <tr className="text-left text-xs text-muted-foreground">
                    <th className="p-2">Field</th>
                    <th className="p-2">This device</th>
                    <th className="p-2">The other</th>
                  </tr>
                </thead>
                <tbody>
                  {rows.map((r) => (
                    <tr key={r.key} className={r.changed ? "bg-raised" : ""} data-field={r.key} data-changed={r.changed}>
                      <th className="p-2 text-left font-normal">
                        {r.label} {r.changed && <Chip tone="amber">changed</Chip>}
                      </th>
                      {(["this", "other"] as const).map((side) => (
                        <td key={side} className="p-2 break-words">
                          {perField === cur.id && r.changed ? (
                            <label className="flex items-start gap-2">
                              <input type="radio" name={`f-${r.key}`} checked={(chosen[r.key] ?? "this") === side} onChange={() => setChosen({ ...chosen, [r.key]: side })} aria-label={`${r.label}: keep ${side === "this" ? "this device's" : "the other's"}`} />
                              <span>{side === "this" ? r.mine : r.theirs}</span>
                            </label>
                          ) : (
                            <span>{side === "this" ? r.mine : r.theirs}</span>
                          )}
                        </td>
                      ))}
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
            <div className="flex flex-wrap gap-2">
              {PICK_CHOICES.map((c) => (
                <Button key={c.pick} size="sm" variant={c.pick === "fields" && perField === cur.id ? "default" : "outline"} disabled={busy} title={c.hint} data-pick={c.pick} onClick={() => choose(c.pick)}>
                  {c.pick === "fields" && perField === cur.id ? "Keep these picks" : c.label}
                </Button>
              ))}
            </div>
          </>
        )}
      </div>
    </AppDialog>
  );
}
