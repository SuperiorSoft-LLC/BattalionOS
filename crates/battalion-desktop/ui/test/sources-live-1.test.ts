// SPDX-License-Identifier: MPL-2.0
// SOURCES-LIVE-1: where apps come from changed: every app page hears one generic event, whatever changed and whichever app it is.
import { describe, expect, it } from "vitest";
import { sourcesEvents, type FrameEntry } from "../src/frames";

describe("os_sources_changed", () => {
  const a = {}, b = {};
  const frames: FrameEntry[] = [
    { id: "armory", origin: "http://127.0.0.1:1", window: a },
    { id: "notes", origin: "http://127.0.0.1:2", window: b },
    { id: "closed", origin: "http://127.0.0.1:3", window: null },
  ];

  it("goes to every frame with a window, at its own origin, with what changed", () => {
    const change = { what: ["local", "updates"], sources: ["local:Dropped"], updates: [{ id: "notes", installed: "1.0.0", available: "1.0.1" }] };
    const out = sourcesEvents(frames, change);
    expect(out.map((r) => [r.to, r.origin])).toEqual([[a, "http://127.0.0.1:1"], [b, "http://127.0.0.1:2"]]);
    expect(out[0]!.message).toEqual({ bos: 1, event: "os_sources_changed", ...change });
    expect(out[1]!.message).toEqual(out[0]!.message);
  });

  it("is still a well formed event when the host sent something odd", () => {
    const m = sourcesEvents(frames, null)[0]!.message;
    expect(m).toEqual({ bos: 1, event: "os_sources_changed", what: [], sources: [], updates: [] });
    expect(sourcesEvents(frames, { bos: 2, event: "other" })[0]!.message.event).toBe("os_sources_changed");
  });
});
