// SPDX-License-Identifier: MPL-2.0
// PCREPO-4: the Your PC panel's words: the PC's status line, its apps, the pairing text check, and the confirm before a new app.
import { describe, expect, it } from "vitest";
import type { Catalog } from "../src/os";
import { DEV_INSTALLS_HINT, DEV_INSTALLS_LABEL, looksLikePair, pcAppIds, pcInstallText, pcStatusText, PC_OFFLINE, type PcListing } from "../src/yourPc";

const pc = (o: Partial<PcListing> = {}): PcListing => ({ id: "dev1", name: "Office PC", source: "pc:dev1", online: true, unpaired: false, ...o });

describe("Your PC", () => {
  it("says online, offline (with the last time seen) or no longer paired", () => {
    expect(pcStatusText(pc())).toBe("Online");
    expect(pcStatusText(pc({ lastSeenMs: Date.UTC(2026, 11, 1, 14, 2) }))).toMatch(/^Online, last seen /);
    const off = pcStatusText(pc({ online: false, stale: true, lastSeenMs: Date.UTC(2026, 11, 1, 14, 2) }));
    expect(off.startsWith(PC_OFFLINE)).toBe(true);
    expect(off).toContain("last seen");
    expect(pcStatusText(pc({ online: false, error: "x" }))).toBe(PC_OFFLINE);
    expect(pcStatusText(pc({ unpaired: true }))).toContain("no longer paired");
    expect(pcStatusText(pc({ online: false }))).toBe("Not checked yet");
  });
  it("lists only the apps from that PC", () => {
    const c: Catalog = {
      apps: [
        { id: "a", source: "pc:dev1", compatible: true },
        { id: "b", source: "https://x/catalog.json", compatible: true },
        { id: "c", source: "pc:dev2", compatible: true },
      ],
      rejected: [],
      sourceErrors: [],
      fromCache: false,
    };
    expect(pcAppIds(c, "pc:dev1")).toEqual(["a"]);
    expect(pcAppIds(null, "pc:dev1")).toEqual([]);
  });
  it("takes only a battalion pairing text, and asks before a new app", () => {
    expect(looksLikePair("  battalion://pair?v=1&code=x")).toBe(true);
    expect(looksLikePair("infantry://connect?url=ws://x")).toBe(false);
    expect(pcInstallText("Phone", "1.2.0", "Office PC")).toBe("Install Phone 1.2.0 from Office PC? It is signed by Office PC's key and checked before it runs.");
  });
  it("DEV-INSTALL-1: a test app's confirm names its own key's fingerprint; Developer installs warns before it is on", () => {
    const t = pcInstallText("Calendar", "0.3.0", "Office PC", "AB12 CD34 EF56 7890");
    expect(t).toContain("test app Calendar 0.3.0 from Office PC's local repo");
    expect(t).toContain("fingerprint AB12 CD34 EF56 7890");
    expect(pcInstallText("Calendar", "0.3.0", "Office PC", null)).toBe(pcInstallText("Calendar", "0.3.0", "Office PC"));
    expect(DEV_INSTALLS_LABEL).toBe("Developer installs");
    expect(DEV_INSTALLS_HINT).toContain("confirm each app's key");
  });
});
