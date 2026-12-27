// SPDX-License-Identifier: MPL-2.0
// SWITCH-1 (docs/pairing.md section 10): the computer menu. "This computer" and each paired computer with its live status (the link
// table, never a probe); picking one opens THAT computer's own desktop full-screen in this window (its own Armory, apps, Files and
// Settings: the two OSes stay separate, nothing is mixed in), with an always-visible "Back to <this computer>". The rules here are
// plain functions so the menu and the tests read the same ones.

import { errorCode, errorText, sortPeers, statusView, type PeerList, type PeerRow, type PeersApi } from "./peers";
import { OPEN_WAIT_MS, within } from "./remoteReady";

/** One row of the computer menu. */
export interface ComputerEntry {
  id: string;
  name: string;
  /** The status words and dot colour (the same ones as Settings > Paired computers). */
  status: { text: string; tone: "green" | "neutral" | "amber" | "red" };
  /** Whether a click opens its desktop now. */
  canOpen: boolean;
  /** Why it cannot (shown under the name), or null. */
  note: string | null;
  /** SWITCH-2: how it opens, when that is worth saying ("Opens through the link"), or null. */
  hint: string | null;
}

/** SWITCH-2: the words under a computer whose desktop travels the pairing link. */
export const THROUGH_LINK = "Opens through the link";

/** Why a paired computer cannot be opened from here now, or null when it can. */
export function closedReason(p: PeerRow): string | null {
  if (p.status === "unpaired") return "Unpaired on the other side";
  // SWITCH-1 opens a computer this side dials (its address is known); SWITCH-2 opens one that dials this side through the link.
  // Neither (an older computer, or this one serves no tunnel): it cannot be opened from here.
  if (!p.direct && !p.tunnel) return "Not reachable directly yet";
  if (p.status === "locked") return "Unlock your keystore to connect";
  if (p.status !== "online") return "Offline";
  return null;
}

/** The menu's rows for the paired computers (online first, then by name). */
export function computerEntries(list: PeerList | null): ComputerEntry[] {
  if (!list) return [];
  return sortPeers(list.peers).map((p) => {
    const note = closedReason(p);
    const hint = note === null && !p.direct && p.tunnel ? THROUGH_LINK : null;
    return { id: p.id, name: p.name, status: statusView(p.status), canOpen: note === null, note, hint };
  });
}

/** The words for a refused open: the far side's grant, an offline link, the NAT case, else the host's text. */
export function openRefusal(e: unknown, name: string): string {
  switch (errorCode(e)) {
    case "permission":
      return `${name} does not let this computer open its desktop. On ${name}, turn on "Can open this desktop" in Settings > Paired computers.`;
    case "unreachable":
    case "timeout":
      return `${name} did not answer. Check that it is on and try again.`;
    case "unsupported":
      return `${name} runs an older BattalionOS. Update BattalionOS on ${name} to open it from here.`;
    case "not_reachable":
      return `${name} is not reachable directly from this computer yet.`;
    case "not_available":
      // SWITCH-2: the host's words say what is missing (Browser access on that computer, or a host name for the tunnel here).
      return errorText(e).replace(/\s*\[[a-z_]+\]\s*$/, "").replace(/\s*\[[a-z_]+\]\s*$/, "");
    default:
      return `Could not open ${name}: ${errorText(e).replace(/\s*\[[a-z_]+\]\s*$/, "")}`;
  }
}

/** The desktop being shown in place of this one. */
export interface RemoteDesktop {
  id: string;
  name: string;
  url: string;
  /** PAIR-FIX-1: its BattalionOS says how the opening went (older ones do not). */
  tells?: boolean;
}

/** FAR-LOCK-1: an `os://login-changed` that says another person signed in here: the computer the one before had open is not theirs. */
export const personChanged = (payload: unknown): boolean => (payload as { switched?: boolean } | null)?.switched === true;

/** Open computer `c`: the desktop to show (its address carries a one-time sign-in ticket), or the words for a refusal. Nothing is
 *  asked for a computer that cannot be opened now. */
export async function openComputer(api: Pick<PeersApi, "open">, c: ComputerEntry, waitMs = OPEN_WAIT_MS): Promise<{ remote: RemoteDesktop } | { error: string }> {
  if (!api.open || !c.canOpen) return { error: c.note ?? `${c.name} cannot be opened from here.` };
  try {
    const o = await within(api.open(c.id), waitMs, c.name);
    return { remote: { id: c.id, name: o.name || c.name, url: o.url, ...(o.tellsState ? { tells: true } : {}) } };
  } catch (e) {
    return { error: openRefusal(e, c.name) };
  }
}
