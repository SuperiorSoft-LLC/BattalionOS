// SPDX-License-Identifier: MPL-2.0
// REMOTE-APPROVE-1 (phone): the approval sheet a "Approve install" notice from the paired PC opens. It shows the PC prompt's
// facts (app, maker, version, the permissions for a new app or only the change for an update) and Approve / Decline. The tap
// goes to the host, which signs the decision with this phone's own device key and sends it to the PC; nothing is signed here.
// OS-APPROVE-REMOTE-1: every kind of PC approval, not only installs: an agent's app action (the same body as the PC's own
// ActionPrompt: app, agent, title, the exact arguments, the app's plan), a capability grant (the same facts as the PC's
// NetOriginSheet), and any later kind (its title and exact arguments). With more than one request waiting, the sheet lists
// them all (the phone's Approvals list).
import { Globe, ListChecks, ShieldCheck, TriangleAlert } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { AppDialog, Button, Chip, RefusalBanner, Switch } from "../kit";
import { ActionButtons, ActionPromptBody, ArgList } from "./ActionPrompt";
import { planOf } from "./actions";
import { PlanPreview } from "./PlanPreview";
import { allowReady as originAllowReady, originWarnings } from "./netOrigin";
import { permissionLines } from "./personal";
import { actionOfferOf, isInstall, listLine, originRequestOf, permissionDiff, requestSentText, requestTitle, type PcApproval, type PcApprovals } from "./remoteApprove";

export interface ApprovalApi {
  pcApprovals(): Promise<PcApprovals>;
  pcApprovalAnswer(pc: string, rid: string, approve: boolean): Promise<{ name: string; pcName: string }>;
}

/** `rid`: the request the tapped notice named (null or empty: the Approvals list, opened from Your PC: the first waiting one
 * with the others listed under it). Closes by itself when nothing waits. */
export function PcApprovalSheet({ api, rid, onClose, onDone }: { api: ApprovalApi; rid: string | null; onClose: () => void; onDone: (text: string) => void }) {
  const [all, setAll] = useState<PcApproval[]>([]);
  const [current, setCurrent] = useState<string | null>(rid);
  const [req, setReq] = useState<PcApproval | null | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [accepted, setAccepted] = useState(false);
  const load = useCallback(() => {
    api.pcApprovals().then(
      (a) => {
        setAll(a.requests);
        setReq(a.requests.find((r) => r.rid === current) ?? (current ? null : a.requests[0] ?? null));
      },
      (e) => (setReq(null), setError(String(e))),
    );
  }, [api, current]);
  useEffect(load, [load]);
  useEffect(() => {
    if (req === null && !error) {
      onDone(current ? "That request was already answered, on your PC or another phone." : "Nothing is waiting for your answer.");
      onClose();
    }
  }, [req, error]); // eslint-disable-line react-hooks/exhaustive-deps
  if (!req) return null;
  const click = (approve: boolean) => {
    setBusy(true);
    setError(null);
    api.pcApprovalAnswer(req.pc, req.rid, approve).then(
      (r) => (setBusy(false), onDone(requestSentText(req, approve, r.pcName)), onClose()),
      (e) => (setBusy(false), setError(String(e))),
    );
  };
  const others = all.filter((r) => r.rid !== req.rid);
  const pick = (r: PcApproval) => (setCurrent(r.rid), setReq(r), setError(null), setAccepted(false));
  const list = others.length > 0 && (
    <div className="flex flex-col gap-1 rounded-lg border bg-card p-3" aria-label="Approvals" data-pc-approvals-list>
      <span className="flex items-center gap-2 font-medium">
        <ListChecks className="size-4" /> {others.length} more waiting
      </span>
      {others.map((r) => (
        <button key={`${r.pc}-${r.rid}`} type="button" className="cursor-pointer truncate text-left text-muted-foreground hover:text-foreground" onClick={() => pick(r)} data-pc-approval-item={r.rid}>
          {listLine(r)} · {r.pcName}
        </button>
      ))}
    </div>
  );
  const footer = (() => {
    if (req.kind === "action") return <ActionButtons offer={actionOfferOf(req)} busy={busy} click={click} />;
    const ready = req.kind === "grant" ? originAllowReady(originRequestOf(req), accepted) : true;
    return (
      <div className="flex gap-2">
        <Button variant="ghost" disabled={busy} onClick={() => click(false)}>
          Decline
        </Button>
        <Button disabled={busy || !ready} onClick={() => click(true)} data-pc-approve>
          {isInstall(req) ? "Approve" : req.kind === "os.update" ? "Update PC now" : "Allow"}
        </Button>
      </div>
    );
  })();
  return (
    <AppDialog
      open
      // Closing is not an answer: the request keeps waiting on the PC.
      onOpenChange={(open) => !open && !busy && onClose()}
      title={requestTitle(req)}
      description={isInstall(req) ? `${req.pcName} asks: an app made by ${req.agent}` : `${req.pcName} asks: ${req.agent} wants this`}
      footer={footer}
    >
      <div className="flex flex-col gap-3 text-sm" data-pc-approval={req.rid} data-pc-approval-kind={req.kind}>
        {isInstall(req) ? (
          <InstallBody req={req} />
        ) : req.kind === "action" ? (
          <ActionPromptBody offer={actionOfferOf(req)} error={null} clearError={() => {}} />
        ) : req.kind === "grant" && req.version === "net.request_origin" ? (
          <OriginBody req={req} accepted={accepted} setAccepted={setAccepted} />
        ) : (
          <GenericBody req={req} />
        )}
        <p className="text-xs text-muted-foreground">
          Your answer is signed by this phone and checked by your PC (the request, and for an app request its exact details) before anything happens.
        </p>
        {error && <RefusalBanner text={error} onDismiss={() => setError(null)} />}
        {list}
      </div>
    </AppDialog>
  );
}

