// SPDX-License-Identifier: MPL-2.0
// DEV-INSTALL-1: the Android host's `bosPackage` events and the bridge.
import { describe, expect, it } from "vitest";
import { packageChannel, PackageBridge, parsePackageEvent, type PackageEvent } from "../src/packageIn";

describe("bosPackage", () => {
  it("reads a package path, an error and a cancel; anything else is ignored", () => {
    expect(parsePackageEvent(JSON.stringify({ ev: "package", path: "/data/os/packages-in/cal.bosapp", name: "cal.bosapp" }))).toEqual({ kind: "file", path: "/data/os/packages-in/cal.bosapp", name: "cal.bosapp" });
    expect(parsePackageEvent(JSON.stringify({ ev: "package", path: "/x/y/z.bosapp" }))).toEqual({ kind: "file", path: "/x/y/z.bosapp", name: "z.bosapp" });
    expect(parsePackageEvent(JSON.stringify({ ev: "package", error: "too large" }))).toEqual({ kind: "error", error: "too large" });
    expect(parsePackageEvent(JSON.stringify({ ev: "package", cancelled: true }))).toEqual({ kind: "cancelled" });
    for (const bad of ["not json", JSON.stringify({ ev: "pairLink", text: "x" }), JSON.stringify({ ev: "package", path: "" })]) expect(parsePackageEvent(bad)).toBeNull();
  });

  it("says hello at start, asks the picker on pick, and hands every package on", () => {
    const sent: string[] = [];
    const c = { postMessage: (m: string) => void sent.push(m), onmessage: null as ((e: { data: string }) => void) | null };
    expect(packageChannel({ bosPackage: c })).toBe(c);
    expect(packageChannel({})).toBeNull();
    const got: PackageEvent[] = [];
    const b = new PackageBridge(c, (e) => got.push(e));
    b.pick();
    expect(sent.map((s) => JSON.parse(s).op)).toEqual(["hello", "pick"]);
    c.onmessage!({ data: JSON.stringify({ ev: "package", path: "/p/a.bosapp", name: "a.bosapp" }) });
    expect(got).toEqual([{ kind: "file", path: "/p/a.bosapp", name: "a.bosapp" }]);
  });
});
