// @vitest-environment jsdom
// SPDX-License-Identifier: MPL-2.0
// CRUD-INT-4: an os_theme message that arrives after the library loads but BEFORE mount() (a baked app awaits its
// collection.json first) is applied: the library listens at module load, not only inside mount().
import { describe, expect, it, vi } from "vitest";

describe("CRUD-INT-4 theme before mount", () => {
  it("applies an os_theme message sent before mount() is called", async () => {
    const parent = {};
    Object.defineProperty(window, "parent", { value: parent, configurable: true }); // as in an app frame
    vi.resetModules();
    await import("../src/mount");
    window.dispatchEvent(new MessageEvent("message", { data: { bos: 1, event: "os_theme", tokens: { "--bos-win-bg": "#f4f5f7", "--bos-win-fg": "#111111" } } }));
    expect(document.documentElement.getAttribute("data-bos-scheme")).toBe("light");
    expect(document.documentElement.style.getPropertyValue("--bos-win-bg")).toBe("#f4f5f7");
  });
});
