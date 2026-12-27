// SPDX-License-Identifier: MPL-2.0
// PAIR-4 (docs/pairing.md section 2): Settings > Paired computers. The pairings of the signed-in person with their status and when
// they were last seen; "Pair a computer" (the battalion://peer link, the code in large type, a QR and a 10-minute countdown, Cancel);
// "Add a computer" (paste the link, or the address and code; a confirm with Allow changes; Pair); rename; Allow changes (the files
// write grant); Unpair with a confirm. Owner only: the host refuses `os.peers.manage` to anyone else and the card says so. The same
// card is drawn on desktop, browser and phone (the phone's full-screen Settings page). Calls: os_peer_* only (peers.ts).
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Monitor } from "lucide-react";
import { Button, Chip, ConfirmBlock, Field, Input, Switch } from "../kit";
import { countdown, qrPath } from "./pcRepo";
import { AddServer } from "./AddServer";
import { PeerUpdate } from "./PeerUpdate";
import type { UpdateCall } from "./peerUpdates";
import { ServerSetup } from "./ServerSetup";
import { useWaits, waitsText } from "./serverKeystore";
import { unfinished, unfinishedText, type SetupCall } from "./sitesSetup";
import { codeSpent, allowsChanges, allowsDesktop, allowsSetup, allowsUpdate, changesPatch, desktopPatch, setupPatch, updatePatch, isNoRight, lastSeenText, pageAddress, parseTarget, refusalText, sortPeers, statusView, type PairOffer, type PeerList, type PeerRow, type PeersApi } from "./peers";

/** How often the card reads the list again (the status of each link lives in the host's memory; reading it is cheap). */
export const PEERS_REFRESH_MS = 5000;

