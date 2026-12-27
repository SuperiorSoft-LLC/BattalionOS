// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from "vitest";
import { followOsTheme, schemeOf } from "../src/theme";

const theme = (bg: unknown) => ({ bos: 1, event: "os_theme", tokens: { "--bos-win-bg": bg } });

describe("the OS look", () => {
  it("reads light or dark from the OS window background, and nothing else", () => {
    expect(schemeOf(theme("#0e0f12"))).toBe("dark");
    expect(schemeOf(theme("#f4f5f7"))).toBe("light");
    for (const no of [null, "x", {}, theme("red"), theme(undefined), { bos: 1, event: "os_theme" }, { ...theme("#000000"), event: "other" }]) expect(schemeOf(no)).toBeNull();
  });

  it("follows the window around the page only", () => {
    let hear: (e: { source: unknown; data: unknown }) => void = () => {};
    const style = { colorScheme: "" };
    const parent = {};
    const win = { parent, document: { documentElement: { style } }, addEventListener: (_: string, fn: typeof hear) => void (hear = fn) };
    followOsTheme(win as unknown as Window);
    hear({ source: {}, data: theme("#0e0f12") });
    expect(style.colorScheme).toBe("");
    hear({ source: parent, data: theme("#0e0f12") });
    expect(style.colorScheme).toBe("dark");
    hear({ source: parent, data: theme("#f4f5f7") });
    expect(style.colorScheme).toBe("light");
  });
});
