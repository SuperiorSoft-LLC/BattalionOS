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
  /** SWITCH-1: this side dials it (its address is known), so its desktop can be opened from here (`os_peer_open`). */
  direct?: boolean;
  /** SWITCH-2: it dials this computer (no address for it here, e.g. behind NAT), and its desktop opens through the pairing link,
   *  served by this computer's own gateway. */
  tunnel?: boolean;
}

/** SWITCH-1 `os_peer_open`: the address that opens that computer's desktop, signed in once (`<its url>/?ticket=<ticket>`). */
export interface PeerOpen {
  url: string;
  name: string;
  expiresAt: number | null;
  /** SWITCH-2: the desktop travels the pairing link (`url` is on this computer's own gateway). */
  tunnel?: boolean;
  /** PAIR-FIX-1: that desktop tells the window around it when it is up, or why it is not. */
  tellsState?: boolean;
}

/** `os_peer_list`. */
export interface PeerList {
  peers: PeerRow[];
  pairingUntil: number | null;
  capabilities: { id: string; available: boolean; onWhenMissing?: boolean }[];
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

/** BUG-HUNT-2: any try with a code ends it, a mistyped one too. `until` is the code this computer waits with now (`pairingUntil`);
 *  `waited`: it was seen waiting with this one (an answer from before the code was made does not count). */
export const codeSpent = (offer: PairOffer, until: number | null, waited: boolean): boolean => waited && until !== offer.expiresAt;

/** What "Add a computer" sends: the link, or the address and the code. */
export type PeerTarget = { link: string } | { url: string; code: string };

export interface PeersApi {
  list(): Promise<PeerList>;
  start(url?: string): Promise<PairOffer>;
  cancel(): Promise<void>;
  add(target: PeerTarget, allowWrite: boolean): Promise<PeerRow>;
  set(id: string, patch: { name?: string; grants?: Record<string, { on: boolean; write: boolean }> }): Promise<PeerRow>;
  remove(id: string): Promise<{ removed: boolean; secretRemoved: boolean }>;
  /** SWITCH-1: open that computer's own desktop (a one-time sign-in over the pairing link). */
  open?(id: string): Promise<PeerOpen>;
  /** SERVER-SETUP-1: one step of getting that computer ready for a job (`os_peer_setup`; sitesSetup.ts says what "sites" needs). */
  setup?(id: string, step: "check" | "install" | "grant" | "call", fields?: Record<string, unknown>): Promise<unknown>;
  /** PEER-UPDATE-1: what that computer runs and what is newer here (`state`), or send it an update (`start`): peerUpdates.ts. */
  update?(id: string, step: "state" | "start", fields?: Record<string, unknown>): Promise<unknown>;
  /** SERVER-KIT-1: "Add a server" over SSH (`os_server_setup`; serverAdd.ts). Refused where the host does not do it (a browser, a phone). */
  server?: import("./serverAdd").ServerSetupCall;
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

/** SWITCH-1: whether this computer lets that one open its desktop (the `desktop` grant). SEC-LAND-1: the host's list says how each
 *  grant counts here (off until turned on, on a desktop or phone); a row it leaves out is never shown as on. */
export function allowsDesktop(p: PeerRow): boolean {
  return p.grants?.desktop?.on ?? false;
}

/** SWITCH-1: the grants patch for "Can open this desktop" on or off. */
export function desktopPatch(on: boolean): Record<string, { on: boolean; write: boolean }> {
  return { desktop: { on, write: false } };
}

/** SERVER-SETUP-1: whether this computer lets that one set it up ("Can set this computer up", the `setup` grant). */
export function allowsSetup(p: PeerRow): boolean {
  return p.grants?.setup?.on ?? false;
}

/** SERVER-SETUP-1: the grants patch for "Can set this computer up" on or off. */
export function setupPatch(on: boolean): Record<string, { on: boolean; write: boolean }> {
  return { setup: { on, write: false } };
}

/** PEER-UPDATE-1: whether this computer lets that one update it ("Can update this computer", the `update` grant). */
export function allowsUpdate(p: PeerRow): boolean {
  return p.grants?.update?.on ?? false;
}

/** PEER-UPDATE-1: the grants patch for "Can update this computer" on or off. */
export function updatePatch(on: boolean): Record<string, { on: boolean; write: boolean }> {
  return { update: { on, write: false } };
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
