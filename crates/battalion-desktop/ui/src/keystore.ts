// SPDX-License-Identifier: MPL-2.0
// CM-UI3 / SVC-APP-2: the OS keystore in the shell (os_keystore_*): one passphrase, owned by the OS; apps never see it. The words, rules and the retry are pure here, so they are tested without
// a window; `useKeystore` (useKeystore.ts) owns the state, and the sheets (KeystoreSheets.tsx, .phone.tsx) only draw it.
//
// - A call that fails because the vault is locked (`locked: ...`) or does not exist yet (`no-vault: ...`) asks the person to unlock
//   (or create) and then runs again: `retryOnLocked`. Cancel gives the call its first error back.
// - The passphrase never leaves the sheet except in the one create/unlock call; nothing here stores it.
// TODO(CM-UI3, Q1): "Remember on this device" (a TPM latch) stays hidden until the owner decides on TPM.

/** `os_keystore_status`: public facts only, never a secret. */
export interface VaultStatus {
  exists: boolean;
  unlocked: boolean;
  lockAfterMs: number;
  /** `keystore.minPassphraseChars` (os.json): the create sheet's rule. */
  minPassphraseChars?: number;
  /** `keystore.lockOnOsLock`: lock when the OS session locks. */
  lockOnOsLock?: boolean;
  /** KEEP-OPEN-1: this unlocked session stays open (no idle lock) until Lock or close. */
  stayOpen?: boolean;
  /** KEEP-OPEN-1: the unlock sheet's box as the person last left it (`keystore.stayOpenChoice`). Never a passphrase. */
  stayOpenChoice?: boolean;
}

/** The host calls the shell makes. Optional on `Os`: a host without a vault (a phone today) shows no indicator. */
export interface KeystoreApi {
  status(): Promise<VaultStatus>;
  create(passphrase: string): Promise<VaultStatus>;
  unlock(passphrase: string, stayOpen?: boolean): Promise<VaultStatus>;
  lock(): Promise<void>;
  settings(s: { lockAfterMs?: number; lockOnOsLock?: boolean }): Promise<VaultStatus>;
  /** `os://keystore`: the status after every change (the idle lock and the OS session lock too); returns the unsubscribe. */
  onChange(cb: (s: VaultStatus) => void): () => void;
  /** SVC-APP-2 `os://keystore-request`: an app asks the person to unlock (or create) the keystore; returns the unsubscribe. */
  onRequest?(cb: (r: KeystoreRequest) => void): () => void;
}

/** SVC-APP-2: an app asked for the keystore (`keystore.unlock_prompt`): its id, its name and the reason it gave. */
export interface KeystoreRequest {
  id: string;
  name: string;
  reason?: string | null;
}

/** SVC-APP-2: the sheet's line when an app asked ("Services needs the keystore: <its reason>. Unlock it to go on."). */
export function requestReason(r: KeystoreRequest, exists: boolean): string {
  const why = r.reason?.trim() ? `: ${r.reason.trim()}.` : ".";
  return exists ? `${r.name} needs the keystore${why} Unlock it to go on.` : `${r.name} needs the keystore${why} There is none yet: create your passphrase to go on.`;
}

/** The default rule when the host does not say (battalion-host VaultSettings::default). */
export const DEFAULT_MIN_CHARS = 8;

const text = (e: unknown): string => (typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e ?? ""));

/** The error code a vault error starts with (`locked`, `no-vault`, `wrong-passphrase`, ...), or null. A host error can be wrapped
 *  ("install: locked: ..."), so the code is looked for at the start or after a `: `. */
export function vaultCode(e: unknown): string | null {
  const m = /(?:^|:\s)(locked|no-vault|already-exists|wrong-passphrase|weak-passphrase)(?=:|\b)/.exec(text(e).trim());
  return m ? m[1]! : null;
}

/** The call needs the vault opened first: it is locked, or there is none yet (first use). */
export const needsVault = (e: unknown): boolean => {
  const c = vaultCode(e);
  return c === "locked" || c === "no-vault";
};

/** Run `call`; when it fails because the vault is locked (or missing), ask (`askUnlock`: true once unlocked or created, false when the
 *  person cancels) and run it once more. The original action continues; a cancel or any other error is the call's own error. */
export async function retryOnLocked<T>(call: () => Promise<T>, askUnlock: (why: string) => Promise<boolean>): Promise<T> {
  try {
    return await call();
  } catch (e) {
    if (!needsVault(e) || !(await askUnlock(text(e)))) throw e;
    return call();
  }
}

