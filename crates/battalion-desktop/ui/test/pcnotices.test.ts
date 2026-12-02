// SPDX-License-Identifier: MPL-2.0
// PCREPO-6: the poll delay and backoff, the once-per-version notice, and loading/saving what was seen.
import { describe, expect, it } from "vitest";
import type { Catalog, InstalledApp } from "../src/os";
import { vi } from "vitest";
import { allPcsOffline, findPcNotices, loadSeen, noticeTarget, pcNoticeText, pcPollDelayMs, saveSeen, startPcPoll, tabSwitched } from "../src/pcNotices";

const cat = (version: string, id = "phone"): Catalog => ({
  apps: [{ id, source: "pc:d1", compatible: true, name: "Phone", version, fromPc: true }],
  rejected: [],
  sourceErrors: [],
  fromCache: false,
  pc: [{ id: "d1", name: "Office PC", source: "pc:d1", online: true, unpaired: false }],
});
const inst = (version: string): InstalledApp => ({ id: "phone", version, state: "stopped", channel: "stable" }) as InstalledApp;

describe("pc poll", () => {
  it("uses pollMinutes (15 by default) and backs off while the PC is offline", () => {
    expect(pcPollDelayMs(undefined, 0)).toBe(15 * 60_000);
    expect(pcPollDelayMs(5, 0)).toBe(5 * 60_000);
    expect(pcPollDelayMs(5, 1)).toBe(10 * 60_000);
    expect(pcPollDelayMs(5, 2)).toBe(20 * 60_000);
    expect(pcPollDelayMs(5, 9)).toBe(20 * 60_000);
    expect(pcPollDelayMs(5, 0)).toBe(5 * 60_000);
  });
  it("sees every paired PC offline", () => {
    const c = cat("1");
    expect(allPcsOffline(c)).toBe(false);
    c.pc![0]!.online = false;
    expect(allPcsOffline(c)).toBe(true);
    expect(allPcsOffline(null)).toBe(false);
  });
});

describe("pc notices", () => {
  it("a new app asks, with the text 'New from your PC'", () => {
    const n = findPcNotices(cat("0.1.4"), [], new Set(), false)[0]!;
    expect(n).toMatchObject({ id: "phone", version: "0.1.4", kind: "new", key: "phone@0.1.4" });
    expect(pcNoticeText(n)).toBe("New from Office PC: Phone 0.1.4");
  });
  it("appears once per version", () => {
    const seen = new Set<string>();
    expect(findPcNotices(cat("0.1.4"), [], seen, false)).toHaveLength(1);
    seen.add("phone@0.1.4");
    expect(findPcNotices(cat("0.1.4"), [], seen, false)).toHaveLength(0);
    expect(findPcNotices(cat("0.1.5"), [], seen, false)).toHaveLength(1);
  });
  it("a newer version asks only while autoUpdate is off; the same or an older one never", () => {
    expect(findPcNotices(cat("0.1.5"), [inst("0.1.4")], new Set(), false)[0]!.kind).toBe("update");
    expect(findPcNotices(cat("0.1.5"), [inst("0.1.4")], new Set(), true)).toHaveLength(0);
    expect(findPcNotices(cat("0.1.4"), [inst("0.1.4")], new Set(), false)).toHaveLength(0);
    expect(findPcNotices(cat("0.1.3"), [inst("0.1.4")], new Set(), false)).toHaveLength(0);
  });
  it("round-trips what was seen", () => {
    const mem: Record<string, string> = {};
    const st = { getItem: (k: string) => mem[k] ?? null, setItem: (k: string, v: string) => void (mem[k] = v) };
    saveSeen(new Set(["a@1"]), st);
    expect([...loadSeen(st)]).toEqual(["a@1"]);
    expect(loadSeen({ getItem: () => "junk" }).size).toBe(0);
  });
});

describe("refresh and the tapped notice", () => {
  it("switching to the Your PC tab asks the PC again; other tabs do not", () => {
    const refresh = vi.fn();
    tabSwitched("browse", refresh);
    tabSwitched("installed", refresh);
    expect(refresh).not.toHaveBeenCalled();
    tabSwitched("pc", refresh);
    expect(refresh).toHaveBeenCalledTimes(1);
  });
  it("tapping the notice opens that app's entry on the Your PC tab", () => {
    expect(noticeTarget({ id: "phone" })).toEqual({ tab: "pc", page: "phone" });
  });
});

describe("startPcPoll", () => {
  it("asks at once, then every pollMinutes; offline answers lengthen the wait; foreground asks now", async () => {
    vi.useFakeTimers();
    let offline = false;
    const ask = vi.fn(async () => ({ minutes: 5, offline }));
    const p = startPcPoll(ask);
    await vi.advanceTimersByTimeAsync(0);
    expect(ask).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(5 * 60_000);
    expect(ask).toHaveBeenCalledTimes(2);
    offline = true;
    await vi.advanceTimersByTimeAsync(5 * 60_000); // 3rd ask: offline -> next wait 10 min
    expect(ask).toHaveBeenCalledTimes(3);
    await vi.advanceTimersByTimeAsync(9 * 60_000);
    expect(ask).toHaveBeenCalledTimes(3);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(ask).toHaveBeenCalledTimes(4);
    offline = false;
    p.now(); // back in the foreground
    await vi.advanceTimersByTimeAsync(0);
    expect(ask).toHaveBeenCalledTimes(5);
    await vi.advanceTimersByTimeAsync(5 * 60_000); // answered: the wait is back to 5 min
    expect(ask).toHaveBeenCalledTimes(6);
    p.stop();
    await vi.advanceTimersByTimeAsync(60 * 60_000);
    expect(ask).toHaveBeenCalledTimes(6);
    vi.useRealTimers();
  });
  it("a failing ask counts as offline and keeps polling", async () => {
    vi.useFakeTimers();
    const ask = vi.fn(async () => { throw new Error("x"); });
    const p = startPcPoll(ask);
    await vi.advanceTimersByTimeAsync(15 * 60_000);
    expect(ask).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(30 * 60_000);
    expect(ask).toHaveBeenCalledTimes(2);
    p.stop();
    vi.useRealTimers();
  });
});
