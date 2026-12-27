// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
// LOCK-PERSON-1: every listener of a desktop window names its own window, so what the host sends to one person's windows is never
// heard in another's (Tauri gives a listener that names none what is sent to any window).
import { afterEach, describe, expect, it, vi } from "vitest";
import { hostOs } from "../src/os";

afterEach(() => vi.unstubAllGlobals());

describe("the desktop's events", () => {
  const heard: unknown[][] = [];
  const event = { listen: async (...a: unknown[]) => (heard.push(a), () => {}) };
  it("are heard by this window's own label", async () => {
    vi.stubGlobal("__TAURI__", { core: {}, event, window: { getCurrentWindow: () => ({ label: "win-notes-1:sam" }) } });
    await hostOs.listen("os://os-notice", () => {});
    expect(heard.length).toBeGreaterThan(0);
    for (const a of heard) expect(a[2]).toEqual({ target: "win-notes-1:sam" });
  });
  it("a host that names no window is listened to as before", async () => {
    heard.length = 0;
    vi.stubGlobal("__TAURI__", { core: {}, event });
    await hostOs.listen("os://os-notice", () => {});
    expect(heard[0]!.slice(2)).toEqual([]);
  });
});
