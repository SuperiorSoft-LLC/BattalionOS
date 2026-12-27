// SPDX-License-Identifier: MPL-2.0
// SERVER-SETUP-1 (docs/pairing.md section 13): the "Set up this server for sites" sheet of a paired computer's row. It reads the
// server's state, and on "Set up": installs Services there (sent from this computer, else from its catalogs), asks the owner before it turns on `services` for this
// computer, asks Services there whether Docker answers, and shows the checklist in plain words (sitesSetup.ts).
import { useCallback, useEffect, useState } from "react";
import { Check, CircleAlert, CircleDashed, CircleX } from "lucide-react";
import { Button, ConfirmBlock } from "../kit";
import { JobProgress } from "./PeerUpdate";
import type { UpdateCall, UpdateJob } from "./peerUpdates";
import { allowSites, inspect, ready, setUpSites, setupRefusal, SITES, type Item, type SetupCall, type SetupCheck } from "./sitesSetup";

type Phase = "reading" | "idle" | "installing" | "confirm" | "granting";

export function ServerSetup({ id, name, url, call, update, onInstalled, onClose, initial }: {
  id: string;
  name: string;
  /** The pairing's address (known on the side that dials). */
  url: string | null;
  call: SetupCall;
  /** PEER-UPDATE-1: sends Services from this computer's catalogs. */
  update?: UpdateCall;
  /** The app is there now (the computer's row shows its version). */
  onInstalled?: () => void;
  onClose: () => void;
  /** Tests: the first paint's state. */
  initial?: { check: SetupCheck; items: Item[]; phase?: Phase; error?: string | null };
}) {
  const [state, setState] = useState<{ check: SetupCheck; items: Item[] } | null>(initial ?? null);
  const [phase, setPhase] = useState<Phase>(initial?.phase ?? (initial ? "idle" : "reading"));
  const [error, setError] = useState<string | null>(initial?.error ?? null);
  const [job, setJob] = useState<UpdateJob | null>(null);
  const read = useCallback(async () => {
    setPhase("reading");
    try {
      const s = await inspect(call, id, name, url);
      setState(s);
      setError(null);
      return s;
    } catch (e) {
      setError(setupRefusal(name, e));
      return null;
    } finally {
      setPhase((p) => (p === "reading" ? "idle" : p));
    }
  }, [call, id, name, url]);
  useEffect(() => {
    if (!initial) void read();
  }, [initial, read]);
  const setUp = async () => {
    if (!state) return;
    setError(null);
    try {
      setPhase("installing");
      setJob(null);
      const s = await setUpSites(call, id, name, url, state.check, update, setJob, onInstalled);
      setState(s.state);
      if (!s.ask) onInstalled?.();
      setPhase(s.ask ? "confirm" : "idle");
    } catch (e) {
      setError(setupRefusal(name, e));
      setPhase("idle");
      onInstalled?.(); // the row says how far it came
    }
  };
  const allow = async () => {
    setPhase("granting");
    try {
      await allowSites(call, id, state?.check.publicUrl || url, state?.check.publicAddresses);
      setPhase("idle");
      await read();
      onInstalled?.();
    } catch (e) {
      setError(setupRefusal(name, e));
      setPhase("idle");
      onInstalled?.(); // the row says how far it came
    }
  };
  const items = state?.items ?? [];
  const done = state && ready(items);
  const busy = phase === "reading" || phase === "installing" || phase === "granting";
  return (
    <div className="flex flex-col gap-3 rounded-lg border bg-card p-3" role="dialog" aria-label={`Set up ${name} for sites`} data-server-setup={id}>
      <p className="text-sm font-medium">Set up {name} for sites</p>
      {!state && phase === "reading" && <p className="text-sm text-muted-foreground" role="status">Asking {name}…</p>}
      {state && (
        <ul className="flex flex-col gap-1.5" role="list" aria-label="Checklist" data-server-setup-list>
          {items.map((i) => (
            <li key={i.key} className="flex items-start gap-2 text-sm" data-setup-item={i.key} data-setup-state={i.state}>
              <ItemIcon state={i.state} />
              <span>{i.text}</span>
            </li>
          ))}
        </ul>
      )}
      {phase === "installing" && (
        <div className="text-sm" data-server-setup-busy>
          {job ? <JobProgress job={job} /> : <p className="text-muted-foreground" role="status">Installing {SITES.appName} on {name}…</p>}
        </div>
      )}
      {phase === "confirm" && (
        <ConfirmBlock label={`Let this computer manage sites on ${name}`} confirm="Allow" onCancel={() => setPhase("idle")} onConfirm={() => void allow()}
          text={<span data-server-setup-confirm>Let this computer manage sites on {name}? {name} turns on {SITES.appName} for this computer, with changes: from here you create, update and remove its sites and services. Its sites are served to the internet: {SITES.appName}' edge there opens ports {SITES.ports.join(" and ")} and gets HTTPS certificates automatically. You can turn it off on {name} (Settings &gt; Paired computers).</span>} />
      )}
      {done && <p className="text-sm text-ok" role="status" data-server-setup-ready>{name} is ready for sites. Open {SITES.appName} on this computer and pick {name} to make a New site.</p>}
      <div className="flex flex-wrap gap-2">
        {state && !done && phase !== "confirm" && (
          <Button size="sm" disabled={busy} onClick={() => void setUp()} data-server-setup-go>{busy && phase !== "reading" ? "Working…" : "Set up"}</Button>
        )}
        <Button size="sm" variant="outline" disabled={busy} onClick={() => void read()} data-server-setup-recheck>Check again</Button>
        <Button size="sm" variant="ghost" onClick={onClose} data-server-setup-close>Close</Button>
      </div>
      {error && <p className="text-sm text-danger" role="alert" data-server-setup-error>{error}</p>}
    </div>
  );
}

function ItemIcon({ state }: { state: Item["state"] }) {
  const cls = "mt-0.5 size-4 shrink-0";
  switch (state) {
    case "ok":
      return <Check className={`${cls} text-ok`} aria-label="Done" />;
    case "warn":
      return <CircleAlert className={`${cls} text-warn`} aria-label="Note" />;
    case "fail":
      return <CircleX className={`${cls} text-danger`} aria-label="Missing" />;
    default:
      return <CircleDashed className={`${cls} text-muted-foreground`} aria-label="To do" />;
  }
}
