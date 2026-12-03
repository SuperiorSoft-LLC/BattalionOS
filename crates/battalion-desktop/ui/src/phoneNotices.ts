// SPDX-License-Identifier: MPL-2.0
// PUSH-1: notices from the paired PC on this phone while BattalionOS is closed. The Android host fetches them in the background
// (PcNotices.kt: WorkManager every 15 minutes, or the opt-in "Check every minute" service) and shows them; this file is the
// shell's half of the `bosNotices` channel: the state for Armory > Your PC, the switch, the permission ask, and the route of a
// tapped notice (`pc:<appId>` opens Armory > Your PC on that app, `app:<id>[#route]` opens that app).
import { hostChannel, type HostChannel } from "./channel";

export function noticesChannel(w: unknown = typeof window === "undefined" ? undefined : window): HostChannel | null {
  return hostChannel("bosNotices", w);
}

/** What the host says about the background notices. */
export interface NoticesState {
  /** "Check every minute" (the foreground service) is on. */
  fast: boolean;
  /** Android lets BattalionOS show notices. */
  permitted: boolean;
  /** How often the background job asks the PC (pcRepo.noticeMinutes). */
  minutes: number;
  /** How often "Check every minute" asks (pcRepo.fastNoticeSeconds). */
  fastSeconds: number;
}

/** Where a tapped notice goes. */
export type NoticeRoute = { kind: "pc"; app: string | null } | { kind: "app"; id: string; route: string | null } | { kind: "approve"; rid: string } | { kind: "services"; rid: string } | { kind: "none" };

const ID = /^[a-z0-9][a-z0-9._-]{0,63}$/i;

/** The route of a tapped notice (untrusted text from the PC): anything not understood just opens BattalionOS. */
export function parseRoute(r: string | null | undefined): NoticeRoute {
  const t = (r ?? "").trim();
  if (t === "pc") return { kind: "pc", app: null };
  if (t.startsWith("pc:")) {
    const app = t.slice(3);
    return ID.test(app) ? { kind: "pc", app } : { kind: "pc", app: null };
  }
  // REMOTE-APPROVE-1: an install request of the PC: the approval sheet.
  if (t.startsWith("approve:")) {
    const rid = t.slice(8);
    if (/^[a-z0-9][a-z0-9-]{0,63}$/.test(rid)) return { kind: "approve", rid };
  }
  // CM-B8: a server change the PC asks this phone to approve: the plan sheet.
  if (t.startsWith("services:")) {
    const rid = t.slice(9);
    if (/^[A-Za-z0-9][A-Za-z0-9_.:-]{0,63}$/.test(rid)) return { kind: "services", rid };
  }
  if (t.startsWith("app:")) {
    const rest = t.slice(4);
    const hash = rest.indexOf("#");
    const id = hash < 0 ? rest : rest.slice(0, hash);
    if (ID.test(id)) return { kind: "app", id, route: hash < 0 ? null : rest.slice(hash + 1) || null };
  }
  return { kind: "none" };
}

export function parseNoticesEvent(data: string): { ev: "state"; state: NoticesState } | { ev: "open"; route: NoticeRoute } | null {
  try {
    const o = JSON.parse(data) as Record<string, unknown>;
    if (o?.ev === "state") {
      const n = (v: unknown, d: number) => (typeof v === "number" && v > 0 ? v : d);
      return { ev: "state", state: { fast: o.fast === true, permitted: o.permitted === true, minutes: n(o.minutes, 15), fastSeconds: n(o.fastSeconds, 60) } };
    }
    if (o?.ev === "open") return { ev: "open", route: parseRoute(typeof o.route === "string" ? o.route : null) };
    return null;
  } catch {
    return null;
  }
}

/** The words under the switch in Armory > Your PC. */
export function noticesText(s: NoticesState): string {
  const how = s.fast ? `BattalionOS checks your PC every ${s.fastSeconds} seconds and keeps a small notice in the status bar.` : `BattalionOS checks your PC for notices about every ${s.minutes} minutes, even while it is closed.`;
  return s.permitted ? how : `${how} Notifications are off for BattalionOS: allow them to see these.`;
}

/** The one listener of `bosNotices`. */
export class NoticesBridge {
  constructor(private c: HostChannel, onOpen: (r: NoticeRoute) => void, onState: (s: NoticesState) => void) {
    c.onmessage = (e) => {
      const m = parseNoticesEvent(e.data);
      if (m?.ev === "state") onState(m.state);
      else if (m?.ev === "open") onOpen(m.route);
    };
    // The route of a notice that opened BattalionOS waits in the host until the shell asks.
    c.postMessage(JSON.stringify({ op: "hello" }));
  }

  /** "Check every minute" on or off (on asks Android for the notification permission first, when needed). */
  fast(on: boolean): void {
    this.c.postMessage(JSON.stringify({ op: "fast", on }));
  }

  /** Ask Android to allow BattalionOS's notices (Android 13+; once). */
  permission(): void {
    this.c.postMessage(JSON.stringify({ op: "permission" }));
  }
}
