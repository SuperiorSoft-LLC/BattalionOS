// SPDX-License-Identifier: MPL-2.0
// ARMORY-PC-1: the Armory app serves "Your PC" itself. Its page reaches the host's pairing calls (os_armory_pc_*), and the shell
// hands it what only the shell can catch (a battalion://pair deep link, Scan QR, a package file, a tapped PC notice, "Connect to
// PC") as routes, while the shell keeps polling the PC. An Armory app without `armory.pc` (or a broken one) keeps the built-in
// panel for these. Fails on a0e06ce / 45a632e: none of the calls, routes or the Connect to PC entry existed there.
import appSrc from "../src/App.tsx?raw";
import taskbarSrc from "../src/Taskbar.tsx?raw";
import armoryCallsRs from "../../../battalion-host/src/shell/armory_calls.rs?raw";
import commandsMd from "../../../../docs/commands.md?raw";
import { describe, expect, it } from "vitest";
import { answer, ARMORY_COMMANDS, armoryEventsFor, type FrameBackend, type FrameEntry } from "../src/frames";
import { ARMORY_SHELL_COMMANDS, ArmoryRouteQueue, armoryShellAnswer, PC_ICON, type ArmoryShellDeps } from "../src/armoryRoutes";
import { armoryCallBreaks, pcRouteTarget } from "../src/osUpdateSafe";
import { SlotWindows } from "../src/slots";

const slots = new SlotWindows();
const frames: FrameEntry[] = [{ id: "armory", origin: "https://armory.bos.localhost", window: slots.token("armory") }];
const no = async () => {
  throw new Error("unused");
};
const base: FrameBackend = { appStatus: no, appHealth: no, badge: no, close: () => {}, minimize: () => {}, pickFolder: no, pickFile: no, openExternal: no, loginOpen: no, loginClose: no, notify: no, scanCode: no, win: no };
const request = (cmd: string, args: Record<string, unknown> = {}) => ({ source: slots.token("armory"), origin: "https://armory.bos.localhost", data: { bos: 1, id: "r1", cmd, args } });
const result = (r: unknown) => (r as { message: { ok: boolean; result?: unknown; error?: string } }).message;
const PC_CALLS = ["os_armory_pc_sources", "os_armory_pc_pair_check", "os_armory_pc_pair", "os_armory_pc_unpair", "os_armory_pc_auto_update", "os_armory_developer_installs"];
const withPc = [{ id: "armory", manager: true, armoryPc: true }];

