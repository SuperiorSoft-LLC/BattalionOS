// SPDX-License-Identifier: MPL-2.0
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { applyOsTheme, followOsTheme, isDarkColor } from "../src/theme";

const fakeRoot = () => {
  const props: Record<string, string> = {};
  const attrs: Record<string, string> = {};
  return { props, attrs, style: { setProperty: (k: string, v: string) => void (props[k] = v) }, setAttribute: (k: string, v: string) => void (attrs[k] = v) };
};
const msg = (bg: string) => ({ bos: 1, event: "os_theme", tokens: { "--bos-win-bg": bg, "--bos-win-fg": "#123456", evil: "x" } });

describe("CRUD-9 os theme", () => {
  it("reads light and dark colours", () => {
    expect(isDarkColor("#0e0f12")).toBe(true);
    expect(isDarkColor("#f4f5f7")).toBe(false);
    expect(isDarkColor("rgb(250, 250, 250)")).toBe(false);
    expect(isDarkColor("teal")).toBeNull();
  });
  it("applies the OS tokens and marks the scheme; ignores other messages", () => {
    const r = fakeRoot();
    expect(applyOsTheme(r, msg("#0e0f12"))).toBe(true);
    expect(r.props).toEqual({ "--bos-win-bg": "#0e0f12", "--bos-win-fg": "#123456" });
    expect(r.attrs["data-bos-scheme"]).toBe("dark");
    applyOsTheme(r, msg("#f4f5f7"));
    expect(r.attrs["data-bos-scheme"]).toBe("light");
    expect(applyOsTheme(r, { bos: 1, event: "os_win" })).toBe(false);
  });
  it("follows live changes from the parent only, once per window", () => {
    const parent = {};
    const fns: ((e: { source?: unknown; data: unknown }) => void)[] = [];
    const win = { parent, addEventListener: (_: "message", f: (e: { source?: unknown; data: unknown }) => void) => void fns.push(f) };
    const r = fakeRoot();
    followOsTheme(win, r);
    followOsTheme(win, r);
    expect(fns.length).toBe(1);
    fns[0]({ source: {}, data: msg("#0e0f12") });
    expect(r.attrs["data-bos-scheme"]).toBeUndefined();
    fns[0]({ source: parent, data: msg("#0e0f12") });
    expect(r.attrs["data-bos-scheme"]).toBe("dark");
  });
  it("skin maps onto the OS tokens with the old values as fallbacks, at zero specificity", () => {
    const css = readFileSync(new URL("../src/styles.css", import.meta.url), "utf8");
    expect(css).toContain("--bcrud-fg: var(--bos-win-fg, #1d2430)");
    expect(css).toContain("--bcrud-fg: var(--bos-win-fg, #e6e9ef)");
    expect(css).toContain(':where(:root[data-bos-scheme="dark"])');
    expect(css).not.toMatch(/^:root\s*\{/m);
  });
});
