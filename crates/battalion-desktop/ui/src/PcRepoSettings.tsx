// SPDX-License-Identifier: MPL-2.0
// PCREPO-3: Settings > "Your phone": share My apps with a paired phone. The switch (off by default), the LAN opt-in with the
// Windows firewall explanation, the status line, Pair a phone (QR + code + countdown; closing cancels the code), the device
// list with Revoke and Reset. Every value comes from the host (os_pc_repo_*); nothing is kept here.
import { useCallback, useEffect, useMemo, useState } from "react";
import { Smartphone } from "lucide-react";
import { AppDialog, Button, ConfirmBlock, EmptyState, Field, ListRow, Switch } from "../kit";
import { countdown, dateText, LOCAL_REPOS_HINT, qrPath, statusLine, testSentText, type PcRepoApi, type PcRepoDevice, type PcRepoPairOffer, type PcRepoStatus } from "./pcRepo";
import { approveHint, auditText, requestsHint, type ApprovalAudit } from "./remoteApprove";

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));

export function PcRepoSettings({ api }: { api: PcRepoApi }) {
  const [status, setStatus] = useState<PcRepoStatus | null>(null);
  const [devices, setDevices] = useState<PcRepoDevice[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [offer, setOffer] = useState<PcRepoPairOffer | null>(null);
  const [revoking, setRevoking] = useState<string | null>(null);
  const [resetting, setResetting] = useState(false);
  const [sent, setSent] = useState<string | null>(null);
  const [audit, setAudit] = useState<ApprovalAudit[]>([]);

  const refresh = useCallback(() => {
    api.status().then(setStatus, (e) => setError(errText(e)));
    api.devices().then(setDevices, (e) => setError(errText(e)));
    api.approvals?.().then((a) => setAudit(a.audit), () => setAudit([]));
  }, [api]);
  useEffect(refresh, [refresh]);

  const run = (p: Promise<unknown>) => p.then(() => (setError(null), refresh()), (e) => setError(errText(e)));
  const set = (enabled: boolean, lan: boolean) => run(api.set(enabled, lan));
  const pair = () => api.pair().then((o) => (setError(null), setOffer(o)), (e) => setError(errText(e)));
  const closePair = () => {
    setOffer(null);
    void api.pairCancel().finally(refresh);
  };

  if (!status) return <p className="text-sm text-muted-foreground" role="status">{error ?? "Reading…"}</p>;
  const line = statusLine(status);
  const { lan } = status; // destructured: scripts/scan reads a dotted "lan" as a host name
  return (
    <div className="flex flex-col gap-4" aria-label="Your phone">
      <Field id="pc-share" label="Share My apps with my phone" hint="A paired phone can install and update the apps in My apps from this PC. Off: nothing listens.">
        <div className="flex flex-col gap-2">
          <div className="flex items-center gap-2">
            <Switch id="pc-share" checked={status.enabled} onCheckedChange={(on) => set(on, on && lan)} aria-label="Share My apps with my phone" />
            <span className="text-sm">{status.enabled ? "On" : "Off"}</span>
          </div>
          <p role="status" className={line.tone === "error" ? "text-sm text-danger" : line.tone === "ok" ? "text-sm text-ok" : "text-sm text-muted-foreground"}>{line.text}</p>
        </div>
      </Field>

      {status.enabled && (
        <Field id="pc-lan" label="Allow on my home network (LAN)" hint="Off: only this PC (and an emulator) can reach it. On: phones on your home Wi-Fi can. Windows will ask once whether BattalionOS may accept connections on private networks; choose Allow. Only home-network and Tailscale addresses are accepted.">
          <div className="flex items-center gap-2">
            <Switch id="pc-lan" checked={lan} onCheckedChange={(on) => set(true, on)} aria-label="Allow on my home network (LAN)" />
            <span className="text-sm">{lan ? "On" : "Off"}</span>
          </div>
        </Field>
      )}

      {status.enabled && (
        <Field id="pc-pair" label="Pair a phone" hint="Shows a code for your phone to scan in the Armory. The code works once, for 10 minutes.">
          <div><Button id="pc-pair" size="sm" onClick={pair} disabled={!status.listening}>Pair a phone</Button></div>
        </Field>
      )}

      {status.enabled && api.localRepos && (
        <Field id="pc-local-repos" label="Share my local repos with my phone" hint={LOCAL_REPOS_HINT}>
          <div className="flex items-center gap-2">
            <Switch id="pc-local-repos" checked={!!status.localRepos} onCheckedChange={(on) => run(api.localRepos!(on, status))} aria-label="Share my local repos with my phone" />
            <span className="text-sm">{status.localRepos ? "On" : "Off"}</span>
          </div>
        </Field>
      )}

      {status.enabled && (
        <Field id="pc-notices" label="Send notifications to my phone" hint="Notices from your apps, and new apps in My apps, reach your paired phones even while BattalionOS is closed there. They go only to your own phones, straight from this PC.">
          <div className="flex flex-col gap-2">
            <div className="flex items-center gap-2">
              <Switch id="pc-notices" checked={status.notices} onCheckedChange={(on) => (setSent(null), run(api.notices(on)))} aria-label="Send notifications to my phone" />
              <span className="text-sm">{status.notices ? "On" : "Off"}</span>
            </div>
            {status.notices && (
              <div>
                <Button size="sm" variant="outline" disabled={!devices?.length} onClick={() => api.testNotice().then((n) => (setError(null), setSent(testSentText(n)), refresh()), (e) => (setSent(null), setError(errText(e))))}>
                  Send a test to your phone
                </Button>
              </div>
            )}
            {sent && <p role="status" className="text-sm text-ok">{sent}</p>}
          </div>
        </Field>
      )}

      <Field id="pc-devices" label="Paired phones" hint="Revoke one to stop it at once; it must pair again.">
        <div id="pc-devices" className="flex flex-col gap-2" role="list">
          {devices === null ? (
            <p className="text-sm text-muted-foreground" role="status">Reading…</p>
          ) : devices.length === 0 ? (
            <EmptyState icon={<Smartphone />} title="No paired phones" hint="Pair a phone to see it here." />
          ) : (
            devices.map((d) => (
              <div key={d.id} role="listitem" className="flex flex-col gap-2">
                <ListRow
                  icon={<Smartphone className="size-4" />}
                  row={{ id: d.id, title: d.name, subtitle: `Paired ${dateText(d.pairedAt)} · last seen ${dateText(d.lastSeen)}` }}
                  trailing={<Button size="sm" variant="outline" onClick={() => setRevoking(d.id)}>Revoke</Button>}
                />
                {api.deviceApprove && (
                  <div className="flex flex-col gap-1 pl-6">
                    <div className="flex items-center gap-2">
                      <Switch id={`pc-approve-${d.id}`} checked={!!d.approveInstalls} onCheckedChange={(on) => run(api.deviceApprove!(d.id, on))} aria-label={`Approve installs from ${d.name}`} />
                      <label htmlFor={`pc-approve-${d.id}`} className="text-sm">Approve installs from this phone</label>
                    </div>
                    <p className="text-xs text-muted-foreground">{approveHint(d)}</p>
                    {/* OS-APPROVE-REMOTE-1: agents' app actions, Services plans and grants (on by default). */}
                    <div className="flex items-center gap-2">
                      <Switch id={`pc-requests-${d.id}`} checked={d.approveRequests !== false} onCheckedChange={(on) => run(api.deviceApprove!(d.id, on, "requests"))} aria-label={`Approve app requests from ${d.name}`} />
                      <label htmlFor={`pc-requests-${d.id}`} className="text-sm">Approve app requests from this phone</label>
                    </div>
                    <p className="text-xs text-muted-foreground">{requestsHint(d)}</p>
                  </div>
                )}
                {revoking === d.id && (
                  <ConfirmBlock
                    label={`Revoke ${d.name}`}
                    text={`Revoke ${d.name}? It stops getting apps from this PC at once and must pair again.`}
                    confirm="Revoke"
                    destructive
                    onCancel={() => setRevoking(null)}
                    onConfirm={() => (setRevoking(null), run(api.revoke(d.id)))}
                  />
                )}
              </div>
            ))
          )}
        </div>
      </Field>

      {audit.length > 0 && (
        <Field id="pc-approvals" label="Install approvals" hint="Who approved or declined which app, and when (newest first).">
          <ul id="pc-approvals" className="flex flex-col gap-1 text-sm">
            {audit.slice(0, 10).map((e, i) => (
              <li key={`${e.at}-${i}`}><span className="text-muted-foreground">{dateText(e.at)}</span> {auditText(e)}</li>
            ))}
          </ul>
        </Field>
      )}

      <Field id="pc-reset" label="Reset phone sharing" hint="Unpairs every phone and makes a new certificate. Apps already on the phones stay, but stop updating until they pair again.">
        {resetting ? (
          <ConfirmBlock
            label="Reset phone sharing"
            text="Reset everything? Every paired phone is unpaired and must pair again."
            confirm="Reset"
            destructive
            onCancel={() => setResetting(false)}
            onConfirm={() => (setResetting(false), run(api.reset()))}
          />
        ) : (
          <div><Button id="pc-reset" size="sm" variant="outline" onClick={() => setResetting(true)}>Reset everything</Button></div>
        )}
      </Field>

      {error && <p className="text-sm text-danger" role="alert">{error}</p>}
      {offer && <PairDialog offer={offer} onClose={closePair} />}
    </div>
  );
}

/** The pairing dialog: the QR of the payload, the code as text and the countdown. Closing it (or expiry) drops the code. */
export function PairDialog({ offer, onClose }: { offer: PcRepoPairOffer; onClose: () => void }) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, []);
  const qr = useMemo(() => qrPath(offer.payload), [offer.payload]);
  const expired = now >= offer.expiresAt;
  return (
    <AppDialog open onOpenChange={(o) => !o && onClose()} title="Pair a phone" description="In the Armory on your phone, add Your PC and scan this code." footer={<Button onClick={onClose}>Close</Button>}>
      <div className="flex flex-col items-center gap-3">
        <svg role="img" aria-label="Pairing QR code" viewBox={`0 0 ${qr.size} ${qr.size}`} className="size-64 rounded-md" shapeRendering="crispEdges">
          {/* A QR code needs dark on light in both themes. */}
          <rect width={qr.size} height={qr.size} fill="#fff" />
          <path d={qr.d} fill="#000" />
        </svg>
        <p className="font-mono text-2xl tracking-widest" aria-label="Pairing code">{offer.code}</p>
        <p className="text-sm text-muted-foreground" role="timer">{expired ? "The code expired. Close and pair again." : `Expires in ${countdown(offer.expiresAt, now)}`}</p>
        <p className="max-w-full break-all text-center font-mono text-xs text-muted-foreground">{offer.payload}</p>
      </div>
    </AppDialog>
  );
}
