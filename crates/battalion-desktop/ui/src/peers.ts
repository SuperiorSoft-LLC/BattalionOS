// SPDX-License-Identifier: MPL-2.0
// PAIR-4 (docs/pairing.md section 2): Settings > Paired computers. The shapes `os_peer_*` answer (PAIR-1/2) and the plain rules the
// card applies: the status line, the "last seen" text, the refusal texts (a locked keystore, a refused code), and whether the
// signed-in person may manage pairings at all (`os.peers.manage`, owner only by default). No new OS command: every call is one of
// os_peer_pair_start / _pair_cancel / _add / _list / _set / _remove.

/** A link's status from the link table (PAIR-2): never a probe. */
export type PeerStatus = "online" | "offline" | "connecting" | "locked" | "unpaired";

/** One pairing as `os_peer_list` / `os_peer_add` / `os_peer_set` answer it (peers.rs `PeerView` plus `status`). */
export interface PeerRow {
  id: string;
  name: string;
  remoteName: string;
  side: "dialer" | "listener";
  url: string | null;
  grants: Record<string, { on: boolean; write: boolean }>;
  pairedAt: number;
  lastSeen: number | null;
  status?: PeerStatus;
}

/** `os_peer_list`. */
export interface PeerList {
  peers: PeerRow[];
  pairingUntil: number | null;
  capabilities: { id: string; available: boolean }[];
  name: string;
}

/** `os_peer_pair_start`: `link` is null when this computer knows no address the other one can dial (code only). */
export interface PairOffer {
  code: string;
  expiresAt: number;
  url: string | null;
  link: string | null;
  name: string;
}

/** What "Add a computer" sends: the link, or the address and the code. */
export type PeerTarget = { link: string } | { url: string; code: string };

export interface PeersApi {
  list(): Promise<PeerList>;
  start(url?: string): Promise<PairOffer>;
  cancel(): Promise<void>;
  add(target: PeerTarget, allowWrite: boolean): Promise<PeerRow>;
  set(id: string, patch: { name?: string; grants?: Record<string, { on: boolean; write: boolean }> }): Promise<PeerRow>;
  remove(id: string): Promise<{ removed: boolean; secretRemoved: boolean }>;
}

/** The `[code]` an OS refusal ends with (peers.rs `PeerError` prints "text [code]"), or null. */
export function errorCode(e: unknown): string | null {
  const m = /\[([a-z_]+)\]\s*$/.exec(errorText(e));
  return m?.[1] ?? null;
}

/** The text of a refusal, whatever shape the host threw. */
export function errorText(e: unknown): string {
  if (e && typeof e === "object" && "message" in e) return String((e as { message: unknown }).message);
  return String(e);
}

/** The host refused because this person's role does not hold `os.peers.manage` (access.rs `Denied::NoRight`). */
export function isNoRight(e: unknown): boolean {
  return /needs the right os\.peers\.manage/.test(errorText(e));
}

/** The words the card shows for a refusal: the keystore and code cases in plain words, else the host's own text. */
export function refusalText(e: unknown): string {
  switch (errorCode(e)) {
    case "locked":
      return "The keystore is locked. Unlock it (Settings > Keystore) and pair again: the pairing secret is kept there.";
    case "no_vault":
      return "This computer has no keystore yet. Create it (Settings > Keystore) and pair again: the pairing secret is kept there.";
    case "pair_refused":
      return `The other computer refused the code: ${errorText(e).replace(/\s*\[pair_refused\]\s*$/, "")}`;
    case "unreachable":
      return "The other computer did not answer. Check the address and that it is on, then try again.";
    default:
      return errorText(e).replace(/\s*\[[a-z_]+\]\s*$/, "");
  }
}

/** The status word and its dot colour. */
export function statusView(s: PeerStatus | undefined): { text: string; tone: "green" | "neutral" | "amber" | "red" } {
  switch (s) {
    case "online":
      return { text: "Online", tone: "green" };
    case "connecting":
      return { text: "Connecting…", tone: "amber" };
    case "locked":
      return { text: "Keystore locked", tone: "amber" };
    case "unpaired":
      return { text: "Unpaired on the other side", tone: "red" };
    default:
      return { text: "Offline", tone: "neutral" };
  }
}

/** "Last seen" for a row: "now" while online, else a relative time, "never" without one. */
export function lastSeenText(p: Pick<PeerRow, "lastSeen" | "status">, now: number): string {
  if (p.status === "online") return "now";
  if (!p.lastSeen) return "never";
  const s = Math.max(0, Math.floor((now - p.lastSeen) / 1000));
  if (s < 60) return "just now";
  const m = Math.floor(s / 60);
  if (m < 60) return `${m} min ago`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h} h ago`;
  return new Date(p.lastSeen).toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });
}

/** Whether the files grant lets the other computer change things here ("Allow changes"). */
export function allowsChanges(p: PeerRow): boolean {
  const g = p.grants?.files;
  return !!g && g.on && g.write;
}

/** The grants patch for "Allow changes" on or off (files stay on: browsing is the point of pairing). */
export function changesPatch(write: boolean): Record<string, { on: boolean; write: boolean }> {
  return { files: { on: true, write } };
}

/**
 * What "Add a computer" will send, from what the person typed: a `battalion://peer?…` link, or an address and a code. Null when
 * neither is complete. The host checks the link itself; this only picks which form to send and shows the address to confirm.
 */
export function parseTarget(linkOrUrl: string, code: string): { target: PeerTarget; url: string; name?: string } | null {
  const t = linkOrUrl.trim();
  if (t.startsWith("battalion://peer")) {
    const q = t.indexOf("?");
    const params = new URLSearchParams(q >= 0 ? t.slice(q + 1) : "");
    const e = params.get("e"), k = params.get("k");
    if (!e || !k) return null;
    // `n`: the listener's own name, carried by the link so the confirm can name it before pairing (the url form cannot).
    const name = params.get("n")?.trim();
    return { target: { link: t }, url: e, ...(name ? { name } : {}) };
  }
  if (!/^https?:\/\/\S+$/.test(t) || !code.trim()) return null;
  return { target: { url: t, code: code.trim() }, url: t };
}

/**
 * The address the other computer can dial, from the page's own location: in a browser the shell is served by this OS, so its
 * origin is that address when it is https (or http on loopback, as the host allows). Undefined in the desktop window
 * (tauri:// origin) or on a plain http LAN address: the host then uses `peers.publicUrl`, else offers the code only.
 */
export function pageAddress(loc: { protocol: string; hostname: string; origin: string } | undefined = (globalThis as { location?: Location }).location): string | undefined {
  if (!loc) return undefined;
  if (loc.protocol === "https:") return loc.origin;
  if (loc.protocol === "http:" && ["127.0.0.1", "localhost", "[::1]", "::1"].includes(loc.hostname)) return loc.origin;
  return undefined;
}

/** The list order: online first, then by name. */
export function sortPeers(rows: PeerRow[]): PeerRow[] {
  const rank = (p: PeerRow) => (p.status === "online" ? 0 : 1);
  return [...rows].sort((a, b) => rank(a) - rank(b) || a.name.localeCompare(b.name));
}
