// SPDX-License-Identifier: MPL-2.0
// PEER-UPDATE-1 (docs/pairing.md section 14): what a paired computer runs, what this computer has that is newer, and the update the
// owner starts from here. The one call is `os_peer_update` (`state` / `start`); the words of a running update come from the host.

import { errorCode, errorText } from "./peers";
import { SITES } from "./sites";

export type UpdateCall = (id: string, step: "state" | "start", fields?: Record<string, unknown>) => Promise<unknown>;

/** A running or ended update (peerupdate/near.rs `Job`). */
export interface UpdateJob {
  what: { kind: "os" } | { kind: "app"; app: string };
  name: string;
  version: string;
  step: "downloading" | "sending" | "applying" | "done" | "failed";
  percent: number | null;
  text: string;
  rolledBack: boolean;
}

/** `os_peer_update {step: "state"}`. */
export interface UpdateState {
  /** It runs a BattalionOS from before this: `command` updates it, once, by hand. */
  old?: boolean;
  /** It restarts while an update is applied. */
  away?: boolean;
  version?: string | null;
  platform?: string | null;
  /** It takes BattalionOS updates from here. */
  canUpdate?: boolean;
  /** Why not: `installer` (run the server installer once), `image` (a container image), `self` (its own updater). */
  how?: "installer" | "image" | "self";
  command?: string | null;
  offer?: { version: string; notes?: string } | null;
  /** What of this computer's update sources could not be used. */
  note?: string | null;
  apps?: { id: string; installed: boolean; version?: string | null; offer?: { version: string; name: string } | null }[];
  job?: UpdateJob | null;
}

/** The apps whose version the row shows: what makes a server a server for sites. */
export const SHOWN_APPS = [{ id: SITES.app, name: SITES.appName }] as const;

export const running = (j: UpdateJob | null | undefined): boolean => !!j && j.step !== "done" && j.step !== "failed";

/** "BattalionOS 0.2.22 · Services 0.5.0" (an app that is not there is left out; the setup sheet installs it). */
export function versionsText(s: UpdateState): string {
  const apps = SHOWN_APPS.flatMap((a) => {
    const there = s.apps?.find((x) => x.id === a.id && x.installed);
    return there ? [`${a.name}${there.version ? ` ${there.version}` : ""}`] : [];
  });
  return [`BattalionOS ${s.version || "(version not known)"}`, ...apps].join(" · ");
}

/** One thing the owner can do now: update the OS, or update / install an app. */
export interface UpdateAction {
  /** Absent: BattalionOS. */
  app?: string;
  name: string;
  from: string | null;
  version: string;
}

export function actions(s: UpdateState): UpdateAction[] {
  if (s.old || s.away) return [];
  const out: UpdateAction[] = [];
  if (s.offer && s.canUpdate) out.push({ name: "BattalionOS", from: s.version ?? null, version: s.offer.version });
  for (const a of s.apps ?? []) if (a.offer) out.push({ app: a.id, name: a.offer.name, from: a.installed ? a.version ?? null : null, version: a.offer.version });
  return out;
}

export const actionLabel = (a: UpdateAction): string => `${a.from ? "Update" : "Install"} ${a.name} ${a.version}`;

/** What the owner agrees to before anything is sent. */
export function confirmText(peer: string, a: UpdateAction): string {
  const what = a.from ? `Update ${a.name} on ${peer} from ${a.from} to ${a.version}?` : `Install ${a.name} ${a.version} on ${peer}?`;
  if (a.app) return `${what} This computer sends the signed package and ${peer} checks it before it installs it.`;
  return `${what} ${peer} checks the signed package, backs up its data and restarts BattalionOS. If the new version does not work, it goes back to ${a.from ?? "the version before"} with its data by itself. Sites keep running meanwhile. Afterwards its keystore is locked until you unlock it there.`;
}

/** The sentence under the versions when there is nothing to press: why, in plain words. */
export function hint(peer: string, s: UpdateState): string | null {
  if (s.old) return `${peer} runs an older BattalionOS that cannot be updated from here yet. Run this once on ${peer}; after that, updates come from this computer:`;
  if (s.away || running(s.job)) return null;
  if (!s.canUpdate && s.how === "installer") return `${peer} needs its installer run once before it can be updated from here. Run this on ${peer}:`;
  if (s.offer && !s.canUpdate) return `BattalionOS ${s.offer.version} is out. ${peer} updates with its server image, not from here.`;
  if (actions(s).length) return null;
  return s.canUpdate ? (s.note ? `No newer version found. ${s.note}` : "Up to date.") : null;
}

/** A refusal in plain words. */
export function updateRefusal(peer: string, e: unknown): string {
  const text = errorText(e).replace(/\s*\[[a-z_]+\]\s*$/, "");
  switch (errorCode(e)) {
    case "permission":
      return `${peer} does not let this computer update it. Its owner turns that on there: Settings > Paired computers > Can update this computer.`;
    case "unreachable":
    case "timeout":
      return `${peer} did not answer. Check that it is on and its link is Online, then try again.`;
    default:
      return text;
  }
}

const pause = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/** Send `app` (or BattalionOS) and wait for the end; each new state goes to `onJob`. Throws the host's sentence when it failed. */
export async function bring(call: UpdateCall, id: string, app: string | undefined, onJob: (j: UpdateJob) => void, everyMs = 1000): Promise<UpdateJob> {
  let job = ((await call(id, "start", app ? { app } : {})) as { job: UpdateJob }).job;
  onJob(job);
  while (running(job)) {
    await pause(everyMs);
    const s = (await call(id, "state", {})) as UpdateState;
    if (!s.job) throw new Error("the update is not known on this computer any more");
    job = s.job;
    onJob(job);
  }
  if (job.step === "failed") throw new Error(job.text);
  return job;
}
