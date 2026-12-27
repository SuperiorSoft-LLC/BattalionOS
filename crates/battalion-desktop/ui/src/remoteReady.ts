// SPDX-License-Identifier: MPL-2.0
// PAIR-FIX-1 (docs/pairing.md section 10): a paired computer's desktop, shown in a frame, tells the window around it how it went,
// so an opening never stays on "Loading...". One small message each way round: the far page posts its state to its parent; the near
// view believes only its own frame, on the address it opened, and knows only the states below (no text of the far page is shown).

/** How long an opening may take before it says so and offers "Try again". */
export const OPEN_WAIT_MS = 10_000;

/** `ready`: the desktop is drawn. `sign_in`: it shows its sign-in page. `address`: its server refuses pages of this address. */
export type FarState = "ready" | "sign_in" | "address";
const STATES: readonly string[] = ["ready", "sign_in", "address"] satisfies FarState[];

/** Whether this page is shown inside another page. */
export function inFrame(): boolean {
  const w = globalThis.window as Window | undefined;
  return !!w && w.self !== w.top;
}

/** The desktop's own pages (index, sign-in, window, terminal) as the desktop app serves them, shown inside a page that is not one of
 *  its own: such a page draws nothing, so nobody can be led to click in it unseen. The desktop app also serves them with
 *  `frame-ancestors 'self'`; this is the second lock. A server's desktop in a paired computer's window is a web address: not this. */
export function framedByStranger(): boolean {
  if (!inFrame()) return false;
  const l = globalThis.location;
  return l.protocol === "tauri:" || l.hostname === "tauri.localhost";
}

/** The far page: tell the window around it. A page that is not in a frame tells nobody. */
export function tellAround(state: FarState): void {
  if (inFrame()) globalThis.window.parent.postMessage({ bosDesktop: state }, "*");
}

/** The near view: the state in `ev`, or null when it is not this frame's, not from the address opened, or not a state. */
export function farState(ev: { source: unknown; origin: string; data: unknown }, frame: unknown, url: string): FarState | null {
  if (!frame || ev.source !== frame) return null;
  try {
    if (new URL(url).origin !== ev.origin) return null;
  } catch {
    return null;
  }
  const s = (ev.data as { bosDesktop?: unknown } | null)?.bosDesktop;
  return typeof s === "string" && STATES.includes(s) ? (s as FarState) : null;
}

/** What the near view says over (`cover`) or above (`note`) the frame; null while there is nothing to say. `tells`: whether that
 *  computer's BattalionOS reports its state; `loaded`: whether its frame loaded a page at all; `late`: the wait is over. */
export function openingNotice(name: string, o: { state: FarState | null; tells: boolean; loaded: boolean; late: boolean }): { kind: "cover" | "note"; text: string } | null {
  if (o.state === "ready") return null;
  if (o.state === "sign_in") return { kind: "cover", text: `${name} did not keep you signed in. Try again to sign in with a new one-time link.` };
  if (o.state === "address") return { kind: "cover", text: `${name} does not accept its desktop at the address this computer is paired with. On ${name}, add that address to web.publicOrigins in os.json, or pair again using the address you open it at.` };
  if (!o.late) return null;
  if (o.tells || !o.loaded) return { kind: "cover", text: `${name}'s desktop did not open. Check that it is on and that this computer can reach it, then try again.` };
  return { kind: "note", text: `Still on "Loading..."? ${name} runs an older BattalionOS that cannot say whether its desktop opened. Try again, or update BattalionOS there.` };
}

/** `p`, or a refusal with the code `timeout` once `ms` have passed. */
export function within<T>(p: Promise<T>, ms: number, what: string): Promise<T> {
  return new Promise((ok, no) => {
    const t = setTimeout(() => no(Object.assign(new Error(`${what} did not answer [timeout]`), { code: "timeout" })), ms);
    p.then((v) => (clearTimeout(t), ok(v)), (e) => (clearTimeout(t), no(e)));
  });
}
