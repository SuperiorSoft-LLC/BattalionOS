// SPDX-License-Identifier: MPL-2.0
// BG-REBUILD (2dcd348a): a desktop rebuilt after "Run OS in background" has no views; a running app's open native window must
// still be read (winListIds), so its button says "running", never "running in the background, no window".
import { describe, expect, it } from "vitest";
import type { InstalledApp } from "../src/os";
import { barItems, initial, reduce, winListIds, type Win } from "../src/store";

const app = (id: string, state = "running"): InstalledApp => ({ id, name: id, version: "1.0.0", state }) as InstalledApp;
const native: Win = { wid: "w-armory-1", app: "armory", title: "Armory", state: "normal", z: 0, kind: "native" } as Win;

describe("rebuilt desktop reads running apps' windows", () => {
  it("lists a running app with no view for its window list, once, and not a stopped one", () => {
    let m = reduce(initial, { type: "installed-loaded", apps: [app("armory"), app("off", "stopped")] });
    expect(winListIds(m)).toEqual(["armory"]);
    m = reduce(m, { type: "view-open", id: "armory" });
    expect(winListIds(m)).toEqual(["armory"]);
  });

  it("the repro: no window read = background label; once read = a plain running button", () => {
    const m = reduce(initial, { type: "installed-loaded", apps: [app("armory")] });
    expect(barItems(m)[0]!.background).toBe(true); // the bug state, before the list is read
    const read = reduce(m, { type: "wins-loaded", id: "armory", wins: [native] });
    expect(barItems(read).find((t) => t.id === "armory")!.background).toBe(false);
  });
});
