// SPDX-License-Identifier: MPL-2.0
// ICON-CENTER-1: a desktop icon's content is centered in its cell; a long name is cut to one line with an ellipsis,
// and hovering shows the full name (title); the aria-label keeps the full name.
import { describe, expect, it } from "vitest";
import desktopSrc from "../src/Desktop.tsx?raw";

const button = desktopSrc.slice(desktopSrc.indexOf("<button"), desktopSrc.indexOf("</button>"));
const classes = (s: string) => new Set(s.split(/\s+/));

describe("desktop icon label", () => {
  it("centers the icon + label block in the cell", () => {
    const cls = classes(/className="(absolute flex[^"]*)"/.exec(button)![1]!);
    for (const c of ["flex-col", "items-center", "justify-center"]) expect(cls.has(c)).toBe(true);
  });
  it("cuts a long name to one line with an ellipsis", () => {
    expect(button).toMatch(/<span className="[^"]*\btruncate\b[^"]*">\{label\(id\)\}<\/span>/);
  });
  it("shows the full name on hover and keeps it in the aria-label", () => {
    expect(button).toContain("title={label(id)}");
    expect(button).toMatch(/aria-label=\{`\$\{label\(id\)\}/);
  });
});
