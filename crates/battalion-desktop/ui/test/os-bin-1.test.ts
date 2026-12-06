// SPDX-License-Identifier: MPL-2.0
// OS-BIN-1: Settings > Path: the person's folders are edited without the OS tools folder (the host keeps it first), and each
// tool line says where it came from. The commands are main-window only and frozen in docs/commands.md.
import { describe, expect, it } from "vitest";
import { addFolder, moveFolder, removeFolder, toolSource, userFolders, type PathView } from "../src/path";
import mainJson from "../../capabilities/main.json?raw";

const view: PathView = {
  folders: [
    { path: "C:\home\bin", os: true, exists: true, tools: [{ name: "starbase", path: "C:\home\bin\starbase.exe", dir: "C:\home\bin", app: "services", shadowed: false }] },
    { path: "D:\a", os: false, exists: true, tools: [{ name: "starbase", path: "D:\a\starbase.cmd", dir: "D:\a", shadowed: true }] },
    { path: "D:\b", os: false, exists: false, tools: [] },
  ],
  outsideTerminals: false,
  userPath: "HKCU\Environment\Path",
};

describe("Settings > Path", () => {
  it("sends only the person's folders, in order", () => {
    expect(userFolders(view)).toEqual(["D:\a", "D:\b"]);
  });
  it("adds a folder once, trimmed, and ignores an empty one", () => {
    expect(addFolder(["D:\a"], "  D:\c ")).toEqual(["D:\a", "D:\c"]);
    const same = ["D:\a"];
    expect(addFolder(same, "d:\A\\")).toBe(same);
    expect(addFolder(same, "  ")).toBe(same);
  });
  it("moves and removes, and stays put at either end", () => {
    const l = ["a", "b", "c"];
    expect(moveFolder(l, 0, 1)).toEqual(["b", "a", "c"]);
    expect(moveFolder(l, 2, -1)).toEqual(["a", "c", "b"]);
    expect(moveFolder(l, 0, -1)).toBe(l);
    expect(moveFolder(l, 2, 1)).toBe(l);
    expect(removeFolder(l, 1)).toEqual(["a", "c"]);
  });
  it("says which app placed a tool, and when an earlier folder hides it", () => {
    expect(toolSource(view.folders[0]!.tools[0]!)).toBe("from services");
    expect(toolSource(view.folders[1]!.tools[0]!)).toBe("hidden by an earlier folder");
    expect(toolSource({ name: "srv", path: "p", dir: "d", app: "maker", shadowed: false, kind: "mcp" })).toBe("MCP server from maker");
  });
  it("is allowed to the main window", () => {
    for (const c of ["allow-os-path-get", "allow-os-path-set-folders", "allow-os-path-outside-terminals"]) expect(mainJson).toContain(c);
  });
});