export function PeersSettings({ api, refreshMs = PEERS_REFRESH_MS }: { api: PeersApi; refreshMs?: number }) {
  const [list, setList] = useState<PeerList | null>(null);
  const [denied, setDenied] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [offer, setOffer] = useState<PairOffer | null>(null);
  const [offerBase, setOfferBase] = useState(0);
  // The expiry of the last code this computer was seen waiting with.
  const [waitedFor, setWaitedFor] = useState<number | null>(null);
  useEffect(() => {
    if (list?.pairingUntil != null) setWaitedFor(list.pairingUntil);
  }, [list]);
  const [adding, setAdding] = useState(false);
  // SERVER-KIT-1: "Add a server". Only where the host can (the desktop): its first answer says so.
  const [addingServer, setAddingServer] = useState(false);
  const [canServer, setCanServer] = useState(false);
  useEffect(() => {
    if (api.server) void api.server("state").then((s) => (setCanServer(true), setAddingServer(!!(s as { job?: { running?: boolean } | null }).job?.running)), () => setCanServer(false));
  }, [api]);
  // SERVER-SETUP-1: the paired computer whose "Set up for sites" sheet is open.
  const [setupFor, setSetupFor] = useState<string | null>(null);
  // The setup sheet installed something: the row reads what runs there again.
  const [installs, setInstalls] = useState(0);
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
  const update = useMemo<UpdateCall | undefined>(() => (api.update ? api.update.bind(api) : undefined), [api]);
  const setup = useMemo<SetupCall | undefined>(() => (api.setup ? api.setup.bind(api) : undefined), [api]);
  const run = (p: Promise<unknown>) => p.then(() => (setError(null), load()), (e) => setError(refusalText(e)));
  if (denied) return <PeersDenied />;
  if (!list) return <p className="text-sm text-muted-foreground" role="status">{error ?? "Reading…"}</p>;
  const start = () => void api.start(pageAddress()).then((o) => (setError(null), setNow(Date.now()), setOfferBase(list.peers.length), setOffer(o), load()), (e) => setError(refusalText(e)));
  const cancel = () => (setOffer(null), void run(api.cancel()));
  return (
    <div className="flex flex-col gap-3" data-peers-settings>
      <p className="text-xs text-muted-foreground">This computer is <span className="font-medium text-foreground">{list.name}</span>. A paired computer browses your Files as you; you browse its Files as the person who paired there.</p>
      <PeerListView peers={list.peers} now={now}
        onRename={(id, name) => run(api.set(id, { name }))}
        onChanges={(id, write) => run(api.set(id, { grants: changesPatch(write) }))}
        onDesktop={(id, on) => run(api.set(id, { grants: desktopPatch(on) }))}
        onSetupGrant={(id, on) => run(api.set(id, { grants: setupPatch(on) }))}
        onUpdateGrant={(id, on) => run(api.set(id, { grants: updatePatch(on) }))}
        update={update}
        setup={setup}
        installs={installs}
        onUnpair={(id) => run(api.remove(id))}
        onSetup={api.setup ? (id) => setSetupFor(id) : undefined} />
      {(() => {
        const sp = setupFor ? list.peers.find((p) => p.id === setupFor) : undefined;
        return sp && api.setup ? <ServerSetup key={sp.id} id={sp.id} name={sp.name} url={sp.url} call={api.setup.bind(api)} update={update} onInstalled={() => setInstalls((n) => n + 1)} onClose={() => setSetupFor(null)} /> : null;
      })()}
      {offer ? (
        <PairSheet offer={offer} now={now} spent={codeSpent(offer, list.pairingUntil, waitedFor === offer.expiresAt)} onCancel={cancel} onNew={start} />
      ) : addingServer && api.server ? (
        <AddServer call={api.server} onPaired={load} onClose={() => setAddingServer(false)} />
      ) : adding ? (
        <AddSheet onCancel={() => setAdding(false)} onPair={(target, allowWrite) => api.add(target, allowWrite).then(() => (setAdding(false), setError(null), load()))} />
      ) : (
        <div className="flex flex-wrap gap-2">
          <Button size="sm" onClick={start} data-peers-pair>Pair a computer</Button>
          <Button size="sm" variant="outline" onClick={() => setAdding(true)} data-peers-add>Add a computer</Button>
          {canServer && <Button size="sm" variant="outline" onClick={() => setAddingServer(true)} data-peers-add-server>Add a server</Button>}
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

/** A grant's switch text: its name and, always in sight, one line on what turning it on allows (SEC-LAND-1). */
function GrantText({ label, allows }: { label: string; allows: string }) {
  return (
    <span className="flex min-w-0 flex-col">
      <span>{label}</span>
      <span className="text-xs text-muted-foreground" data-peer-grant-allows>{allows}</span>
    </span>
  );
}

/** SERVER-READY-1: what waits on that server because its keystore is locked; nothing when nothing does. */
function PeerKeystore({ id, name, call }: { id: string; name: string; call: SetupCall }) {
  return useWaits(call, id) ? <PeerWaits name={name} /> : null;
}

/** SETUP-GAP-1: a "Set up for sites" that broke off is said on the row, whose button then reads "Finish setup". Asked when the row
 *  shows, after each step of the sheet, and now and then. A question without an answer changes nothing. */
function PeerUnfinished({ id, name, call, unfinished: half, onKnown, everyMs = 30_000 }: { id: string; name: string; call: SetupCall; unfinished: boolean; onKnown: (v: boolean) => void; everyMs?: number }) {
  const known = useRef(onKnown);
  known.current = onKnown;
  useEffect(() => {
    let live = true;
    const look = () => void unfinished(call, id).then((v) => live && known.current(v), () => {});
    look();
    const t = setInterval(look, everyMs);
    return () => (void (live = false), clearInterval(t));
  }, [call, id, everyMs]);
  return half ? <p className="text-sm text-warn" role="status" data-peer-setup-unfinished>{unfinishedText(name)}</p> : null;
}
export function PeerWaits({ name }: { name: string }) {
  return <p className="text-sm text-warn" role="status" data-peer-keystore-waits>{waitsText(name)}</p>;
}

/** The pairings: name, status dot, last seen, rename, Allow changes, Unpair (with a confirm). */
export function PeerListView({ peers, now, onRename, onChanges, onDesktop, onSetupGrant, onUpdateGrant, update, setup, installs = 0, onUnpair, onSetup, initialRenaming = null, initialUnpairing = null, initialUnfinished = {} }: {
  peers: PeerRow[];
  now: number;
  onRename: (id: string, name: string) => void;
  onChanges: (id: string, write: boolean) => void;
  /** SWITCH-1: "Can open this desktop" (the `desktop` grant). */
  onDesktop?: (id: string, on: boolean) => void;
  /** SERVER-SETUP-1: "Can set this computer up" (the `setup` grant). */
  onSetupGrant?: (id: string, on: boolean) => void;
  /** PEER-UPDATE-1: "Can update this computer" (the `update` grant). */
  onUpdateGrant?: (id: string, on: boolean) => void;
  /** PEER-UPDATE-1: the versions and Update / Install of an online computer this one dials (a server). */
  update?: UpdateCall;
  /** SERVER-READY-1: asks an online server whether work waits for its keystore. */
  setup?: SetupCall;
  /** Counts what the setup sheet installed, so the versions are read again. */
  installs?: number;
  onUnpair: (id: string) => void;
  /** SERVER-SETUP-1: "Set up for sites" (online computers only: every step is asked of it over the link). */
  onSetup?: (id: string) => void;
  /** Tests: open the rename field / the unpair confirm of this id at first paint. */
  initialRenaming?: string | null;
  initialUnpairing?: string | null;
  /** Tests: the servers whose setup for sites is known as unfinished at first paint. */
  initialUnfinished?: Record<string, boolean>;
}) {
  const [renaming, setRenaming] = useState<string | null>(initialRenaming);
  const [name, setName] = useState(() => peers.find((p) => p.id === initialRenaming)?.name ?? "");
  const [unpairing, setUnpairing] = useState<string | null>(initialUnpairing);
  // SETUP-GAP-1: the servers whose "Set up for sites" broke off.
  const [half, setHalf] = useState<Record<string, boolean>>(initialUnfinished);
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
                {onDesktop && (
                  <label className="flex items-center gap-2 text-sm">
                    <Switch checked={allowsDesktop(p)} aria-label={`Let ${p.name} open this computer's desktop`} data-peer-desktop onCheckedChange={(on) => onDesktop(p.id, on)} />
                    <GrantText label="Can open this desktop" allows={`${p.name} can use this computer's desktop, signed in as you.`} />
                  </label>
                )}
                {onSetupGrant && (
                  <label className="flex items-center gap-2 text-sm">
                    <Switch checked={allowsSetup(p)} aria-label={`Let ${p.name} set this computer up`} data-peer-setup-grant onCheckedChange={(on) => onSetupGrant(p.id, on)} />
                    <GrantText label="Can set this computer up" allows={`${p.name} can install apps here from this computer's catalogs and use what they offer it.`} />
                  </label>
                )}
                {onUpdateGrant && (
                  <label className="flex items-center gap-2 text-sm">
                    <Switch checked={allowsUpdate(p)} aria-label={`Let ${p.name} update this computer`} data-peer-update-grant onCheckedChange={(on) => onUpdateGrant(p.id, on)} />
                    <GrantText label="Can update this computer" allows={`${p.name} can update BattalionOS and install or update apps here, if a publisher this computer trusts signed them.`} />
                  </label>
                )}
                <span className="flex gap-1">
                  {renaming === p.id ? (
                    <>
                      <Button size="sm" onClick={() => { setRenaming(null); onRename(p.id, name.trim()); }} data-peer-rename-save>Save</Button>
                      <Button size="sm" variant="outline" onClick={() => setRenaming(null)}>Cancel</Button>
                    </>
                  ) : (
                    <Button size="sm" variant="outline" aria-label={`Rename ${p.name}`} data-peer-rename onClick={() => (setName(p.name), setRenaming(p.id))}>Rename</Button>
                  )}
                  {onSetup && p.status === "online" && (
                    <Button size="sm" variant={half[p.id] ? "default" : "outline"} aria-label={half[p.id] ? `Finish setting up ${p.name} for sites` : `Set up ${p.name} for sites`} data-peer-setup onClick={() => onSetup(p.id)}>{half[p.id] ? "Finish setup" : "Set up for sites"}</Button>
                  )}
                  <Button size="sm" variant="outline" aria-label={`Unpair ${p.name}`} data-peer-unpair onClick={() => setUnpairing(p.id)}>Unpair</Button>
                </span>
              </div>
              {setup && p.status === "online" && p.side === "dialer" && <PeerKeystore id={p.id} name={p.name} call={setup} />}
              {setup && onSetup && p.status === "online" && p.side === "dialer" && (
                <PeerUnfinished key={`setup-${installs}`} id={p.id} name={p.name} call={setup} unfinished={!!half[p.id]} onKnown={(v) => setHalf((h) => (!!h[p.id] === v ? h : { ...h, [p.id]: v }))} />
              )}
              {update && p.status === "online" && p.side === "dialer" && <PeerUpdate key={installs} id={p.id} name={p.name} call={update} />}
            </li>
          );
        })}
      </ul>
      {gone && (
        <ConfirmBlock label="Unpair computer" confirm="Unpair" destructive onCancel={() => setUnpairing(null)}
          onConfirm={() => { setUnpairing(null); onUnpair(gone.id); }}
          text={<span data-peer-unpair-confirm>Unpair {gone.name}? It stops seeing your Files at once and leaves your Files app; you stop seeing its Files. Pair again to undo.{gone.status !== "online" && ` It can't be told while it is not connected: a desktop you opened there can stay signed in for up to an hour after it last heard from this computer (up to 7 days if it runs an older BattalionOS). To end it at once, unpair on ${gone.name} too.`}</span>} />
      )}
    </div>
  );
}

