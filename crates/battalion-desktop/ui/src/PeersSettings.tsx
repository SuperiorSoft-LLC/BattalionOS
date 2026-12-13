// SPDX-License-Identifier: MPL-2.0
// PAIR-4 (docs/pairing.md section 2): Settings > Paired computers. The pairings of the signed-in person with their status and when
// they were last seen; "Pair a computer" (the battalion://peer link, the code in large type, a QR and a 10-minute countdown, Cancel);
// "Add a computer" (paste the link, or the address and code; a confirm with Allow changes; Pair); rename; Allow changes (the files
// write grant); Unpair with a confirm. Owner only: the host refuses `os.peers.manage` to anyone else and the card says so. The same
// card is drawn on desktop, browser and phone (the phone's full-screen Settings page). Calls: os_peer_* only (peers.ts).
import { useCallback, useEffect, useMemo, useState } from "react";
import { Monitor } from "lucide-react";
import { Button, Chip, ConfirmBlock, Field, Input, Switch } from "../kit";
import { countdown, qrPath } from "./pcRepo";
import { allowsChanges, changesPatch, isNoRight, lastSeenText, pageAddress, parseTarget, refusalText, sortPeers, statusView, type PairOffer, type PeerList, type PeerRow, type PeersApi } from "./peers";

/** How often the card reads the list again (the status of each link lives in the host's memory; reading it is cheap). */
export const PEERS_REFRESH_MS = 5000;

