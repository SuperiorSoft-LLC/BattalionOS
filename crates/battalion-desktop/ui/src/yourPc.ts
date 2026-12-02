// SPDX-License-Identifier: MPL-2.0
// PCREPO-4: "Your PC", the phone's paired PC as an Armory source. The words and the pure pieces of the panel (Armory.tsx YourPc).
import type { Catalog } from "./os";

/** One paired PC as the host last saw it (`os_pc_sources`, and `os_catalog` `pc`). */
export interface PcListing {
  id: string;
  name: string;
  source: string;
  online: boolean;
  /** The PC said this phone is no longer paired. */
  unpaired: boolean;
  lastSeenMs?: number | null;
  error?: string | null;
  /** The list shown is the last saved one. */
  stale?: boolean;
}
export interface PcSourcesInfo {
  sources: PcListing[];
  autoUpdate: boolean;
  /** pcRepo.pollMinutes: how often the foreground shell asks each PC (15 by default). */
  pollMinutes: number;
}

export const PC_OFFLINE = "Your PC is offline";
export const PC_INTRO = "Apps from your own PC (its My apps), sent straight to this phone over your Wi-Fi or Tailscale. Only apps signed by your PC are shown, and every install is checked before it runs.";
export const PC_HOW = "On the PC: Settings > Your phone > Pair a phone. Paste the text under its QR code here.";
/** PCREPO-5: the same, where the phone can scan (Android). */
export const PC_HOW_SCAN = "On the PC: Settings > Your phone > Pair a phone. Scan its QR code (here or with the camera app), or paste the text under it.";

/** A pasted text that can be a pairing code (the host checks it fully). */
export const looksLikePair = (t: string): boolean => t.trim().startsWith("battalion://pair?");

const time = (ms: number): string => new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });

/** The status line under the PC's name. */
export function pcStatusText(p: PcListing): string {
  if (p.unpaired) return "This phone is no longer paired. Pair it again from the PC.";
  const seen = p.lastSeenMs ? `, last seen ${time(p.lastSeenMs)}` : "";
  if (p.online && !p.stale) return `Online${seen}`;
  if (!p.online && (p.stale || p.lastSeenMs || p.error)) return `${PC_OFFLINE}${seen}`;
  return "Not checked yet";
}

/** The ids of the apps the catalog lists from this PC. */
export const pcAppIds = (c: Catalog | null | undefined, source: string): string[] => (c?.apps ?? []).filter((a) => a.source === source).map((a) => a.id);

/** The words of the confirm before a new app from the PC is installed (a new app always asks). */
export const pcInstallText = (app: string, version: string | null | undefined, pc: string): string =>
  `Install ${app}${version ? ` ${version}` : ""} from ${pc}? It is signed by ${pc}'s key and checked before it runs.`;
