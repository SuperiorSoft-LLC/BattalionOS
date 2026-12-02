// SPDX-License-Identifier: MPL-2.0
// PCREPO-6: "New from your PC" notices and the foreground poll of the paired PCs. Pure pieces; App.tsx runs them.
import type { Catalog, InstalledApp } from "./os";
import { compareVersions } from "./store";

export interface PcNotice {
  /** `<id>@<version>`: one notice per version. */
  key: string;
  id: string;
  name: string;
  version: string;
  /** A new app always asks; an update asks only while pcRepo.autoUpdate is off. */
  kind: "new" | "update";
  pc: string;
}

export const PC_DEFAULT_POLL_MINUTES = 15;
/** How many doublings the wait grows by while the PC does not answer (15 min -> 30 -> 60 -> 60). */
export const PC_BACKOFF_STEPS = 2;
const MINUTE = 60_000;

/** The wait before the next ask: pollMinutes, doubled per failed ask in a row (up to PC_BACKOFF_STEPS times). */
export function pcPollDelayMs(pollMinutes: number | null | undefined, failures: number): number {
  const base = (pollMinutes && pollMinutes > 0 ? pollMinutes : PC_DEFAULT_POLL_MINUTES) * MINUTE;
  return base * 2 ** Math.min(Math.max(0, failures), PC_BACKOFF_STEPS);
}

/** True when every paired PC in the catalog read failed to answer (and at least one is paired). */
export const allPcsOffline = (c: Catalog | null | undefined): boolean => {
  const pcs = (c?.pc ?? []).filter((p) => !p.unpaired);
  return pcs.length > 0 && pcs.every((p) => !p.online);
};

/** The versions of the PC's apps the phone has not been told about: a new app, or (autoUpdate off) a newer version of an installed one. */
export function findPcNotices(catalog: Catalog | null | undefined, installed: InstalledApp[], seen: ReadonlySet<string>, autoUpdate: boolean): PcNotice[] {
  const out: PcNotice[] = [];
  for (const e of catalog?.apps ?? []) {
    if (!e.fromPc || !e.version || !e.compatible) continue;
    const key = `${e.id}@${e.version}`;
    if (seen.has(key)) continue;
    const have = installed.find((a) => a.id === e.id);
    const pc = catalog?.pc?.find((p) => p.source === e.source)?.name ?? "your PC";
    const name = e.name || e.id;
    if (!have) out.push({ key, id: e.id, name, version: e.version, kind: "new", pc });
    else if (!autoUpdate && compareVersions(e.version, have.version) > 0) out.push({ key, id: e.id, name, version: e.version, kind: "update", pc });
  }
  return out;
}

export const pcNoticeText = (n: PcNotice): string => `New from ${n.pc}: ${n.name} ${n.version}`;

const SEEN_KEY = "battalion.pcSeen";
export function loadSeen(store: Pick<Storage, "getItem"> = localStorage): Set<string> {
  try {
    const v = JSON.parse(store.getItem(SEEN_KEY) ?? "[]");
    return new Set(Array.isArray(v) ? v.filter((x) => typeof x === "string") : []);
  } catch {
    return new Set();
  }
}
export function saveSeen(s: ReadonlySet<string>, store: Pick<Storage, "setItem"> = localStorage): void {
  try {
    store.setItem(SEEN_KEY, JSON.stringify([...s].slice(-200)));
  } catch {
    /* a full or blocked store only means the notice may show again */
  }
}

/** What one ask of the PCs found. `offline`: every paired PC failed to answer (or the ask itself failed). */
export interface PcAsk {
  minutes?: number;
  offline: boolean;
}
/**
 * The foreground poll: asks now, then again after pollMinutes (longer while the PCs are offline). `now()` asks at once (the app came
 * back to the foreground, or the Your PC tab was opened) and restarts the wait. No timer runs after `stop()`.
 */
export function startPcPoll(ask: () => Promise<PcAsk>, timers: { set: (f: () => void, ms: number) => unknown; clear: (t: unknown) => void } = { set: (f, ms) => setTimeout(f, ms), clear: (t) => clearTimeout(t as ReturnType<typeof setTimeout>) }): { now(): void; stop(): void } {
  let timer: unknown;
  let failures = 0;
  let stopped = false;
  const run = async (): Promise<void> => {
    timers.clear(timer);
    let r: PcAsk;
    try {
      r = await ask();
    } catch {
      r = { offline: true };
    }
    if (stopped) return;
    failures = r.offline ? failures + 1 : 0;
    timer = timers.set(() => void run(), pcPollDelayMs(r.minutes, failures));
  };
  void run();
  return { now: () => void run(), stop: () => ((stopped = true), timers.clear(timer)) };
}

/** A tapped notice opens that app's entry in the Armory, on the Your PC tab. */
export const noticeTarget = (n: Pick<PcNotice, "id">): { tab: "pc"; page: string } => ({ tab: "pc", page: n.id });
/** Switching to a tab: the Your PC tab asks the PC again. */
export const tabSwitched = (tab: string, refresh: () => void): void => {
  if (tab === "pc") refresh();
};
