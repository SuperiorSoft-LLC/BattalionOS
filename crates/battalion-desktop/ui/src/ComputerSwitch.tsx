// SPDX-License-Identifier: MPL-2.0
// SWITCH-1 (docs/pairing.md section 10): the computer menu (in Start) and the other computer's desktop shown full-screen in this
// window. The other desktop is that computer's own web desktop (its gateway), signed in once with a ticket it minted over the
// pairing link; nothing of it is mixed into this desktop. "Back to <this computer>" stays on top the whole time. The same view on a
// desktop, in the browser and on a phone (full-screen there too: no floating window).
import { ArrowLeft, Check, Monitor } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { Button, Separator } from "../kit";
import type { PeerList, PeersApi } from "./peers";
import { farState, OPEN_WAIT_MS, openingNotice, type FarState } from "./remoteReady";
import { computerEntries, openComputer, type ComputerEntry, type RemoteDesktop } from "./switcher";

const DOT: Record<ComputerEntry["status"]["tone"], string> = { green: "text-ok", neutral: "text-muted-foreground", amber: "text-warn", red: "text-danger" };

/** The "Computers" part of Start: this computer (where you are) and each paired one with its status. Shown once something is paired. */
export function ComputerMenu({ here, entries, busy, error, onPick }: { here: string; entries: ComputerEntry[]; busy: string | null; error: string | null; onPick: (e: ComputerEntry) => void }) {
  if (entries.length === 0) return null;
  return (
    <div className="flex flex-col gap-1" data-computer-menu>
      <Separator />
      <div className="px-2 pt-1 text-[11px] uppercase tracking-wide text-muted-foreground">Computers</div>
      <Button variant="secondary" className="h-auto justify-start py-1.5" role="menuitemradio" aria-checked="true" data-computer="this" disabled>
        <Monitor />
        <span className="flex min-w-0 flex-col items-start">
          <span className="truncate">{here}</span>
          <span className="flex items-center gap-1 text-[11px] text-muted-foreground"><Check className="size-3" /> This computer</span>
        </span>
      </Button>
      {entries.map((c) => (
        <Button key={c.id} variant="ghost" className="h-auto justify-start py-1.5" role="menuitemradio" aria-checked="false" data-computer={c.id} data-computer-open={c.canOpen || undefined}
          disabled={!c.canOpen || busy !== null} title={c.note ?? `Open ${c.name}'s desktop`} aria-label={`${c.name} (${c.status.text})${c.note ? `: ${c.note}` : ""}`} onClick={() => onPick(c)}>
          <Monitor />
          <span className="flex min-w-0 flex-col items-start">
            <span className="truncate">{c.name}{busy === c.id ? " …" : ""}</span>
            {c.note && <span className="text-[11px] text-muted-foreground" data-computer-note>{c.note}</span>}
            {c.hint && <span className="text-[11px] text-muted-foreground" data-computer-hint>{c.hint}</span>}
          </span>
          <span className={`ml-auto text-xs ${DOT[c.status.tone]}`} aria-hidden>● <span className="text-muted-foreground">{c.status.text}</span></span>
        </Button>
      ))}
      {error && <p className="px-2 text-xs text-danger" role="alert" data-computer-error>{error}</p>}
    </div>
  );
}

/** PAIR-FIX-1: what the other computer's page may do in its frame: run as itself, but never send this whole window to another address. */
export const FRAME_MAY = "allow-scripts allow-same-origin allow-forms allow-popups allow-popups-to-escape-sandbox allow-modals allow-downloads";

/** The other computer's desktop, full-screen in this window, with "Back to <this computer>" always on top. PAIR-FIX-1: an opening
 *  that did not work says so within `waitMs`, with "Try again" and "Back to this computer"; it never stays on "Loading...". */