/** A person's words for a failed create or unlock. */
export function vaultErrorText(e: unknown, min = DEFAULT_MIN_CHARS): string {
  switch (vaultCode(e)) {
    case "wrong-passphrase":
      return "That passphrase is not right. Try again.";
    case "weak-passphrase":
      return `The passphrase must be at least ${min} characters.`;
    case "already-exists":
      return "A keystore exists already. Unlock it with its passphrase.";
    case "no-vault":
      return "There is no keystore yet. Create one first.";
    default:
      return text(e);
  }
}

export type Strength = { score: 0 | 1 | 2 | 3 | 4; label: string; tone: "danger" | "warn" | "ok" };

/** A hint only (the host's one rule is the length): longer and more varied passphrases score higher. Words separated by spaces
 *  count, so "correct horse battery staple" is strong. */
export function passphraseStrength(p: string): Strength {
  if (!p) return { score: 0, label: "Empty", tone: "danger" };
  const kinds = [/[a-z]/, /[A-Z]/, /[0-9]/, /[^A-Za-z0-9\s]/].filter((r) => r.test(p)).length;
  const words = p.trim().split(/\s+/).filter((w) => w.length >= 3).length;
  const repeats = /^(.)\1*$/.test(p);
  let score = p.length >= 20 ? 3 : p.length >= 14 ? 2 : p.length >= 10 ? 1 : 0;
  if (kinds >= 3 || words >= 4) score += 1;
  if (repeats) score = 0;
  const s = Math.max(0, Math.min(4, score)) as Strength["score"];
  return { score: s, label: ["Very weak", "Weak", "Fair", "Strong", "Very strong"][s]!, tone: s <= 1 ? "danger" : s === 2 ? "warn" : "ok" };
}

/** Whether the create sheet may send: the length rule, and the two copies match. `problem` is what to show (null when ready or
 *  when nothing was typed yet). */
export function createCheck(pass: string, confirm: string, min = DEFAULT_MIN_CHARS): { ok: boolean; problem: string | null } {
  const n = [...pass].length;
  if (n < min) return { ok: false, problem: n === 0 ? null : `At least ${min} characters (${n} so far).` };
  if (confirm.length === 0) return { ok: false, problem: null };
  if (confirm !== pass) return { ok: false, problem: "The two passphrases are not the same." };
  return { ok: true, problem: null };
}

export const LOST_WARNING = "If you forget this passphrase, the keystore cannot be opened by anyone, us included. The keys and secrets your apps keep in it are lost, and each app has to be set up again.";

/** The idle lock choices (Settings), in minutes; inside the host's 1 minute to 1 day. */
export const LOCK_AFTER_CHOICES_MIN = [5, 15, 30, 60, 240, 1440] as const;

export function lockAfterLabel(ms: number): string {
  const min = Math.round(ms / 60000);
  if (min < 60) return `${min} minute${min === 1 ? "" : "s"}`;
  const h = min / 60;
  if (h === 24) return "1 day";
  return Number.isInteger(h) ? `${h} hour${h === 1 ? "" : "s"}` : `${min} minutes`;
}

/** The choices with the current value among them (a value set in os.json by hand stays selectable). */
export function lockAfterOptions(currentMs: number): number[] {
  const all = LOCK_AFTER_CHOICES_MIN.map((m) => m * 60000);
  return all.includes(currentMs) ? all : [...all, currentMs].sort((a, b) => a - b);
}

export type LockState = "none" | "locked" | "unlocked" | "unknown";

export const lockState = (s: VaultStatus | null): LockState => (!s ? "unknown" : !s.exists ? "none" : s.unlocked ? "unlocked" : "locked");

/** The indicator's words (its label and tooltip). */
/** `osLock`: the host locks the keystore when its OS session locks (`osLock` in os_platform features; WEB-FIX-10). */
export function lockLabel(s: VaultStatus | null, osLock = true): string {
  switch (lockState(s)) {
    case "none":
      return "No keystore yet. Click to create your passphrase.";
    case "locked":
      return "Keystore locked. Click to unlock.";
    case "unlocked":
      if (s!.stayOpen) return "Keystore unlocked and staying open until you lock it or close BattalionOS. Click to lock now.";
      return `Keystore unlocked. Locks after ${lockAfterLabel(s!.lockAfterMs)} unused${!osLock || s!.lockOnOsLock === false ? "" : " or when Windows locks"}. Click to lock now.`;
    default:
      return "Keystore";
  }
}

/** What opened the sheet, as one line on it ("Services needs the keystore"). */
export function unlockReason(why: string | null): string {
  if (!why) return "Unlock to let BattalionOS sign with your keys.";
  return vaultCode(why) === "no-vault" ? "This needs your keystore, and there is none yet. Create your passphrase to continue." : "This needs your keystore. Unlock it and the action goes on.";
}