function InstallBody({ req }: { req: PcApproval }) {
  const { asks, removed } = permissionDiff(req);
  const perms = permissionLines({ permissions: asks });
  return (
    <>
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
    </>
  );
}

/** The same facts as the PC's origin sheet; a local or unencrypted address must be accepted before Allow works. */
function OriginBody({ req, accepted, setAccepted }: { req: PcApproval; accepted: boolean; setAccepted: (v: boolean) => void }) {
  const o = originRequestOf(req);
  const warnings = originWarnings(o);
  return (
    <>
      <p className="flex items-center gap-2">
        <Globe className="size-4 shrink-0" />
        <span>
          <span className="font-semibold">{o.name}</span> wants to connect to
        </span>
      </p>
      <p className="rounded-lg border bg-card p-3 font-mono break-all">{o.origin}</p>
      {o.reason && <p className="text-muted-foreground">“{o.reason}”</p>}
      {warnings.map((w) => (
        <div key={w} role="status" className="flex gap-2 rounded-lg border border-warn/50 bg-warn/10 p-3 text-warn [&_svg]:mt-0.5 [&_svg]:size-4 [&_svg]:shrink-0">
          <TriangleAlert />
          <span>{w}</span>
        </div>
      ))}
      {warnings.length > 0 && (
        <label className="flex items-center gap-2">
          <Switch checked={accepted} onCheckedChange={setAccepted} aria-label="I understand, allow this address" />
          <span>I understand, allow this address</span>
        </label>
      )}
    </>
  );
}

/** Any other kind (a later one included): who asks, its title, the plan and the permissions when it carries them, and the exact
 * arguments. */
function GenericBody({ req }: { req: PcApproval }) {
  const plan = planOf(req.plan);
  const perms = permissionLines({ permissions: req.permissions ?? [] });
  return (
    <>
      <p>
        <span className="font-semibold">{req.name}</span> asks: {req.title || req.version}
      </p>
      {plan && <PlanPreview plan={plan} />}
      {perms.length > 0 && (
        <ul className="flex flex-col gap-1 rounded-lg border bg-card p-3" aria-label="Permissions">
          {perms.map((p) => (
            <li key={p.name}>
              <span className="font-mono text-xs">{p.name}</span> <span className="text-muted-foreground">· {p.text}</span>
            </li>
          ))}
        </ul>
      )}
      <ArgList args={req.args} />
    </>
  );
}
