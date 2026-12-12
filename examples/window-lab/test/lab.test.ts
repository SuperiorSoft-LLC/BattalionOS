// SPDX-License-Identifier: Apache-2.0
// Window Lab's choices: the child windows it opens and which page a frame shows; and that app.json allows every presentation.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { CHILDREN, childSpec, ownWid, PRESENTATIONS, viewOf } from "../src/lab";

describe("window-lab", () => {
  it("covers every presentation, a modal over its parent and one over the desktop", () => {
    expect(new Set(CHILDREN.map((c) => c.presentation))).toEqual(new Set(PRESENTATIONS));
    expect(CHILDREN.some((c) => c.presentation === "modal" && c.overParent)).toBe(true);
    expect(CHILDREN.some((c) => c.presentation === "modal" && !c.overParent)).toBe(true);
  });

  it("opens each child as a float on its own page, with its presentation, edge and parent", () => {
    const sheet = CHILDREN.find((c) => c.id === "sheet-bottom")!;
    expect(childSpec(sheet, "/ui/index.html", "w-window-lab-1")).toMatchObject({ key: "lab.sheet-bottom", kind: "float", presentation: "sheet", edge: "bottom", parent: "w-window-lab-1", route: "/ui/index.html?lab=child&c=sheet-bottom" });
    const desk = childSpec(CHILDREN.find((c) => c.id === "modal-desktop")!, "/ui/index.html", "w-window-lab-1");
    expect(desk.parent).toBeUndefined();
    expect(desk.edge).toBeUndefined();
  });

  it("knows which page a frame shows and the wid it is in", () => {
    expect(viewOf("")).toEqual({ view: "lab" });
    expect(viewOf("?lab=child&c=overlay&bos-wid=w-window-lab-3")).toMatchObject({ view: "child", child: { id: "overlay" } });
    expect(viewOf("?lab=child&c=nope")).toEqual({ view: "child", child: null });
    expect(ownWid("?bos-app=window-lab&bos-wid=w-window-lab-3")).toBe("w-window-lab-3");
    expect(ownWid("?bos-app=window-lab")).toBeNull();
  });

  it("app.json asks for bos.window 1.1 and allows all five presentations", () => {
    const m = JSON.parse(readFileSync(new URL("../app.json", import.meta.url), "utf8"));
    expect(m.requires).toContainEqual({ api: "bos.window", version: "1.1.0" });
    expect(m.ui.window.presentations).toEqual([...PRESENTATIONS]);
    expect(m.permissions).toEqual(["window"]);
  });
});
