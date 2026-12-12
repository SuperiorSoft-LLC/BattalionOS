// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
// REF-UI-6, UNIFY-2: one os_platform reader that never throws; the readers on it keep their defaults, and Os.platform() is the
// host's answer (no feature list in the client: a phone host no longer gets the desktop's terminal, tray or local repos).
import { afterEach, describe, expect, it } from "vitest";
import { devMark, hostOs, hostPlatform, platformInfo, taskbarGroupWindows } from "../src/os";

const g = globalThis as { __TAURI__?: unknown };
const asked: string[] = [];
const host = (invoke: () => Promise<unknown>) => { g.__TAURI__ = { core: { invoke: (cmd: string) => (asked.push(cmd), invoke()) } }; };
afterEach(() => { delete g.__TAURI__; asked.length = 0; });

describe("platformInfo", () => {
  it("no host: reads {} and the defaults, never throws", async () => {
    expect(await platformInfo()).toEqual({});
    expect(await devMark()).toBe(false);
    expect(await taskbarGroupWindows()).toBe(true);
    expect(await hostPlatform()).toBe(null);
    expect(await hostOs.platform()).toEqual({ platform: "unknown", features: [] });
  });
  it("a refused call reads as {}", async () => {
    host(() => Promise.reject("nope"));
    expect(await platformInfo()).toEqual({});
    expect(await taskbarGroupWindows()).toBe(true);
    expect(await hostOs.platform()).toEqual({ platform: "unknown", features: [] });
  });
  it("the host's os_platform answer feeds every reader", async () => {
    host(() => Promise.resolve({ dev: true, groupWindows: false, platform: "windows", features: ["terminal", "tray"] }));
    expect(await devMark()).toBe(true);
    expect(await taskbarGroupWindows()).toBe(false);
    expect(await hostPlatform()).toBe("windows");
    expect(await hostOs.platform()).toEqual({ platform: "windows", features: ["terminal", "tray"] });
    expect(new Set(asked)).toEqual(new Set(["os_platform"]));
  });
  it("a phone host's features are the phone's, not the desktop's", async () => {
    host(() => Promise.resolve({ platform: "android", features: ["osUpdate", "openWith", "pcLink"], dev: false, groupWindows: true }));
    const p = await hostOs.platform();
    expect(p.platform).toBe("android");
    for (const absent of ["terminal", "localRepos", "tray", "nativeWindows"]) expect(p.features).not.toContain(absent);
  });
});