describe("ARMORY-PC-1: the Armory app's Your PC", () => {
  it("the host's pairing calls are Armory page calls, the same list in Rust, the shell and the docs", async () => {
    for (const c of PC_CALLS) {
      expect(ARMORY_COMMANDS as readonly string[]).toContain(c);
      expect(armoryCallsRs).toContain(`"${c}"`);
      expect(commandsMd).toContain(`\`${c}\``);
    }
    for (const c of ARMORY_SHELL_COMMANDS) expect(commandsMd).toContain(`\`${c}\``);
    const seen: [string, unknown][] = [];
    const be: FrameBackend = { ...base, armory: async (_id, cmd, args) => (seen.push([cmd, args]), { name: "Desk PC" }) };
    const r = await answer(frames, request("os_armory_pc_pair_check", { payload: "battalion://pair?v=2&x" }), be);
    expect(result(r)).toMatchObject({ ok: true, result: { name: "Desk PC" } });
    expect(seen).toEqual([["os_armory_pc_pair_check", { payload: "battalion://pair?v=2&x" }]]);
  });

  it("a failed PC call (PC away, a bad code) never marks the Armory app broken", () => {
    for (const c of PC_CALLS) expect(armoryCallBreaks(c, "the Armory calls are not available on this device yet")).toBe(false);
    expect(armoryCallBreaks("os_armory_catalog", "the Armory calls are not available on this device yet")).toBe(true);
  });

  it("routes go to the Armory app only when it works and holds armory.pc; else the built-in panel", () => {
    expect(pcRouteTarget(true, "armory", false, true)).toBe("app");
    expect(pcRouteTarget(true, "armory", false, false)).toBe("panel");
    expect(pcRouteTarget(true, "armory", true, true)).toBe("panel");
    expect(pcRouteTarget(true, null, false, false)).toBe("panel");
  });

  it("the route queue hands each route over once; one 'open Your PC' is enough, pairing texts and files are kept", () => {
    const q = new ArmoryRouteQueue();
    q.push({ kind: "pc" });
    q.push({ kind: "pc" });
    q.push({ kind: "pair", text: "battalion://pair?v=2&a" });
    q.push({ kind: "pair", text: "battalion://pair?v=2&b" });
    q.push({ kind: "package", path: "/c/x.bosapp", name: "x.bosapp" });
    expect(q.take()).toEqual([{ kind: "pc" }, { kind: "pair", text: "battalion://pair?v=2&a" }, { kind: "pair", text: "battalion://pair?v=2&b" }, { kind: "package", path: "/c/x.bosapp", name: "x.bosapp" }]);
    expect(q.take()).toEqual([]);
  });

  it("the shell answers the Armory app's route, scan, notices and picker calls; any other app is refused", async () => {
    const q = new ArmoryRouteQueue();
    q.push({ kind: "pcApp", app: "files" });
    const did: string[] = [];
    const d: ArmoryShellDeps = {
      take: () => q.take(),
      scan: async () => "battalion://pair?v=2&s",
      notices: { state: () => ({ fast: false, permitted: true }), fast: (on) => void did.push(`fast:${on}`), permission: () => void did.push("permission") },
      pickPackage: () => void did.push("pick"),
    };
    const be: FrameBackend = { ...base, armoryShell: (id, cmd, args) => armoryShellAnswer(withPc, id, cmd, args, d) };
    expect(result(await answer(frames, request("os_armory_route_take"), be))).toMatchObject({ ok: true, result: [{ kind: "pcApp", app: "files" }] });
    expect(result(await answer(frames, request("os_armory_pc_device"), be))).toMatchObject({ ok: true, result: { scan: true, notices: true, pick: true } });
    expect(await armoryShellAnswer(withPc, "armory", "os_armory_pc_device", {}, { take: () => [] })).toEqual({ scan: false, notices: false, pick: false });
    expect(result(await answer(frames, request("os_armory_pc_scan"), be))).toMatchObject({ ok: true, result: "battalion://pair?v=2&s" });
    expect(result(await answer(frames, request("os_armory_pc_notices"), be))).toMatchObject({ ok: true, result: { fast: false, permitted: true } });
    await answer(frames, request("os_armory_pc_notices_fast", { on: true }), be);
    await answer(frames, request("os_armory_pc_notices_permission"), be);
    await answer(frames, request("os_armory_package_pick"), be);
    expect(did).toEqual(["fast:true", "permission", "pick"]);
    // Without armory.pc (an Armory 1.2.0), or another app: refused with the reason.
    await expect(armoryShellAnswer([{ id: "armory", manager: true }], "armory", "os_armory_route_take", {}, d)).rejects.toThrow(/armory\.pc/);
    await expect(armoryShellAnswer([{ id: "files", armoryPc: true }], "files", "os_armory_route_take", {}, d)).rejects.toThrow(/\[permission\]/);
    // A desktop has no host channels: a clear refusal, never a hang.
    await expect(armoryShellAnswer(withPc, "armory", "os_armory_pc_scan", {}, { take: () => [] })).rejects.toThrow(/\[unavailable\]/);
    expect(await armoryShellAnswer(withPc, "armory", "os_armory_pc_notices", {}, { take: () => [] })).toBeNull();
  });

  it("the Armory app's page hears os_armory_route once it made an Armory call", () => {
    const rs = armoryEventsFor(frames, new Set(["armory"]), "os_armory_route", { n: 3 });
    expect(rs).toHaveLength(1);
    expect(rs[0]!.message).toMatchObject({ bos: 1, event: "os_armory_route", n: 3 });
  });

  it("the shell routes the pairing link, package files, PC notices and Connect to PC; the poll keeps running in the shell", () => {
    expect(appSrc).toMatch(/new PairBridge\(c, \(text\) => routeArmoryRef\.current\(\{ kind: "pair", text \}/);
    expect(appSrc).toMatch(/routeArmoryRef\.current\(\{ kind: "package", path: e\.path/);
    expect(appSrc).toMatch(/routeArmoryRef\.current\(\{ kind: "pcApp", app: page \}/);
    expect(appSrc).toMatch(/routeArmory\(\{ kind: "pc" \}/);
    expect(appSrc).toMatch(/armoryShell=\{armoryShell\} armoryRouteN=\{routeN\}/);
    expect(appSrc).toMatch(/startPcPoll\(/);
    expect(appSrc).toContain("PC_ICON");
    expect(PC_ICON).toMatch(/:/);
    expect(taskbarSrc).toMatch(/Connect to PC/);
    expect(appSrc).toMatch(/onConnectPc=\{phone \? connectPc : undefined\}/);
  });
});
