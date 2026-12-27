// SPDX-License-Identifier: MPL-2.0
// REVIEW-NEXT-2 D3: the requests that wait for this person (an install, an agent's action, a phone's sync, a signature). While the session is
// locked, or its person is away from this screen, the host refuses the lists; what was known stays, and all are read again at the sign-in.

/** The host refused because the session is locked or this window's person is away (`[locked]`). */
export const lockedOut = (e: unknown): boolean => /\[locked\]/.test(String(e));

/** An `os://login-changed` that says somebody signed in: it goes to that person's windows only. */
export const signedIn = (payload: unknown): boolean => (payload as { locked?: boolean } | null)?.locked === false;

/** Reads a list of waiting requests. Locked: the list stays as it was. Any other refusal: nothing waits. */
export async function readWaiting<T>(read: () => Promise<T[]>, set: (list: T[]) => void): Promise<void> {
  try {
    set(await read());
  } catch (e) {
    if (!lockedOut(e)) set([]);
  }
}
