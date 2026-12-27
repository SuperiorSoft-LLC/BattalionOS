// SPDX-License-Identifier: MPL-2.0
// APPS-LATEST-1 (owner 12-12: "we need all platforms consistent to windows, same apps and all"): there is exactly ONE Armory. The
// shell's built-in Armory panel showed as a second "Armory" in Start ("Open built-in Armory") on every platform where the Armory
// app is installed (the browser/server Start menu showed two). Start now has one Armory entry; the built-in panel is only the
// recovery path: "Armory" opens it when the app is missing (phone) or broken, and the missing / not-working notices offer it.
// This test fails on 394a0af (Taskbar drew "Open built-in Armory" whenever an Armory app was installed).
import appSrc from "../src/App.tsx?raw";
import taskbarSrc from "../src/Taskbar.tsx?raw";
import { describe, expect, it } from "vitest";
import { armoryOpenTarget } from "../src/osUpdateSafe";
import { homeIcons, startAppIds, ARMORY_ICON, type Model } from "../src/store";

describe("APPS-LATEST-1: one Armory", () => {
  it("Start has one Armory entry and no built-in Armory item, on every platform", () => {
    expect(taskbarSrc).not.toMatch(/Open built-in Armory/);
    expect(taskbarSrc).not.toMatch(/onBuiltinArmory/);
    expect(appSrc).not.toMatch(/onBuiltinArmory/);
    const start = taskbarSrc.slice(taskbarSrc.indexOf('aria-label="Start"'), taskbarSrc.indexOf("<Separator />", taskbarSrc.indexOf('aria-label="Start"')));
    expect(start.match(/<Boxes \/>/g)?.length).toBe(1);
  });

  it("the built-in panel stays the recovery path when the Armory app is missing or broken", () => {
    expect(armoryOpenTarget(false, "armory", false)).toBe("app");
    expect(armoryOpenTarget(true, "armory", false)).toBe("app");
    expect(armoryOpenTarget(false, "armory", true)).toBe("panel");
    expect(armoryOpenTarget(true, "armory", true)).toBe("panel");
    expect(armoryOpenTarget(true, null, false)).toBe("panel");
    expect(armoryOpenTarget(false, null, false)).toBe("missing");
    // The missing and not-working notices each open the built-in panel.
    expect(appSrc.match(/openPanel\(\); \}\}>Open built-in Armory/g)?.length).toBe(2);
  });

  it("Start's app list leaves the Armory app out (Start's own Armory entry opens it); other apps stay", () => {
    const m = { installed: [{ id: "armory", manager: true, state: "stopped" }, { id: "writer", state: "running" }, { id: "files", state: "stopped" }] } as unknown as Model;
    expect(startAppIds(m)).toEqual(["writer", "files"]);
    expect(startAppIds({ installed: [{ id: "writer", state: "stopped" }] } as unknown as Model)).toEqual(["writer"]);
    expect(appSrc).toMatch(/installedIds=\{startIds\}/);
  });

  it("the home screen never shows the built-in Armory icon next to the Armory app", () => {
    const m = { installed: [{ id: "armory", manager: true, state: "stopped" }] } as unknown as Model;
    const none = { installed: [] } as unknown as Model;
    for (const phone of [false, true]) expect(homeIcons(m, phone)).not.toContain(ARMORY_ICON);
    expect(homeIcons(none, true)).toContain(ARMORY_ICON);
  });
});
