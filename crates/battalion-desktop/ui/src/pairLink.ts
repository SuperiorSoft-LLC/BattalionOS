// SPDX-License-Identifier: MPL-2.0
// PCREPO-5: a PC's pairing code reaching the phone without pasting: the `battalion://pair?v=1&...` deep link (the stock camera
// reads the PC's QR and opens BattalionOS) and the "Scan QR" button in Armory > Your PC (Google's code scanner, as os_scan_code).
// The Android host hands both to the shell page over one channel (`window.bosPair`, MainActivity.kt). Both are UNTRUSTED text:
// the host checks it (`os_pc_pair_check`, the same parse_pair as `os_pc_pair`) and the person confirms before anything pairs.
import { hostChannel, type HostChannel } from "./channel";
import { looksLikePair } from "./yourPc";

/** The channel the Android host gives the shell page (absent everywhere else). */
export type PairChannel = HostChannel;

export function pairChannel(w: unknown = typeof window === "undefined" ? undefined : window): PairChannel | null {
  return hostChannel("bosPair", w);
}

/** The longest text taken from a link or a scan (a real payload is well under 2 KB). */
export const MAX_PAIR_TEXT = 4096;

/** What the host says on `bosPair`. */
export type PairEvent = { ev: "pairLink"; text: string | null } | { ev: "scan"; ok: boolean; text: string | null; error?: string };

export function parsePairEvent(data: string): PairEvent | null {
  try {
    const o = JSON.parse(data) as { ev?: unknown; text?: unknown; ok?: unknown; error?: unknown };
    const text = typeof o?.text === "string" ? o.text : null;
    if (o?.ev === "pairLink") return { ev: "pairLink", text };
    if (o?.ev === "scan") return { ev: "scan", ok: o.ok === true, text, error: typeof o.error === "string" ? o.error : undefined };
    return null;
  } catch {
    return null;
  }
}

/** The person's next step for a text from a link or a scan: confirm (the host's checks passed), refused (with the reason), or
 *  nothing (a cancelled scan). This never pairs: pairing happens only from the confirm. */
export type PairOffer = { kind: "confirm"; text: string; name: string } | { kind: "refused"; error: string } | { kind: "none" };

export const NOT_A_PAIR_CODE = "This is not a BattalionOS pairing code. On the PC: Settings > Your phone > Pair a phone, then scan its QR code.";

/** Check `text` (untrusted) with the host's `check` (os_pc_pair_check) and turn it into the confirm, or the refusal. */
export async function offerOf(text: string | null | undefined, check: (payload: string) => Promise<{ name: string }>): Promise<PairOffer> {
  if (text == null || text.trim() === "") return { kind: "none" };
  const t = text.trim();
  if (t.length > MAX_PAIR_TEXT || !looksLikePair(t)) return { kind: "refused", error: NOT_A_PAIR_CODE };
  try {
    const { name } = await check(t);
    return { kind: "confirm", text: t, name: name || "your PC" };
  } catch (e) {
    return { kind: "refused", error: `This pairing code was refused: ${e instanceof Error ? e.message : String(e)}` };
  }
}

/** The confirm's words. */
export const pairConfirmText = (name: string): string => `Pair with ${name}? This phone gets the apps in ${name}'s My apps.`;

/** How long a scan may take before the shell stops waiting (the scanner is open on screen, so this only ends a lost answer). */
export const SCAN_WAIT_MS = 5 * 60_000;

/** The one listener of `bosPair`: deep links (at start and while running) go to `onLink`; `scan()` opens the scanner. */
export class PairBridge {
  private scanDone: ((r: { ok: boolean; text: string | null; error?: string }) => void) | null = null;
  private timer: ReturnType<typeof setTimeout> | undefined;

  constructor(private c: PairChannel, onLink: (text: string) => void) {
    c.onmessage = (e) => {
      const m = parsePairEvent(e.data);
      if (!m) return;
      if (m.ev === "pairLink") {
        if (m.text) onLink(m.text);
      } else this.finish({ ok: m.ok, text: m.text, error: m.error });
    };
    // The link that opened BattalionOS (if any) waits in the host until the shell asks.
    c.postMessage(JSON.stringify({ op: "hello" }));
  }

  private finish(r: { ok: boolean; text: string | null; error?: string }) {
    clearTimeout(this.timer);
    const d = this.scanDone;
    this.scanDone = null;
    d?.(r);
  }

  /** Open the code scanner (QR only). Resolves with the text, null when cancelled; rejects when the scanner is not available. */
  scan(waitMs: number = SCAN_WAIT_MS): Promise<string | null> {
    if (this.scanDone) this.finish({ ok: true, text: null });
    return new Promise((resolve, reject) => {
      this.scanDone = (r) => (r.ok ? resolve(r.text) : reject(new Error(r.error ?? "The code scanner is not available.")));
      this.timer = setTimeout(() => this.finish({ ok: true, text: null }), waitMs);
      this.c.postMessage(JSON.stringify({ op: "scan" }));
    });
  }
}
