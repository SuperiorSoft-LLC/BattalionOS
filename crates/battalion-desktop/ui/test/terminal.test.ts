// SPDX-License-Identifier: MPL-2.0
// BOS-TERM-1: the terminal page's chunk decoding and exit line, and the Path page's "Open" rule.
import { describe, expect, it } from "vitest";
import { exitLine, fromBase64 } from "../src/terminalText";
import { openable, type PathTool } from "../src/path";

describe("terminal page", () => {
  it("decodes a chunk to its raw bytes (an escape sequence and a split UTF-8 character stay bytes)", () => {
    const bytes = [0x1b, 0x5b, 0x31, 0x6d, 0xe2, 0x94];
    const b64 = btoa(String.fromCharCode(...bytes));
    expect([...fromBase64(b64)]).toEqual(bytes);
  });
  it("says how the program ended", () => {
    expect(exitLine(0)).toContain("exited with code 0");
    expect(exitLine(null)).toContain("ended");
  });
});

describe("Path page", () => {
  const tool = (t: Partial<PathTool>): PathTool => ({ name: "starbase", path: "/b/starbase", dir: "/b", shadowed: false, ...t });
  it("opens a command-line tool in a terminal window, never an MCP server or a shadowed entry", () => {
    expect(openable(tool({}))).toBe(true);
    expect(openable(tool({ kind: "cli" }))).toBe(true);
    expect(openable(tool({ kind: "mcp" }))).toBe(false);
    expect(openable(tool({ shadowed: true }))).toBe(false);
  });
});
