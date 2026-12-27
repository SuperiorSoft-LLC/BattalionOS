// SPDX-License-Identifier: MPL-2.0
// PHONE-UPDATE-SAFE-1: phone 0.1.17 carried an Armory app whose calls the shell refused; the OS update lived only in that app, so
// the OS could not update itself. A broken Armory app (calls refused, OS calls failing, page failed) must never lock the OS out:
// the shell offers and installs the OS update itself (os_update_check / os_update_install), and "Open Armory" falls back to the
// built-in panel. This test fails on 1f9245e (the ready notice's Update opened the Armory app; no fallback existed).
import appSrc from "../src/App.tsx?raw";
import taskbarSrc from "../src/Taskbar.tsx?raw";
import settingsSrc from "../src/PhoneSettings.tsx?raw";
import { describe, expect, it } from "vitest";
import { answer, type FrameBackend, type FrameEntry } from "../src/frames";
import { runOsUpdate, type OsPhase, type OsUpdateInfo } from "../src/osUpdate";
import { armoryCallBreaks, armoryLoadFailed, armoryOpenTarget, checkOsNow } from "../src/osUpdateSafe";
import { SlotWindows } from "../src/slots";

const slots = new SlotWindows();
const frames: FrameEntry[] = [{ id: "armory", origin: "https://armory.bos.localhost", window: slots.token("armory") }];
const no = async () => {
  throw new Error("unused");
};
const base: FrameBackend = { appStatus: no, appHealth: no, badge: no, close: () => {}, minimize: () => {}, pickFolder: no, pickFile: no, openExternal: no, loginOpen: no, loginClose: no, notify: no, scanCode: no, win: no };
const request = (cmd: string) => ({ source: slots.token("armory"), origin: "https://armory.bos.localhost", data: { bos: 1, id: "r1", cmd, args: {} } });
const info: OsUpdateInfo = { current: "0.1.17", available: { version: "0.1.19", notes: "" }, installing: false, busy: [], running: [] };

/** The shell's view of the Armory app after its page made `cmd` against `be`: broken or not. */
async function brokenAfter(be: FrameBackend, cmd: string): Promise<boolean> {
  let broken = false;
  await answer(frames, request(cmd), { ...be, failed: (id, c, error) => { if (id === "armory" && armoryCallBreaks(c, error)) broken = true; } });
  return broken;
}

describe("PHONE-UPDATE-SAFE-1: a broken Armory app never locks the OS out of its update", () => {
  it("the 0.1.17 case: the Armory app's calls are refused, so Open Armory opens the built-in panel (phone and desktop)", async () => {
    const broken = await brokenAfter(base, "os_armory_catalog");
    expect(broken).toBe(true);
    expect(armoryOpenTarget(true, "armory", broken)).toBe("panel");
    expect(armoryOpenTarget(false, "armory", broken)).toBe("panel");
  });

  it("the Armory app's OS calls fail: broken", async () => {
    const be: FrameBackend = { ...base, armory: async (_id, cmd) => { if (cmd.startsWith("os_armory_os_")) throw new Error("refused"); return []; } };
    expect(await brokenAfter(be, "os_armory_os_install")).toBe(true);
    expect(await brokenAfter(be, "os_armory_os_check")).toBe(true);
  });

  it("the Armory app failed to load: broken", () => {
    expect(armoryLoadFailed("armory", [{ id: "armory", state: "failed" }])).toBe(true);
    expect(armoryLoadFailed("armory", [{ id: "armory", state: "running" }])).toBe(false);
    expect(armoryLoadFailed(null, [])).toBe(false);
  });

  it("an ordinary failed call (a download) is the app's own business: the Armory app still opens", async () => {
    const be: FrameBackend = { ...base, armory: async () => { throw new Error("download failed"); } };
    expect(await brokenAfter(be, "os_armory_install")).toBe(false);
    expect(armoryOpenTarget(true, "armory", false)).toBe("app");
    expect(armoryOpenTarget(false, null, false)).toBe("missing");
    expect(armoryOpenTarget(true, null, false)).toBe("panel");
  });

  it("with the Armory app broken, the shell still checks and installs the OS update through the host, never the app", async () => {
    const calls: string[] = [];
    const os = {
      osUpdateCheck: async () => (calls.push("os_update_check"), info),
      osUpdateInstall: async () => void calls.push("os_update_install"),
      frameArmory: async () => { calls.push("armory"); throw new Error("the Armory calls are not available on this device yet"); },
    };
    const r = await checkOsNow(os, String);
    expect(r).toMatchObject({ kind: "available", text: "BattalionOS 0.1.19 is ready" });
    const phases: OsPhase[] = [];
    await runOsUpdate(os, (p) => phases.push(p), String);
    expect(calls).toEqual(["os_update_check", "os_update_install"]);
    expect(phases).toEqual([{ kind: "working" }]);
  });

  it("a failed check says so; an up-to-date OS says so", async () => {
    expect(await checkOsNow({ osUpdateCheck: async () => { throw new Error("feed down"); } }, (e) => (e as Error).message)).toEqual({ kind: "failed", text: "Could not check for OS updates: feed down" });
    expect((await checkOsNow({ osUpdateCheck: async () => ({ ...info, current: "0.1.19", available: null }) }, String)).text).toBe("BattalionOS 0.1.19 is up to date.");
  });

  it("the shell's ready notice installs from the shell (never opens the Armory app); Start and Settings can check; the panel is reachable", () => {
    const notice = appSrc.slice(appSrc.indexOf("<NoticeCard data-os-ready"), appSrc.indexOf("/>", appSrc.indexOf("<NoticeCard data-os-ready")));
    expect(notice.length).toBeGreaterThan(0);
    expect(notice).not.toMatch(/openArmory/);
    expect(notice).toMatch(/installOs/);
    expect(appSrc).toMatch(/const installOs = useCallback\(\(\) => \{[^}]*runOsUpdate\(os,/);
    // The built-in panel renders on the desktop too (it has the OS row), not only on a phone.
    expect(appSrc).toMatch(/\{armory && <Armory /);
    expect(appSrc).toMatch(/onCallFailed=\{onCallFailed\}/);
    expect(taskbarSrc).toMatch(/Check for OS updates/);
    // APPS-LATEST-1 (owner 12-12, one Armory only): the panel stays reachable through "Armory" when the app is broken and the
    // missing / not-working notices ("Open built-in Armory"), no longer as a second Start item (test/apps-latest-1.test.ts).
    expect(appSrc).toMatch(/Open built-in Armory/);
    expect(settingsSrc).toMatch(/Check for OS updates/);
  });
});