export function RemoteDesktopView({ remote, here, phone, onBack, onRetry, retrying = false, error = null, waitMs = OPEN_WAIT_MS, initial }: {
  remote: RemoteDesktop; here: string; phone: boolean; onBack: () => void; onRetry?: () => void; retrying?: boolean;
  /** Why the last "Try again" was refused. */
  error?: string | null;
  waitMs?: number;
  /** Tests: the first paint's state. */
  initial?: { state?: FarState; loaded?: boolean; late?: boolean };
}) {
  const frame = useRef<HTMLIFrameElement>(null);
  const [state, setState] = useState<FarState | null>(initial?.state ?? null);
  const [loaded, setLoaded] = useState(initial?.loaded ?? false);
  const [late, setLate] = useState(initial?.late ?? false);
  const [quiet, setQuiet] = useState(false);
  useEffect(() => {
    const on = (ev: MessageEvent) => {
      const s = farState(ev, frame.current?.contentWindow, remote.url);
      if (s) setState(s);
    };
    window.addEventListener("message", on);
    const t = setTimeout(() => setLate(true), waitMs);
    return () => {
      window.removeEventListener("message", on);
      clearTimeout(t);
    };
  }, [remote.url, waitMs]);
  const notice = openingNotice(remote.name, { state, tells: !!remote.tells, loaded, late });
  const again = onRetry && <Button size="sm" onClick={onRetry} disabled={retrying} data-remote-retry>{retrying ? "Trying…" : "Try again"}</Button>;
  return (
    <div className="fixed inset-0 z-[60] flex flex-col bg-background" role="region" aria-label={`${remote.name}'s desktop`} data-remote-desktop={remote.id} data-layout={phone ? "phone" : "desktop"}>
      <div className={`flex shrink-0 items-center gap-2 border-b bg-panel px-2 ${phone ? "h-12" : "h-9"}`}>
        <Button variant="secondary" size={phone ? "default" : "sm"} onClick={onBack} data-remote-back autoFocus>
          <ArrowLeft /> Back to {here}
        </Button>
        <span className="flex min-w-0 items-center gap-1.5 text-sm text-muted-foreground">
          <Monitor className="size-4 shrink-0" aria-hidden /> <span className="truncate">You are on <span className="font-medium text-foreground">{remote.name}</span></span>
        </span>
      </div>
      {notice?.kind === "note" && !quiet && (
        <div className="flex shrink-0 flex-wrap items-center gap-2 border-b bg-panel px-3 py-2 text-sm" role="status" data-remote-note>
          <span className="min-w-0 flex-1 basis-56">{error ?? notice.text}</span>
          {again}
          <Button size="sm" variant="ghost" onClick={() => setQuiet(true)} data-remote-note-close>Close</Button>
        </div>
      )}
      <div className="relative min-h-0 flex-1">
        <iframe ref={frame} src={remote.url} title={`${remote.name}'s desktop`} className="absolute inset-0 size-full border-0" sandbox={FRAME_MAY} allow="clipboard-write; fullscreen" referrerPolicy="no-referrer" onLoad={() => setLoaded(true)} data-remote-frame />
        {notice?.kind === "cover" && (
          <div className="absolute inset-0 grid place-items-center bg-background p-4" role="alert" data-remote-failed>
            <div className="flex max-w-md flex-col items-center gap-4 text-center text-sm">
              <p className="break-words">{error ?? notice.text}</p>
              <div className="flex flex-wrap justify-center gap-2">
                {again}
                <Button size="sm" variant="outline" onClick={onBack} data-remote-failed-back>Back to this computer</Button>
              </div>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}

/** How often the open Start menu reads the pairings again (their status dots). */
const REFRESH_MS = 5000;

/** SWITCH-1: the computer menu's state: the pairings (read only while Start is open: no call at page load), the desktop shown, and opening one. */
export function useComputerSwitch(api: PeersApi | undefined, menuOpen: boolean, onPersonChanged?: (cb: () => void) => () => void) {
  const [list, setList] = useState<PeerList | null>(null);
  const [remote, setRemote] = useState<RemoteDesktop | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  // A person without `os.peers.manage` is refused: no menu (null list), nothing said.
  const load = useCallback(() => api ? api.list().then(setList, () => setList(null)) : undefined, [api]);
  useEffect(() => {
    if (!menuOpen) return;
    setError(null);
    void load();
    const t = setInterval(() => void load(), REFRESH_MS);
    return () => clearInterval(t);
  }, [menuOpen, load]);
  // PAIR-FIX-1: the computer shown, for "Try again": a new one-time sign-in. An answer that comes after Back opens nothing.
  const shown = useRef<ComputerEntry | null>(null);
  const back = useCallback(() => { shown.current = null; setError(null); setRemote(null); }, []);
  // FAR-LOCK-1: the last picture of the person before goes with them (the desktop app builds its window anew as well; a phone has one).
  useEffect(() => onPersonChanged?.(back), [onPersonChanged, back]);
  const open = (c: ComputerEntry, done: () => void) => {
    if (!api?.open || !c.canOpen) return;
    shown.current = c;
    setBusy(c.id);
    setError(null);
    void openComputer(api, c).then((r) => {
      setBusy(null);
      if (shown.current !== c) return;
      if ("remote" in r) {
        setRemote(r.remote);
        done();
      } else setError(r.error);
    });
  };
  return { here: list?.name || "This computer", entries: api?.open ? computerEntries(list) : [], remote, busy, error, open, retry: () => { if (shown.current) open(shown.current, () => {}); }, back };
}
