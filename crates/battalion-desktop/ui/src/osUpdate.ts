// SPDX-License-Identifier: MPL-2.0
// BOS-30: BattalionOS's own update, as the Armory shows it. The OS is not an app: one row in Installed, "Update to X", no Open,
// no Remove. The host does the work (os_update_*); this is only what the row needs to say and do.
import type { InstalledApp } from "./os";
import { hostChannel, request, WAIT, type HostChannel } from "./channel";

export const OS_ROW = "battalionos";

export interface OsUpdateInfo {
  current: string;
  available: { version: string; notes: string } | null;
  installing: boolean;
  /** Running apps that are still doing something (health `busy` above 0). */
  busy: { id: string; name: string; busy: number }[];
  running: string[];
  /** BOS-AND-SELFUPDATE-1: what the host adds to the confirm (Android: its own installer asks once more). */
  confirmNote?: string;
  /** BOS-NIGHTLY-CHANNEL-1: the OS's update channel and the ones it offers (absent where the host has no channels, e.g. Android). */
  channel?: string;
  channels?: string[];
  /** OS-LOCAL-CHANNEL-2: what the last check could not read, in short words (a refused feed url, a broken feed); null when clean. */
  error?: string | null;
  /** OS-LOCAL-CHANNEL-2: the last installer the OS refused (wrong signing key, broken signature): its version and the real reason. */
  refused?: { version: string; reason: string } | null;
}

/** OS-LOCAL-CHANNEL-2: the code a failed OS update ends with: `update_refused` (the installer was refused: the offer is gone) or
 *  `update_failed` (a download, an app that would not stop). Both are the update's outcome, never a broken caller. */
export const UPDATE_OUTCOME = /\s*\[update_(refused|failed)\]\s*$/;

/** The update was refused (its signature or key), so there is nothing to try again. */
export function isRefusal(error: string): boolean {
  return UPDATE_OUTCOME.exec(error)?.[1] === "refused";
}

/** The error as the person reads it: without the trailing code. */
export function withoutCode(error: string): string {
  return error.replace(UPDATE_OUTCOME, "");
}

/** OS-LOCAL-CHANNEL-2: the shell's one-line notice for a refused installer, and the key that shows it once. */
export function refusedNotice(info: OsUpdateInfo | null): { key: string; text: string } | null {
  const r = info?.refused;
  if (!r) return null;
  return { key: `${r.version}|${r.reason}`, text: `The BattalionOS ${r.version} update was refused: ${r.reason}` };
}

export type OsPhase = { kind: "idle" } | { kind: "working" } | { kind: "failed"; error: string };

/** The row's one button. Never Open, never Remove: the OS is not an app. After a failure the same button reads "Try again"
 *  (ARMORY-OSROW-1: one action, never Update and Retry side by side). */
export function osRowActions(info: OsUpdateInfo | null, phase: OsPhase): string[] {
  if (phase.kind === "working" || info?.installing) return [];
  // OS-LOCAL-CHANNEL-2: a refused installer is gone; the row offers what the OS offers now (an older valid build, or nothing).
  if (phase.kind === "failed" && !isRefusal(phase.error)) return ["Try again"];
  return info?.available ? [`Update to ${info.available.version}`] : [];
}

/** A small mark on the Armory icon when the OS or an app has an update. */
export function armoryHasUpdate(installed: InstalledApp[], info: OsUpdateInfo | null): boolean {
  return !!info?.available || installed.some((a) => !!a.available);
}

/** The confirm, in words: the restart, the apps that stop first, and, by name, the apps still busy. */
export function confirmText(info: OsUpdateInfo): string {
  const stop = info.running.length > 0 ? "BattalionOS restarts; every running app stops first and starts again." : "BattalionOS restarts.";
  const note = info.confirmNote ? ` ${info.confirmNote}` : "";
  if (info.busy.length === 0) return stop + note;
  const names = info.busy.map((b) => b.name).join(", ");
  return `${stop} ${names} ${info.busy.length === 1 ? "is" : "are"} finishing current work, which would be cut short.${note}`;
}

/** BOS-AND-SELFUPDATE-1: the one-line notice on the desktop when a newer OS is ready, or null (none, installing, or put off). */
export function osReadyText(info: OsUpdateInfo | null, putOff: string | null): string | null {
  if (!info?.available || info.installing || info.available.version === putOff) return null;
  return `BattalionOS ${info.available.version} is ready`;
}

/** What Android's installer step answered (`bosUpdate`, OsUpdate.kt). */
/** UPDATE-CHANNELS-2: `refused` = Android (or the check before it) refused the build itself; the OS remembers it. */
export interface AndroidInstallResult { ok: boolean; error?: string; refused?: boolean }

/** The channel the Android host gives the shell page for its own update (absent elsewhere). */
export type UpdateChannel = HostChannel;

export function updateChannel(w: unknown = typeof window === "undefined" ? undefined : window): UpdateChannel | null {
  return hostChannel("bosUpdate", w);
}

/** REF-CH-1: the setting `osUpdate.installWaitMs` (os.json), its default when the host names none. Android's confirm being shown
 *  ("pending") starts the wait again, so this only ends an installer that never answers. */
export const INSTALL_WAIT_MS = 120_000;

/** Hand the checked APK to Android's installer and wait for its answer. Success ends this process (Android replaces the app), so a
 *  return is a failure, or no answer within `waitMs` (then the apps start again, as on any failure). */
export function androidInstall(c: UpdateChannel, apk: string, sha256: string, waitMs: number = INSTALL_WAIT_MS): Promise<AndroidInstallResult> {
  return request<AndroidInstallResult>(c, { op: "osInstall", apk, sha256 }, {
    timeoutMs: waitMs > 0 ? waitMs : INSTALL_WAIT_MS,
    match: (m) => {
      const r = m as { ev?: string; ok?: boolean; error?: string; pending?: boolean; refused?: boolean } | null;
      if (!r || r.ev !== "osInstall") return undefined;
      if (r.pending) return WAIT;
      return { ok: r.ok === true, error: r.error, ...(r.refused === true ? { refused: true } : {}) };
    },
    onTimeout: () => ({ ok: false, error: "Android's installer did not answer." }),
  });
}

export interface OsUpdateApi {
  osUpdateInstall(): Promise<void>;
}

/** Run the update. The host ends this process when it works, so a return means it did not: the text, with Try again. */
export async function runOsUpdate(api: OsUpdateApi, set: (p: OsPhase) => void, errText: (e: unknown) => string): Promise<void> {
  set({ kind: "working" });
  try {
    await api.osUpdateInstall();
  } catch (e) {
    set({ kind: "failed", error: errText(e) });
  }
}

/** AND-UPD-1: an OS install answer that names a checked APK (Android) goes to Android's installer; when that does not install it,
 *  `abort` starts the apps again and the reason is the error. Any other answer (desktop, or no installer channel) is returned. */
export async function handAndroidApk(r: unknown, abort: (why?: { refused: boolean; reason?: string }) => Promise<unknown>, c: UpdateChannel | null = updateChannel()): Promise<unknown> {
  const a = r as { apk?: string; sha256?: string; installWaitMs?: number } | null;
  if (!a?.apk || !c) return r;
  const res = await androidInstall(c, a.apk, a.sha256 ?? "", a.installWaitMs);
  if (res.ok) return null;
  // UPDATE-CHANNELS-2: a refused build is remembered by the OS (never offered again); the reason goes with it.
  await abort({ refused: res.refused === true, reason: res.error }).catch(() => {});
  throw new Error(res.error ?? "Android did not install the update.");
}