export function PeersSettings({ api, refreshMs = PEERS_REFRESH_MS }: { api: PeersApi; refreshMs?: number }) {
  const [list, setList] = useState<PeerList | null>(null);
  const [denied, setDenied] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [offer, setOffer] = useState<PairOffer | null>(null);
  const [offerBase, setOfferBase] = useState(0);
  const [adding, setAdding] = useState(false);
  const [now, setNow] = useState(() => Date.now());
  const load = useCallback(
    () => void api.list().then((l) => (setList(l), setDenied(false)), (e) => (isNoRight(e) ? setDenied(true) : setError(refusalText(e)))),
    [api],
  );
  useEffect(() => {
    load();
    const t = setInterval(load, refreshMs);
    return () => clearInterval(t);
  }, [load, refreshMs]);
  useEffect(() => {
    if (!offer) return;
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, [offer]);
  // A code that was used (the list grew: the other computer paired) closes the sheet.
  useEffect(() => {
    if (offer && list && list.peers.length > offerBase) setOffer(null);
  }, [list, offer, offerBase]);
  const run = (p: Promise<unknown>) => p.then(() => (setError(null), load()), (e) => setError(refusalText(e)));
  if (denied) return <PeersDenied />;
  if (!list) return <p className="text-sm text-muted-foreground" role="status">{error ?? "Reading…"}</p>;
  const start = () => void api.start(pageAddress()).then((o) => (setError(null), setNow(Date.now()), setOfferBase(list.peers.length), setOffer(o)), (e) => setError(refusalText(e)));
  const cancel = () => (setOffer(null), void run(api.cancel()));
  return (
    <div className="flex flex-col gap-3" data-peers-settings>
      <p className="text-xs text-muted-foreground">This computer is <span className="font-medium text-foreground">{list.name}</span>. A paired computer browses your Files as you; you browse its Files as the person who paired there.</p>
      <PeerListView peers={list.peers} now={now}
        onRename={(id, name) => run(api.set(id, { name }))}
        onChanges={(id, write) => run(api.set(id, { grants: changesPatch(write) }))}
        onUnpair={(id) => run(api.remove(id))} />
      {offer ? (
        <PairSheet offer={offer} now={now} onCancel={cancel} />
      ) : adding ? (
        <AddSheet onCancel={() => setAdding(false)} onPair={(target, allowWrite) => api.add(target, allowWrite).then(() => (setAdding(false), setError(null), load()))} />
      ) : (
        <div className="flex flex-wrap gap-2">
          <Button size="sm" onClick={start} data-peers-pair>Pair a computer</Button>
          <Button size="sm" variant="outline" onClick={() => setAdding(true)} data-peers-add>Add a computer</Button>
        </div>
      )}
      {error && <p className="text-sm text-danger" role="alert">{error}</p>}
    </div>
  );
}

/** The card for a person whose role does not hold `os.peers.manage`. */
export function PeersDenied() {
  return <p className="text-sm text-muted-foreground" data-peers-denied>Only the owner of this computer pairs it with other computers.</p>;
}

/** The pairings: name, status dot, last seen, rename, Allow changes, Unpair (with a confirm). */
export function PeerListView({ peers, now, onRename, onChanges, onUnpair, initialRenaming = null, initialUnpairing = null }: {
  peers: PeerRow[];
  now: number;
  onRename: (id: string, name: string) => void;
  onChanges: (id: string, write: boolean) => void;
  onUnpair: (id: string) => void;
  /** Tests: open the rename field / the unpair confirm of this id at first paint. */
  initialRenaming?: string | null;
  initialUnpairing?: string | null;
}) {
  const [renaming, setRenaming] = useState<string | null>(initialRenaming);
  const [name, setName] = useState(() => peers.find((p) => p.id === initialRenaming)?.name ?? "");
  const [unpairing, setUnpairing] = useState<string | null>(initialUnpairing);
  if (peers.length === 0) return <p className="text-sm text-muted-foreground" data-peers-empty>No computer is paired yet.</p>;
  const gone = peers.find((p) => p.id === unpairing);
  return (
    <div className="flex flex-col gap-2">
      <ul className="flex flex-col gap-2" role="list" aria-label="Paired computers">
        {sortPeers(peers).map((p) => {
          const st = statusView(p.status);
          return (
            <li key={p.id} className="flex flex-col gap-2 rounded-lg border p-2" data-peer={p.id} data-peer-status={p.status ?? "offline"}>
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="flex min-w-0 items-center gap-2 text-sm">
                  <Monitor className="size-4 shrink-0" aria-hidden />
                  {renaming === p.id ? (
                    <Input className="h-8 w-44" value={name} aria-label={`New name for ${p.name}`} data-peer-rename-field autoFocus
                      onChange={(e) => setName(e.target.value)}
                      onKeyDown={(e) => { if (e.key === "Enter") { setRenaming(null); onRename(p.id, name.trim()); } else if (e.key === "Escape") setRenaming(null); }} />
                  ) : (
                    <span className="truncate font-medium">{p.name}</span>
                  )}
                  <Chip tone={st.tone}><span aria-hidden className="mr-1">●</span>{st.text}</Chip>
                </span>
                <span className="text-xs text-muted-foreground" data-peer-seen>{p.status === "online" ? "Online now" : `Last seen ${lastSeenText(p, now)}`}</span>
              </div>
              {p.remoteName && p.remoteName !== p.name && <span className="text-xs text-muted-foreground">It calls itself {p.remoteName}{p.url ? ` · ${p.url}` : ""}</span>}
              <div className="flex flex-wrap items-center justify-between gap-2">
                <label className="flex items-center gap-2 text-sm">
                  <Switch checked={allowsChanges(p)} aria-label={`Allow ${p.name} to change your files`} data-peer-changes onCheckedChange={(on) => onChanges(p.id, on)} />
                  Allow changes
                </label>
                <span className="flex gap-1">
                  {renaming === p.id ? (
                    <>
                      <Button size="sm" onClick={() => { setRenaming(null); onRename(p.id, name.trim()); }} data-peer-rename-save>Save</Button>
                      <Button size="sm" variant="outline" onClick={() => setRenaming(null)}>Cancel</Button>
                    </>
                  ) : (
                    <Button size="sm" variant="outline" aria-label={`Rename ${p.name}`} data-peer-rename onClick={() => (setName(p.name), setRenaming(p.id))}>Rename</Button>
                  )}
                  <Button size="sm" variant="outline" aria-label={`Unpair ${p.name}`} data-peer-unpair onClick={() => setUnpairing(p.id)}>Unpair</Button>
                </span>
              </div>
            </li>
          );
        })}
      </ul>
      {gone && (
        <ConfirmBlock label="Unpair computer" confirm="Unpair" destructive onCancel={() => setUnpairing(null)}
          onConfirm={() => { setUnpairing(null); onUnpair(gone.id); }}
          text={<span data-peer-unpair-confirm>Unpair {gone.name}? It stops seeing your Files at once and leaves your Files app; you stop seeing its Files. Pair again to undo.</span>} />
      )}
    </div>
  );
}

/** "Pair a computer": the link, the code in large type, a QR (of the link, else of the code) and the countdown; Cancel drops the code. */
export function PairSheet({ offer, now, onCancel }: { offer: PairOffer; now: number; onCancel: () => void }) {
  const qr = useMemo(() => qrPath(offer.link ?? offer.code), [offer.link, offer.code]);
  const expired = now >= offer.expiresAt;
  return (
    <div className="flex flex-col items-center gap-3 rounded-lg border bg-card p-3" role="dialog" aria-label="Pair a computer" data-peers-offer>
      <p className="text-center text-sm">On the other computer: Settings &gt; Paired computers &gt; Add a computer. {offer.link ? "Paste this link (it carries the code)." : "Type this computer's address and the code."}</p>
      <svg role="img" aria-label="Pairing QR code" viewBox={`0 0 ${qr.size} ${qr.size}`} className="size-48 rounded-md" shapeRendering="crispEdges">
        {/* A QR code needs dark on light in both themes. */}
        <rect width={qr.size} height={qr.size} fill="#fff" />
        <path d={qr.d} fill="#000" />
      </svg>
      <p className="max-w-full whitespace-nowrap font-mono text-3xl tracking-widest max-[430px]:text-2xl max-[430px]:tracking-normal" aria-label="Pairing code" data-peers-code>{offer.code}</p>
      {offer.link ? (
        <code className="max-w-full break-all text-center text-xs select-all" data-peers-link>{offer.link}</code>
      ) : (
        <p className="text-center text-xs text-muted-foreground" data-peers-no-link>This computer knows no address the other one can reach (turn on Browser access, or set peers.publicUrl in os.json). Give the other computer your address and this code.</p>
      )}
      <p className="text-sm text-muted-foreground" role="timer" data-peers-countdown>{expired ? "The code expired. Cancel and pair again." : `Expires in ${countdown(offer.expiresAt, now)}`}</p>
      <Button size="sm" variant="outline" onClick={onCancel} data-peers-cancel>Cancel</Button>
    </div>
  );
}

/** "Add a computer": paste the link (or the address and the code), confirm with Allow changes, Pair. A refusal shows in plain words. */
export function AddSheet({ onPair, onCancel, initialText = "", initialCode = "", initialConfirm = false, initialError = null }: {
  onPair: (target: import("./peers").PeerTarget, allowWrite: boolean) => Promise<unknown>;
  onCancel: () => void;
  /** Tests: the first paint's fields and step. */
  initialText?: string;
  initialCode?: string;
  initialConfirm?: boolean;
  initialError?: string | null;
}) {
  const [text, setText] = useState(initialText);
  const [code, setCode] = useState(initialCode);
  const [confirm, setConfirm] = useState(initialConfirm);
  const [allowWrite, setAllowWrite] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(initialError);
  const parsed = parseTarget(text, code);
  const isLink = text.trim().startsWith("battalion://");
  const pair = () => {
    if (!parsed) return;
    setBusy(true);
    void onPair(parsed.target, allowWrite).then(() => setError(null), (e) => (setError(refusalText(e)), setConfirm(false))).finally(() => setBusy(false));
  };
  return (
    <div className="flex flex-col gap-3 rounded-lg border bg-card p-3" role="dialog" aria-label="Add a computer" data-peers-add-sheet>
      {confirm && parsed ? (
        <>
          <p className="text-sm" data-peers-confirm>Pair with {parsed.name ? <><span className="font-medium break-all" data-peers-confirm-name>{parsed.name}</span> (<span className="break-all">{parsed.url}</span>)</> : <span className="font-medium break-all">{parsed.url}</span>}? You will see its Files as your account there; it will see <span className="font-medium">your</span> Files.</p>
          <label className="flex items-center justify-between gap-2 text-sm">
            <span>Allow changes (it may add, change and delete your files)</span>
            <Switch checked={allowWrite} aria-label="Allow changes" data-peers-allow-write onCheckedChange={setAllowWrite} />
          </label>
          <div className="flex gap-2">
            <Button size="sm" disabled={busy} onClick={pair} data-peers-do-pair>{busy ? "Pairing…" : "Pair"}</Button>
            <Button size="sm" variant="outline" disabled={busy} onClick={onCancel}>Cancel</Button>
          </div>
        </>
      ) : (
        <>
          <Field id="peers-add-link" label="Pairing link or address" hint="The battalion://peer link the other computer shows, or its address (https://…).">
            <Input id="peers-add-link" value={text} placeholder="battalion://peer?…" aria-label="Pairing link or address" data-peers-add-link onChange={(e) => setText(e.target.value)} />
          </Field>
          {!isLink && (
            <Field id="peers-add-code" label="Code" hint="The code the other computer shows.">
              <Input id="peers-add-code" value={code} className="w-40 font-mono" aria-label="Code" data-peers-add-code onChange={(e) => setCode(e.target.value)} />
            </Field>
          )}
          <div className="flex gap-2">
            <Button size="sm" disabled={!parsed} onClick={() => (setError(null), setConfirm(true))} data-peers-next>Next</Button>
            <Button size="sm" variant="outline" onClick={onCancel}>Cancel</Button>
          </div>
        </>
      )}
      {error && <p className="text-sm text-danger" role="alert" data-peers-add-error>{error}</p>}
    </div>
  );
}
