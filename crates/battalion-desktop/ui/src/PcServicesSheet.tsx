// SPDX-License-Identifier: MPL-2.0
// CM-B8 (phone): the plan sheet a "Approve on <server>" notice from the paired PC opens, following the PcApprovalSheet pattern.
// It shows the plan the PC's Services app made (what changes, on which server, the plan's fingerprint) and Approve / Decline.
// The tap goes to the host, which re-hashes the plan, signs it with this phone's own device key and sends it to the PC; the
// PC relays it to the server's manager, which checks the signature again. Nothing is signed here.
import { Server } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { AppDialog, Button, Chip, RefusalBanner } from "../kit";
import { opText, planFingerprint, servicesSentText, servicesTitle, type PcServices, type PcServicesRequest } from "./remoteServices";

export interface ServicesApi {
  pcServices(): Promise<PcServices>;
  pcServicesAnswer(pc: string, rid: string, approve: boolean): Promise<unknown>;
}

/** `rid`: the request the tapped notice named (null: the first waiting one). Closes by itself when nothing waits. */
export function PcServicesSheet({ api, rid, onClose, onDone }: { api: ServicesApi; rid: string | null; onClose: () => void; onDone: (text: string) => void }) {
  const [req, setReq] = useState<PcServicesRequest | null | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const load = useCallback(() => {
    api.pcServices().then(
      (a) => setReq(a.requests.find((r) => r.rid === rid) ?? (rid ? null : a.requests[0] ?? null)),
      (e) => (setReq(null), setError(String(e))),
    );
  }, [api, rid]);
  useEffect(load, [load]);
  useEffect(() => {
    if (req === null && !error) {
      onDone("That change was already answered, on your PC or another phone.");
      onClose();
    }
  }, [req, error]); // eslint-disable-line react-hooks/exhaustive-deps
  if (!req) return null;
  const click = (approve: boolean) => {
    setBusy(true);
    setError(null);
    api.pcServicesAnswer(req.pc, req.rid, approve).then(
      () => (setBusy(false), onDone(servicesSentText(approve, req)), onClose()),
      (e) => (setBusy(false), setError(String(e))),
    );
  };
  return (
    <AppDialog
      open
      // Closing is not an answer: the change keeps waiting on the PC.
      onOpenChange={(open) => !open && !busy && onClose()}
      title={servicesTitle(req)}
      description={`${req.pcName} asks you to approve a change on ${req.targetName}`}
      footer={
        <div className="flex gap-2">
          <Button variant="ghost" disabled={busy} onClick={() => click(false)}>
            Decline
          </Button>
          <Button disabled={busy} onClick={() => click(true)} data-pc-services-approve>
            Approve
          </Button>
        </div>
      }
    >
      <div className="flex flex-col gap-3 text-sm" data-pc-services={req.rid}>
        <div className="flex items-center gap-3">
          <Server className="size-5 shrink-0" />
          <div className="min-w-0">
            <div className="truncate font-semibold">
              {opText(req.op)} {req.subject}
            </div>
            <div className="truncate font-mono text-xs text-muted-foreground">{req.targetName}</div>
          </div>
          <Chip tone="blue">{req.role === "admin" ? "Admin" : "Member"}</Chip>
        </div>
        {req.lines.length > 0 && (
          <ul className="flex flex-col gap-1 rounded-lg border bg-card p-3" aria-label="Plan">
            {req.lines.map((l, i) => (
              <li key={i}>{l}</li>
            ))}
          </ul>
        )}
        <p className="text-xs text-muted-foreground">
          Plan <span className="font-mono">{planFingerprint(req.planSha256)}</span>. Your approval is signed by this phone; the server checks the signature and that the plan is unchanged before it acts.
        </p>
        {error && <RefusalBanner text={error} onDismiss={() => setError(null)} />}
      </div>
    </AppDialog>
  );
}
