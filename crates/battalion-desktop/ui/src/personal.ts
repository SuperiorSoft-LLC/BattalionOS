// SPDX-License-Identifier: MPL-2.0
// PERSONAL-APPS-1: the words of a personal app's approval prompt and of the "My apps" tab. Pure, so it is tested without a window.
import type { InstalledApp, PersonalOffer } from "./os";

/** A plain line for each permission the manifest can ask for (the names are the OS's, battalion-app-api PERMISSIONS). */
const PERMISSION_TEXT: Record<string, string> = {
  "process.spawn": "run its own program on this PC",
  network: "use the network",
  "files.user": "open files and folders you pick",
  window: "open its own windows",
  "login.window": "open a sign-in window",
  notifications: "show desktop notices",
  "scan.code": "scan codes with the camera",
  "files.read": "read files in the folders it is allowed",
  "files.write": "change files in the folders it is allowed",
  "phone.call": "place phone calls (the phone asks you to confirm each one)",
  "armory.manage": "install, update and remove apps and BattalionOS itself (only the Armory, signed by BattalionOS, may have it)",
  "armory.pc": "pair this phone with your PC and install its apps (only the Armory, signed by BattalionOS, may have it)",
};

/** Each permission exactly as the manifest names it, with what it lets the app do. */
export function permissionLines(o: Pick<PersonalOffer, "permissions">): { name: string; text: string }[] {
  return o.permissions.map((name) => ({ name, text: PERMISSION_TEXT[name] ?? "a permission this OS checks like any other" }));
}

/** OS-ENV-1: each variable the app exports to every terminal and program the OS starts, with where it points. */
export function exportLines(o: Pick<PersonalOffer, "envExports">): { name: string; text: string }[] {
  return Object.entries(o.envExports ?? {}).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)).map(([name, value]) => ({ name, text: value === "." ? "its data folder" : `${value} in its data folder` }));
}

export function promptTitle(o: PersonalOffer): string {
  return o.kind === "update" ? `Update ${o.name}?` : `Install ${o.name}?`;
}

export function promptLine(o: PersonalOffer): string {
  const made = `${o.agent} made this app for you`;
  return o.kind === "update" ? `${made}: version ${o.version} replaces ${o.from ?? "the installed one"}. You can roll back in the Armory.` : `${made} (version ${o.version}).`;
}

/** The note on an update from another agent than the one that made the installed app. */
export function otherAgentNote(o: PersonalOffer): string | null {
  return o.previousAgent ? `The installed version was made by ${o.previousAgent}, not ${o.agent}.` : null;
}

export const PRIVATE_LINE = "It stays on this device: a personal app is never published. Sharing it in the Armory is a separate step you choose later.";

/** How often an open prompt reads the waiting list again (a request answered elsewhere goes away). */
export const PERSONAL_RECHECK_MS = 3000;

export const installLabel = (o: PersonalOffer): string => (o.kind === "update" ? "Update" : "Install");

/** The personal apps of the installed list, in the "My apps" tab. */
export function personalIds(installed: InstalledApp[]): string[] {
  return installed.filter((a) => a.personal).map((a) => a.id);
}

/** "Share to Armory…" is not built yet: the way to share is the catalog's CONTRIBUTING. Nothing is published from here. */
export const SHARE_URL = "https://github.com/SuperiorSoft-LLC/battalionOS-apps/blob/main/CONTRIBUTING.md";
export const SHARE_TEXT = "Sharing a personal app in the Armory catalog is not built into BattalionOS yet, and nothing is published from here. To offer it to others, follow CONTRIBUTING.md of the BattalionOS apps catalog:";

/** PERSONAL-UPDATE-HANG-1: the notice tone of an answer: only a failed install is an error; approved and declined are plain news. */
export function answerTone(state: string): "danger" | "ok" {
  return state === "failed" ? "danger" : "ok";
}
