// SPDX-License-Identifier: MPL-2.0
// OS-NOTIFY-1 ("It is an OS"): an app's notice (`os_notify` on the desktop) shows inside BattalionOS, never as a host OS toast.
// This is its state, kept in one place: the tray's notice list (newest first) and which of them still show as a toast on the
// desktop. The view (OsNotices.tsx) only reads it. Pure functions, so the rules are tested without a window.
import type { OsNoticeIn } from "./os";

/** One in-OS notice: the host's notice plus the shell's own key, when it came, and whether its toast still shows. */
export type OsNotice = OsNoticeIn & { key: string; at: number; toast: boolean };

/** How long a toast stays on the desktop before it goes to the tray list only. */
export const TOAST_MS = 6000;
/** The toasts shown at once; older ones stay in the tray list. */
export const TOASTS_SHOWN = 3;
/** The notices the tray list keeps; the oldest drop off. */
export const LIST_MAX = 50;

/** A new notice: first in the list, shown as a toast. A repeat with the same app and tag replaces the earlier one (as the host
 *  toast did), so an app that updates one notice never stacks copies. */
export function addNotice(list: readonly OsNotice[], n: OsNoticeIn, key: string, at: number, max = LIST_MAX): OsNotice[] {
  const rest = n.tag ? list.filter((x) => !(x.id === n.id && x.tag === n.tag)) : list;
  return [{ ...n, key, at, toast: true }, ...rest].slice(0, Math.max(1, max));
}

/** The toast of notice `key` goes away; the notice stays in the tray list. */
export function hideToast(list: readonly OsNotice[], key: string): OsNotice[] {
  return list.map((x) => (x.key === key && x.toast ? { ...x, toast: false } : x));
}

/** Notice `key` leaves the list (clicked or dismissed there). */
export function dropNotice(list: readonly OsNotice[], key: string): OsNotice[] {
  return list.filter((x) => x.key !== key);
}

/** The toasts on the desktop now: the newest `TOASTS_SHOWN` that still show. */
export function toastsOf(list: readonly OsNotice[], shown = TOASTS_SHOWN): OsNotice[] {
  return list.filter((x) => x.toast).slice(0, shown);
}

/** The tray button's label: says how many notices wait, for a screen reader too. */
export function trayLabel(count: number): string {
  return count === 0 ? "Notifications: none" : `Notifications: ${count} new`;
}

/** A notice's one line for a screen reader and the list: the app, then the title. */
export function noticeLine(n: Pick<OsNoticeIn, "app" | "title">): string {
  return n.app ? `${n.app}: ${n.title}` : n.title;
}