/** "Pair a computer": the link, the code in large type, a QR (of the link, else of the code) and the countdown; Cancel drops the code. */
export function PairSheet({ offer, now, spent = false, onCancel, onNew }: { offer: PairOffer; now: number; /** BUG-HUNT-2: the code was tried and no longer works. */ spent?: boolean; onCancel: () => void; onNew?: () => void }) {
  const qr = useMemo(() => qrPath(offer.link ?? offer.code), [offer.link, offer.code]);
  const expired = now >= offer.expiresAt;
  if (spent && !expired) {
    return (
      <div className="flex flex-col items-center gap-3 rounded-lg border bg-card p-3" role="dialog" aria-label="Pair a computer" data-peers-offer data-peers-spent>
        <p className="text-center text-sm" role="status">This code was used once and no longer works. If the other computer did not pair, it was mistyped there: make a new one.</p>
        <div className="flex gap-2">
          {onNew && <Button size="sm" onClick={onNew} data-peers-new-code>New code</Button>}
          <Button size="sm" variant="outline" onClick={onCancel} data-peers-cancel>Cancel</Button>
        </div>
      </div>
    );
  }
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
        <p className="text-center text-xs text-muted-foreground" data-peers-no-link>This computer knows no address the other one can reach (turn on Browser access first). Give the other computer your address and this code.</p>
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
