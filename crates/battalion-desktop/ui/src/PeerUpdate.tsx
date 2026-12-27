// SPDX-License-Identifier: MPL-2.0
// PEER-UPDATE-1 (docs/pairing.md section 14): on a paired computer's row, the versions it runs and Update / Install when this computer
// has a newer one for it. The owner confirms first; then the row shows the progress and how it ended (peerUpdates.ts holds the words).
import { useCallback, useEffect, useRef, useState } from "react";
import { Button, ConfirmBlock } from "../kit";
import { actionLabel, actions, bring, confirmText, hint, running, SHOWN_APPS, updateRefusal, versionsText, type UpdateAction, type UpdateCall, type UpdateJob, type UpdateState } from "./peerUpdates";

export function PeerUpdate({ id, name, call, everyMs = 1000, initial }: {
  id: string;
  name: string;
  call: UpdateCall;
  everyMs?: number;
  /** Tests: the first paint's state. */
  initial?: { state?: UpdateState; confirm?: UpdateAction; error?: string };
}) {
  const [state, setState] = useState<UpdateState | null>(initial?.state ?? null);
  const [confirm, setConfirm] = useState<UpdateAction | null>(initial?.confirm ?? null);
  const [error, setError] = useState<string | null>(initial?.error ?? null);
  const [checking, setChecking] = useState(false);
  const alive = useRef(true);
  const read = useCallback(async (check: boolean) => {
    if (check) setChecking(true);
    try {
      const s = (await call(id, "state", { apps: SHOWN_APPS.map((a) => a.id), check })) as UpdateState;
      if (alive.current) (setState(s), setError(null));
    } catch (e) {
      if (alive.current) setError(updateRefusal(name, e));
    } finally {
      if (check && alive.current) setChecking(false);
    }
  }, [call, id, name]);
  useEffect(() => {
    alive.current = true;
    if (!initial) void read(true);
    return () => void (alive.current = false);
  }, [initial, read]);
  // An update running since before this page was opened (or started in the setup sheet) is followed here too.
  const busy = running(state?.job);
  const own = useRef(false);
  useEffect(() => {
    if (!busy || own.current || initial) return;
    const t = setInterval(() => void read(false), everyMs);
    return () => clearInterval(t);
  }, [busy, read, everyMs, initial]);
  const go = async (a: UpdateAction) => {
    setConfirm(null);
    setError(null);
    own.current = true;
    // How the last one ended is old news now.
    setState((x) => ({ ...x, job: null }));
    const onJob = (job: UpdateJob) => alive.current && setState((s) => ({ ...s, job }));
    try {
      await bring(call, id, a.app, onJob, everyMs);
    } catch (e) {
      // A failed job says it itself, below; anything else is said here.
      if (alive.current) setError(updateRefusal(name, e));
    }
    own.current = false;
    if (alive.current) await read(true);
  };
  const job = state?.job;
  const shown = state ? hint(name, state) : null;
  return (
    <div className="flex flex-col gap-2 rounded-md bg-muted/40 p-2 text-sm" data-peer-update={id}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="min-w-0 break-words" data-peer-versions>
          {!state ? (error ? "Version not known" : "Reading its version…") : state.old ? "Older BattalionOS" : state.away ? `${name} restarts…` : versionsText(state)}
        </span>
        {!busy && !confirm && (
          <span className="flex flex-wrap gap-1">
            {state && actions(state).map((a) => (
              <Button key={a.app ?? "os"} size="sm" disabled={checking} data-peer-update-go={a.app ?? "os"} onClick={() => setConfirm(a)}>{actionLabel(a)}</Button>
            ))}
            <Button size="sm" variant="outline" disabled={checking} data-peer-update-check aria-label={`Check ${name} for updates`} onClick={() => void read(true)}>{checking ? "Checking…" : "Check for updates"}</Button>
          </span>
        )}
      </div>
      {shown && <p className="text-xs text-muted-foreground" data-peer-update-hint>{shown}</p>}
      {state?.command && <code className="max-w-full select-all break-all rounded bg-muted p-2 text-xs" data-peer-update-command>{state.command}</code>}
      {confirm && (
        <ConfirmBlock label={actionLabel(confirm)} confirm={confirm.from ? "Update" : "Install"} onCancel={() => setConfirm(null)} onConfirm={() => void go(confirm)}
          text={<span data-peer-update-confirm>{confirmText(name, confirm)}</span>} />
      )}
      {job && running(job) && <JobProgress job={job} />}
      {job?.step === "done" && <p className="text-ok" role="status" data-peer-update-done>{job.text}</p>}
      {job?.step === "failed" && <p className={job.rolledBack ? "text-warn" : "text-danger"} role="alert" data-peer-update-failed>{job.text}</p>}
      {error && error !== job?.text && <p className="text-danger" role="alert" data-peer-update-error>{error}</p>}
    </div>
  );
}

/** What is going on, with a bar while the size is known. */
export function JobProgress({ job }: { job: UpdateJob }) {
  return (
    <div className="flex flex-col gap-1" data-peer-update-job={job.step}>
      <p className="text-muted-foreground" role="status">{job.text}{job.percent !== null && ` ${job.percent}%`}</p>
      <div className="h-1.5 w-full overflow-hidden rounded-full bg-muted" role="progressbar" aria-label={`${job.name} ${job.version}`} aria-valuemin={0} aria-valuemax={100} {...(job.percent !== null ? { "aria-valuenow": job.percent } : {})}>
        <div className={`h-full rounded-full bg-primary ${job.percent === null ? "w-1/3 animate-pulse" : ""}`} style={job.percent === null ? undefined : { width: `${job.percent}%` }} />
      </div>
    </div>
  );
}
