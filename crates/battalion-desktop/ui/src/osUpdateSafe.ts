// SPDX-License-Identifier: MPL-2.0
// PHONE-UPDATE-SAFE-1: the OS updates itself without the Armory app. Phone 0.1.17 carried an Armory app whose calls the shell
// refused; the OS update row lived only in that app, so the OS could not reach its own update. The shell now has its own path
// (the "ready" notice installs through os_update_install, and "Check for OS updates" in Start and Settings calls os_update_check),
// and a broken Armory app sends "Open Armory" to the built-in panel, which has the OS row.
import { ARMORY_COMMANDS } from "./frames";
import { UPDATE_OUTCOME, type OsUpdateInfo } from "./osUpdate";

/** The host's own OS update calls (os_update_check / os_update_install). The Armory app is never in this path. */
export interface ShellOsUpdate {
  osUpdateCheck(): Promise<OsUpdateInfo>;
}

export type CheckResult = { kind: "available"; info: OsUpdateInfo; text: string } | { kind: "current"; info: OsUpdateInfo; text: string } | { kind: "failed"; text: string };

/** "Check for OS updates": read the feed now. A newer OS shows the shell's own notice (its Update installs from there). */
export async function checkOsNow(api: ShellOsUpdate, errText: (e: unknown) => string): Promise<CheckResult> {
  try {
    const info = await api.osUpdateCheck();
    if (info.available) return { kind: "available", info, text: `BattalionOS ${info.available.version} is ready` };
    // BUG-HUNT-2: a host with no updater (a server) answers with no version: that is not "up to date".
    if (!info.current) return { kind: "failed", text: "This BattalionOS does not look for updates itself. Update it from the computer it is paired with." };
    return { kind: "current", info, text: `BattalionOS ${info.current} is up to date.` };
  } catch (e) {
    return { kind: "failed", text: `Could not check for OS updates: ${errText(e)}` };
  }
}

/** The steps of the shell's "ready" notice: Update asks once (the restart, the apps that stop), then installs. */
export type NoticeStep = "ready" | "confirm";

const ARMORY = new Set<string>(ARMORY_COMMANDS);

/** WEB-APPS-1: the code a host without an OS updater ends an OS update call with (battalion-host `ShellHooks::os_update_call`). */
const NO_OS_UPDATER = /\s*\[not_available\]\s*$/;

/** Whether a failed Armory call of the Armory app means the app cannot do its work here: any OS call of it (os_armory_os_*) that
 *  did not end with an update outcome code (OS-LOCAL-CHANNEL-2), or
 *  a call the shell or host refused as not available on this device (the 0.1.17 case). An ordinary failure (a download that
 *  failed, a refused install) is the app's own business and does not count. */
export function armoryCallBreaks(cmd: string, error: string): boolean {
  if (!ARMORY.has(cmd)) return false;
  // ARMORY-PC-1: Your PC's calls fail when the PC is away or a code is wrong; that is never a broken Armory.
  // BUG-HUNT-2: a refusal because of the person's role is an answer too.
  if (/\[denied\]\s*$/.test(error)) return false;
  if (cmd.startsWith("os_armory_pc_") || cmd === "os_armory_developer_installs") return false;
  // OS-LOCAL-CHANNEL-2: an OS update that was refused (wrong signing key) or failed (a download) reached the OS: the outcome is
  // the update's, shown as such, never "the Armory app could not reach BattalionOS".
  // WEB-APPS-1: a host with no OS updater of its own (a server: its image is its update) ends the call with the coded
  // `[not_available]`: there is no OS update here, which is an outcome too, not an Armory that cannot reach the OS.
  if (cmd.startsWith("os_armory_os_")) return !UPDATE_OUTCOME.test(error) && !NO_OS_UPDATER.test(error);
  return /not available/i.test(error);
}

/** Where "Open Armory" goes: the Armory app while it works; the built-in panel when it is broken (failed to load, or its calls
 *  failed); on a device with neither, the "missing" notice (which also offers the built-in panel). */
export function armoryOpenTarget(phone: boolean, manager: string | null, broken: boolean): "app" | "panel" | "missing" {
  if (manager && !broken) return "app";
  if (phone || broken) return "panel";
  return "missing";
}

/** ARMORY-PC-1: where a Your PC flow goes (armoryRoutes.ts): the Armory app when it works AND holds `armory.pc`; else the built-in
 *  panel (a phone always has one; PHONE-UPDATE-SAFE-1 renders it on the desktop too). */
export function pcRouteTarget(phone: boolean, manager: string | null, broken: boolean, managerHasPc: boolean): "app" | "panel" {
  return armoryOpenTarget(phone, manager, broken) === "app" && managerHasPc ? "app" : "panel";
}

/** Whether the Armory app (`manager`) failed to load: its install is failed, or its page ended with an error. */
export function armoryLoadFailed(manager: string | null, installed: readonly { id: string; state: string }[]): boolean {
  if (!manager) return false;
  return installed.find((a) => a.id === manager)?.state === "failed";
}
