// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// REF-UI-6: one os_window_info reader that never throws; the three readers on it keep their defaults.
import { afterEach, describe, expect, it } from "vitest";
import { devMark, hostPlatform, taskbarGroupWindows, windowInfo } from "../src/os";

const g = globalThis as { __TAURI__?: unknown };
const host = (invoke: () => Promise<unknown>) => { g.__TAURI__ = { core: { invoke } }; };
afterEach(() => { delete g.__TAURI__; });

describe("windowInfo", () => {
  it("no host: reads {} and the defaults, never throws", async () => {
    expect(await windowInfo()).toEqual({});
    expect(await devMark()).toBe(false);
    expect(await taskbarGroupWindows()).toBe(true);
    expect(await hostPlatform()).toBe(null);
  });
  it("a refused call reads as {}", async () => {
    host(() => Promise.reject("nope"));
    expect(await windowInfo()).toEqual({});
    expect(await taskbarGroupWindows()).toBe(true);
  });
  it("the host's answer feeds all three", async () => {
    host(() => Promise.resolve({ dev: true, groupWindows: false, platform: "windows" }));
    expect(await devMark()).toBe(true);
    expect(await taskbarGroupWindows()).toBe(false);
    expect(await hostPlatform()).toBe("windows");
  });
});
