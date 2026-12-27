// SPDX-License-Identifier: MPL-2.0
// ARMORY-PC-1: "Your PC" served by the Armory app itself. The shell keeps what only it can do (the Android host's channels: the
// battalion://pair deep link, Scan QR, the phone's package picker and opened .bosapp files, PC notices while closed; the PC poll)
// and hands each to the Armory app as a ROUTE the page takes (`os_armory_route_take`), told by the `os_armory_route` event. An app
// that does not hold `armory.pc` never gets a route: the shell opens its built-in panel for these, as before. Pure, so it is tested
// without a window.

/** What the shell hands the Armory app. `pc`: open Your PC ("Connect to PC"); `pair`: a pairing text from a deep link or the camera
 *  (untrusted: the page asks the host to check it, and pairs only after the person taps Pair); `pcApp`: a tapped PC notice, open
 *  this app's entry; `package` / `packageError`: a .bosapp opened with BattalionOS, shared to it, or picked. */
export type ArmoryRoute =
  | { kind: "pc" }
  | { kind: "pair"; text: string }
  | { kind: "pcApp"; app: string }
  | { kind: "package"; path: string; name: string }
  | { kind: "packageError"; error: string };

/** The Armory page calls the shell answers itself (not the host): they need `armory.pc` as well as `armory.manage`. */
export const ARMORY_SHELL_COMMANDS = ["os_armory_route_take", "os_armory_pc_device", "os_armory_pc_scan", "os_armory_pc_notices", "os_armory_pc_notices_fast", "os_armory_pc_notices_permission", "os_armory_package_pick"] as const;
export type ArmoryShellCommand = (typeof ARMORY_SHELL_COMMANDS)[number];
export const isArmoryShellCommand = (cmd: string): cmd is ArmoryShellCommand => (ARMORY_SHELL_COMMANDS as readonly string[]).includes(cmd);

/** The routes waiting for the Armory app, oldest first. `take` hands them all over once. */
export class ArmoryRouteQueue {
  private q: ArmoryRoute[] = [];
  push(r: ArmoryRoute): void {
    // One "open Your PC" is enough; a pairing text or a file is never dropped.
    if (r.kind === "pc" && this.q.some((x) => x.kind === "pc")) return;
    this.q.push(r);
  }
  take(): ArmoryRoute[] {
    const out = this.q;
    this.q = [];
    return out;
  }
  get size(): number {
    return this.q.length;
  }
}

/** The installed apps as the shell knows them (`os_list_apps`). */
export interface RouteHolder {
  id: string;
  manager?: boolean;
  armoryPc?: boolean;
}

/** What the shell can do for an Armory shell call; absent = this device has no such thing (a desktop has no host channels). */
export interface ArmoryShellDeps {
  take(): ArmoryRoute[];
  scan?(): Promise<string | null>;
  notices?: { state(): unknown; fast(on: boolean): void; permission(): void };
  pickPackage?(): void;
}

/** The answer to one Armory shell call of app `id`. Refused unless `id` is the Armory app holding `armory.pc`. */
export async function armoryShellAnswer(installed: readonly RouteHolder[], id: string, cmd: string, args: Record<string, unknown>, d: ArmoryShellDeps): Promise<unknown> {
  if (!isArmoryShellCommand(cmd)) throw new Error(`'${cmd}' is not an Armory call`);
  const app = installed.find((a) => a.id === id);
  if (!app?.manager || !app.armoryPc) throw new Error(`app '${id}' may not make '${cmd}': it needs the 'armory.pc' permission, signed by BattalionOS itself [permission]`);
  switch (cmd) {
    case "os_armory_route_take":
      return d.take();
    case "os_armory_pc_device":
      return { scan: !!d.scan, notices: !!d.notices, pick: !!d.pickPackage };
    case "os_armory_pc_scan":
      if (!d.scan) throw new Error("this device has no code scanner [unavailable]");
      return d.scan();
    case "os_armory_pc_notices":
      return d.notices ? (d.notices.state() ?? null) : null;
    case "os_armory_pc_notices_fast":
      if (!d.notices) throw new Error("this device has no PC notices [unavailable]");
      if (typeof args.on !== "boolean") throw new Error("os_armory_pc_notices_fast needs on [bad_args]");
      d.notices.fast(args.on);
      return null;
    case "os_armory_pc_notices_permission":
      if (!d.notices) throw new Error("this device has no PC notices [unavailable]");
      d.notices.permission();
      return null;
    case "os_armory_package_pick":
      if (!d.pickPackage) throw new Error("this device has no package picker [unavailable]");
      d.pickPackage();
      return null;
  }
}

/** The phone home screen's "Connect to PC" tile (a colon never occurs in an app id, like the built-in Armory icon). */
export const PC_ICON = "os:pc";
export const PC_ICON_LABEL = "Connect to PC";
