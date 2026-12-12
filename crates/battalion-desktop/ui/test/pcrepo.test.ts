// SPDX-License-Identifier: MPL-2.0
// PCREPO-3: the Settings text for phone sharing (status line, countdown, dates) and the in-app QR.
import { describe, expect, it } from "vitest";
import { countdown, dateText, qrPath, statusLine, type PcRepoStatus } from "../src/pcRepo";

const base: PcRepoStatus = { enabled: false, lan: false, port: 18994, listening: null, error: null, certPin: null, publisherKey: null, devices: 0, pairCodeUntil: null, notices: true, queuedNotices: 0 };

describe("statusLine", () => {
  it("off", () => expect(statusLine(base)).toEqual({ tone: "off", text: "Off. Nothing is listening." }));
  it("listening on loopback", () => expect(statusLine({ ...base, enabled: true, listening: "127.0.0.1:18994" }).text).toBe("Listening on 127.0.0.1:18994 (this PC only)"));
  it("listening on the LAN", () => expect(statusLine({ ...base, enabled: true, lan: true, listening: "0.0.0.0:18994" }).text).toContain("(home network)"));
  it("an error names the port", () => expect(statusLine({ ...base, enabled: true, error: "port in use" })).toEqual({ tone: "error", text: "Not listening on port 18994: port in use" }));
});

describe("countdown", () => {
  it("formats m:ss", () => expect(countdown(600_000, 0)).toBe("10:00"));
  it("rounds up partial seconds", () => expect(countdown(61_500, 0)).toBe("1:02"));
  it("never goes below zero", () => expect(countdown(0, 5_000)).toBe("0:00"));
});

describe("dateText", () => {
  it("null is never", () => expect(dateText(null)).toBe("never"));
  it("a date has the year", () => expect(dateText(Date.UTC(2026, 5, 15))).toContain("2026"));
});

describe("qrPath", () => {
  it("encodes the payload with a quiet zone", () => {
    const { size, d } = qrPath("battalion://pair?v=1&c=ABC123");
    expect(size).toBeGreaterThanOrEqual(21 + 8);
    expect(d.startsWith("M4 4h1v1h-1z")).toBe(true); // the top-left finder pattern starts dark
  });
});
