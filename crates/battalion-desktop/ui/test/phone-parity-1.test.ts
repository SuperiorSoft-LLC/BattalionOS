// SPDX-License-Identifier: MPL-2.0
// PHONE-PARITY-1 (owner: "the OS behaves consistently on all platforms"): the phone shows the same OS screens as the desktop and
// the browser: Start > Repair Armory, Settings > Users / Connections / System, and the notices tray. Only Path (no terminal PATH
// on Android, allowed.json) and Browser access (an owner decision) stay off the phone.
import appSrc from "../src/App.tsx?raw";
import { describe, expect, it } from "vitest";
import settingsSrc from "../src/PhoneSettings.tsx?raw";

const app = appSrc.replace(/\r\n/g, "\n");

describe("the phone shows the OS screens the desktop does", () => {
  it("Repair Armory is offered whenever the host has it, phone or not", () => {
    expect(app).toContain("onRepair={os.armoryRepair ? repairArmory : undefined}");
    expect(app).not.toMatch(/onRepair=\{phone \|\|/);
    expect(app).not.toContain("os.armoryRepair && !phone");
  });

  it("Settings gets Users, Connections and System on the phone; Path and Browser access stay desktop-only", () => {
    const tag = app.slice(app.indexOf("<PhoneSettings "), app.indexOf("/>", app.indexOf("<PhoneSettings ")));
    expect(tag).toContain("net={os.net}");
    expect(tag).toContain("users={os.users}");
    expect(tag).toContain("telemetry={os.telemetry}");
    expect(tag).toContain("path={phone ? undefined : os.path}");
    expect(tag).toContain("browserAccess={phone ? undefined : os.browserAccess}");
  });

  it("the Settings sheet draws those sections from the props alone, never from the layout", () => {
    const body = settingsSrc.replace(/\r\n/g, "\n");
    for (const p of ["users", "net", "telemetry"]) expect(body).toMatch(new RegExp(`\\{${p} && \\(`));
    expect(body).not.toMatch(/phone && (users|net|telemetry) &&/);
  });

  it("the notices tray and toasts are on for the phone too", () => {
    expect(app).toContain("useOsNotices(os, true,");
    expect(app).toContain("tray={<><OsNoticeTray n={osNotices} />");
  });
});
