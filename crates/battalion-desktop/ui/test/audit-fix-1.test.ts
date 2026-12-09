// SPDX-License-Identifier: MPL-2.0
// AUDIT-FIX-1 (CODE-AUDIT-1 finding 8): the phone's sync consent sheet names the app by its display name, not its id.
import { describe, expect, it } from "vitest";
import { initial, labelOf, reduce } from "../src/store";
import type { InstalledApp } from "../src/os";
import src from "../src/App.tsx?raw";

describe("the sync consent sheet names the app", () => {
  it("asks with the app's display name, never its id twice", () => {
    expect(src).not.toMatch(/askSync\(id, id\)/);
    expect(src).toMatch(/askSync\(id, labelOf\(mRef\.current, id\)\)/);
  });
  it("labelOf gives the installed app's name", () => {
    const m = reduce(initial, { type: "installed-loaded", apps: [{ id: "battalion-calendar", name: "Calendar", version: "0.4.0", state: "stopped" } as unknown as InstalledApp] });
    expect(labelOf(m, "battalion-calendar")).toBe("Calendar");
  });
});
