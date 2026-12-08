// SPDX-License-Identifier: MPL-2.0
// OS-LOCAL-CHANNEL-2: a refused OS installer (wrong signing key) is the update's outcome, not a broken Armory app: the shell never
// says "The Armory app could not reach BattalionOS" for it, says the update was refused with the real reason, and the "is ready"
// notice goes with the refused offer (no "Try again" for a build that will be refused again).
import appSrc from "../src/App.tsx?raw";
import { describe, expect, it } from "vitest";
import { isRefusal, osReadyText, osRowActions, refusedNotice, withoutCode, type OsUpdateInfo } from "../src/osUpdate";
import { armoryCallBreaks } from "../src/osUpdateSafe";

const REASON = "package signature check failed: BattalionOS 0.91.2 from the local repo is signed by key B9948CF44579A269, not by the BattalionOS release key this OS trusts (0DF725DB8326821D).";
const info = (o: Partial<OsUpdateInfo> = {}): OsUpdateInfo => ({ current: "0.91.0", available: { version: "0.91.2", notes: "" }, installing: false, busy: [], running: [], ...o });

describe("OS-LOCAL-CHANNEL-2: a refused OS update", () => {
  it("B: a refused or failed OS update from the Armory app is not 'the Armory app could not reach BattalionOS'", () => {
    expect(armoryCallBreaks("os_armory_os_install", `${REASON} [update_refused]`)).toBe(false);
    expect(armoryCallBreaks("os_armory_os_install", "download failed: connection reset [update_failed]")).toBe(false);
    // An OS call that really did not reach the OS still breaks, as before.
    expect(armoryCallBreaks("os_armory_os_install", "refused")).toBe(true);
    expect(armoryCallBreaks("os_armory_os_check", "the Armory calls are not available on this device yet")).toBe(true);
  });

  it("B: the shell says the update was refused, with the real reason, once per refusal", () => {
    const r = refusedNotice(info({ available: null, refused: { version: "0.91.2", reason: REASON } }));
    expect(r?.text).toBe(`The BattalionOS 0.91.2 update was refused: ${REASON}`);
    expect(r?.text).not.toMatch(/could not reach/);
    expect(refusedNotice(info({ refused: null }))).toBeNull();
    expect(appSrc).toContain("refusedNotice(osInfo)");
  });

  it("C: the refused offer is gone, so the ready notice goes and no 'Try again' is offered", () => {
    const err = `${REASON} [update_refused]`;
    expect(isRefusal(err)).toBe(true);
    expect(withoutCode(err)).toBe(REASON);
    expect(osReadyText(info({ available: null, refused: { version: "0.91.2", reason: REASON } }), null)).toBeNull();
    expect(osRowActions(info({ available: null }), { kind: "failed", error: err })).toEqual([]);
    // An older valid build the OS offers after the refusal is offered as usual.
    expect(osRowActions(info({ available: { version: "0.91.1", notes: "" } }), { kind: "failed", error: err })).toEqual(["Update to 0.91.1"]);
    // A download that failed can be tried again.
    expect(osRowActions(info(), { kind: "failed", error: "download failed [update_failed]" })).toEqual(["Try again"]);
  });
});
