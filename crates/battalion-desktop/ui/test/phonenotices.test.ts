// SPDX-License-Identifier: MPL-2.0
// PUSH-1: the shell's half of the PC's notices on a phone: the route of a tapped notice (untrusted text from the PC), the
// `bosNotices` channel (hello, state, open, the switch, the permission ask) and the words in Armory > Your PC; and the PC's
// "Send a test to your phone" line.
import { describe, expect, it } from "vitest";
import { noticesChannel, noticesText, NoticesBridge, parseNoticesEvent, parseRoute, type NoticeRoute, type NoticesState } from "../src/phoneNotices";
import { testSentText } from "../src/pcRepo";

describe("a tapped notice's route", () => {
  it("opens Armory > Your PC on an app, or the app it came from", () => {
    expect(parseRoute("pc:notes")).toEqual({ kind: "pc", app: "notes" });
    expect(parseRoute("pc")).toEqual({ kind: "pc", app: null });
    expect(parseRoute("sync")).toEqual({ kind: "sync" });
    expect(parseRoute("app:agent-hub")).toEqual({ kind: "app", id: "agent-hub", route: null });
    expect(parseRoute("app:agent-hub#/tickets/1")).toEqual({ kind: "app", id: "agent-hub", route: "/tickets/1" });
  });
  it("anything else only opens BattalionOS", () => {
    for (const r of ["", null, undefined, "https://example.com", "app:../x", "app:", "pc:../../x"]) {
      const want: NoticeRoute = String(r ?? "").startsWith("pc:") ? { kind: "pc", app: null } : { kind: "none" };
      expect(parseRoute(r)).toEqual(want);
    }
  });
});

describe("the bosNotices channel", () => {
  it("parses the host's events", () => {
    expect(parseNoticesEvent('{"ev":"state","fast":true,"permitted":false,"minutes":20,"fastSeconds":30}')).toEqual({ ev: "state", state: { fast: true, permitted: false, minutes: 20, fastSeconds: 30 } });
    expect(parseNoticesEvent('{"ev":"state"}')).toEqual({ ev: "state", state: { fast: false, permitted: false, minutes: 15, fastSeconds: 60 } });
    expect(parseNoticesEvent('{"ev":"open","route":"pc:notes"}')).toEqual({ ev: "open", route: { kind: "pc", app: "notes" } });
    expect(parseNoticesEvent("not json")).toBeNull();
    expect(parseNoticesEvent('{"ev":"other"}')).toBeNull();
  });

  it("says hello, hands on the state and a tapped route, and sends the switch and the permission ask", () => {
    const sent: string[] = [];
    const c = { postMessage: (m: string) => void sent.push(m), onmessage: null as ((e: { data: string }) => void) | null };
    expect(noticesChannel({ bosNotices: c })).toBe(c);
    expect(noticesChannel({})).toBeNull();
    const opened: NoticeRoute[] = [];
    const states: NoticesState[] = [];
    const b = new NoticesBridge(c, (r) => opened.push(r), (s) => states.push(s));
    expect(JSON.parse(sent[0]!)).toEqual({ op: "hello" });
    c.onmessage!({ data: '{"ev":"state","fast":false,"permitted":true}' });
    c.onmessage!({ data: '{"ev":"open","route":"app:notes"}' });
    expect(states[0]?.permitted).toBe(true);
    expect(opened).toEqual([{ kind: "app", id: "notes", route: null }]);
    b.fast(true);
    b.permission();
    expect(sent.slice(1).map((m) => JSON.parse(m))).toEqual([{ op: "fast", on: true }, { op: "permission" }]);
  });
});

describe("the words", () => {
  const s: NoticesState = { fast: false, permitted: true, minutes: 15, fastSeconds: 60 };
  it("say how often the phone checks, and when notifications are off", () => {
    expect(noticesText(s)).toBe("BattalionOS checks your PC for notices about every 15 minutes, even while it is closed.");
    expect(noticesText({ ...s, fast: true })).toContain("every 60 seconds");
    expect(noticesText({ ...s, permitted: false })).toContain("Notifications are off for BattalionOS");
  });
  it("the PC's test line names one phone or several", () => {
    expect(testSentText(1)).toMatch(/^Sent to your phone\./);
    expect(testSentText(2)).toMatch(/^Sent to 2 phones\./);
  });
});
