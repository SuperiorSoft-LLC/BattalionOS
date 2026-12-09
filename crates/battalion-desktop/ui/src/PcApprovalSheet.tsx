// SPDX-License-Identifier: MPL-2.0
// REMOTE-APPROVE-1 (phone): the approval sheet a "Approve install" notice from the paired PC opens. It shows the PC prompt's
// facts (app, maker, version, the permissions for a new app or only the change for an update) and Approve / Decline. The tap
// goes to the host, which signs the decision with this phone's own device key and sends it to the PC; nothing is signed here.
import { ShieldCheck } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { AppDialog, Button, Chip, RefusalBanner } from "../kit";
import { permissionLines } from "./personal";
import { permissionDiff, sentText, sheetTitle, type PcApproval, type PcApprovals } from "./remoteApprove";

export interface ApprovalApi {
  pcApprovals(): Promise<PcApprovals>;
  pcApprovalAnswer(pc: string, rid: string, approve: boolean): Promise<{ name: string; pcName: string }>;
}

/** `rid`: the request the tapped notice named (null: the first waiting one). Closes by itself when nothing waits. */
export function PcApprovalSheet({ api, rid, onClose, onDone }: { api: ApprovalApi; rid: string | null; onClose: () => void; onDone: (text: string) => void }) {
  const [req, setReq] = useState<PcApproval | null | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const load = useCallback(() => {
    api.pcApprovals().then(
      (a) => setReq(a.requests.find((r) => r.rid === rid) ?? (rid ? null : a.requests[0] ?? null)),
      (e) => (setReq(null), setError(String(e))),
    );
  }, [api, rid]);
  useEffect(load, [load]);
  useEffect(() => {
    if (req === null && !error) {
      onDone("That request was already answered, on your PC or another phone.");
      onClose();
    }
  }, [req, error]); // eslint-disable-line react-hooks/exhaustive-deps
  if (!req) return null;
  const click = (approve: boolean) => {
    setBusy(true);
    setError(null);
    api.pcApprovalAnswer(req.pc, req.rid, approve).then(
      (r) => (setBusy(false), onDone(sentText(approve, r.name, r.pcName)), onClose()),
      (e) => (setBusy(false), setError(String(e))),
    );
  };
  const { asks, removed } = permissionDiff(req);
  const perms = permissionLines({ permissions: asks });
  return (
    <AppDialog
      open
      // Closing is not an answer: the request keeps waiting on the PC.
      onOpenChange={(open) => !open && !busy && onClose()}
      title={sheetTitle(req)}
      description={`${req.pcName} asks: an app made by ${req.agent}`}
      footer={
        <div className="flex gap-2">
          <Button variant="ghost" disabled={busy} onClick={() => click(false)}>
            Decline
          </Button>
          <Button disabled={busy} onClick={() => click(true)} data-pc-approve>
            Approve
          </Button>
        </div>
      }
    >
      <div className="flex flex-col gap-3 text-sm" data-pc-approval={req.rid}>
        <div className="flex items-center gap-3">
          <div className="min-w-0">
            <div className="truncate font-semibold">{req.name}</div>
            <div className="truncate font-mono text-xs text-muted-foreground">
              {req.appId} · {req.version}
            </div>
          </div>
          <Chip tone="blue">{req.kind === "update" ? "Update" : "New"}</Chip>
        </div>
        <div className="flex flex-col gap-1 rounded-lg border bg-card p-3">
          <span className="flex items-center gap-2 font-medium">
            <ShieldCheck className="size-4" /> {req.kind === "update" ? "Change in permissions" : "Permissions it asks for"}
          </span>
          {perms.length === 0 && removed.length === 0 ? (
            <span className="text-muted-foreground">{req.kind === "update" ? "None: it asks for nothing new." : "None: it runs as a page with no extra access."}</span>
          ) : (
            <ul className="flex flex-col gap-1" aria-label="Permissions">
              {perms.map((p) => (
                <li key={p.name}>
                  {req.kind === "update" && <span className="text-warn">New: </span>}
                  <span className="font-mono text-xs">{p.name}</span> <span className="text-muted-foreground">· {p.text}</span>
                </li>
              ))}
              {removed.map((p) => (
                <li key={`-${p}`} className="text-muted-foreground">
                  No longer asks for <span className="font-mono text-xs">{p}</span>
                </li>
              ))}
            </ul>
          )}
        </div>
        {req.uses?.map((title, i) => <p key={i}>Uses: {title}</p>)}
        <p className="text-xs text-muted-foreground">Your answer is signed by this phone and checked by your PC before anything is installed.</p>
        {error && <RefusalBanner text={error} onDismiss={() => setError(null)} />}
      </div>
    </AppDialog>
  );
}
