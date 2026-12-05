// SPDX-License-Identifier: MPL-2.0
// SVC-APP-2: an app asks for the OS keystore (the sheet names it and its reason), and every app page hears the OS session.
import { describe, expect, it } from "vitest";
import { requestReason } from "../src/keystore";
import { sessionEvents, type FrameEntry } from "../src/frames";

describe("the keystore request from an app", () => {
  it("names the app and its reason, and says what to do", () => {
    expect(requestReason({ id: "services", name: "Services", reason: "sign in to your server" }, true)).toBe("Services needs the keystore: sign in to your server. Unlock it to go on.");
    expect(requestReason({ id: "services", name: "Services" }, false)).toBe("Services needs the keystore. There is none yet: create your passphrase to go on.");
    expect(requestReason({ id: "x", name: "X", reason: "   " }, true)).toBe("X needs the keystore. Unlock it to go on.");
  });
});

describe("os_session", () => {
  it("goes to every frame with a window, at its own origin", () => {
    const a = {}, b = {};
    const frames: FrameEntry[] = [
      { id: "a", origin: "http://127.0.0.1:1", window: a },
      { id: "b", origin: "http://127.0.0.1:2", window: b },
      { id: "gone", origin: "http://127.0.0.1:3", window: null },
    ];
    const out = sessionEvents(frames, true);
    expect(out.map((r) => [r.to, r.origin])).toEqual([[a, "http://127.0.0.1:1"], [b, "http://127.0.0.1:2"]]);
    expect(out[0]!.message).toEqual({ bos: 1, event: "os_session", locked: true });
    expect(sessionEvents(frames, false)[1]!.message.locked).toBe(false);
  });
});
