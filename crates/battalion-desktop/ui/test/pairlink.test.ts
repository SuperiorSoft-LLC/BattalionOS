// SPDX-License-Identifier: MPL-2.0
// PCREPO-5: the deep link and the Scan QR button reach the same confirm: the text is untrusted, the host checks it, and nothing
// pairs without the person's Pair.
import { afterEach, describe, expect, it, vi } from "vitest";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { hostOs } from "../src/os";
import { YourPc, type PcActions } from "../src/Armory";
import { initial } from "../src/store";
import { MAX_PAIR_TEXT, NOT_A_PAIR_CODE, offerOf, pairChannel, pairConfirmText, PairBridge, parsePairEvent } from "../src/pairLink";
import { PC_HOW, PC_HOW_SCAN } from "../src/yourPc";

const GOOD = "battalion://pair?v=1&name=Office%20PC&ep=https://pc.example.com:18994&cert=aa&pub=bb&code=ABCD";

/** A fake `bosPair`: records what the shell posts; `say` is the host speaking. */
function fakeChannel() {
  const posted: unknown[] = [];
  const c = {
    onmessage: null as ((e: { data: string }) => void) | null,
    postMessage: (m: string) => void posted.push(JSON.parse(m)),
    say: (o: unknown) => c.onmessage?.({ data: JSON.stringify(o) }),
  };
  return { c, posted };
}

afterEach(() => vi.unstubAllGlobals());

describe("pairing text from a link or a scan", () => {
  it("goes to the confirm only after the host's checks pass, and never pairs", async () => {
    const check = vi.fn(async () => ({ name: "Office PC" }));
    const pair = vi.fn();
    expect(await offerOf(`  ${GOOD}\n`, check)).toEqual({ kind: "confirm", text: GOOD, name: "Office PC" });
    expect(check).toHaveBeenCalledWith(GOOD);
    expect(pair).not.toHaveBeenCalled();
    expect(pairConfirmText("Office PC")).toBe("Pair with Office PC? This phone gets the apps in Office PC's My apps.");
  });

  it("refuses bad payloads: other links, too long, or what the host refuses", async () => {
    const check = vi.fn(async (): Promise<{ name: string }> => {
      throw new Error("the certificate pin is not a SHA-256 (64 hex characters)");
    });
    expect(await offerOf("https://evil.example.com/pair?v=1", check)).toEqual({ kind: "refused", error: NOT_A_PAIR_CODE });
    expect(await offerOf("infantry://connect?url=ws://x", check)).toEqual({ kind: "refused", error: NOT_A_PAIR_CODE });
    expect(await offerOf(GOOD + "&x=" + "a".repeat(MAX_PAIR_TEXT), check)).toEqual({ kind: "refused", error: NOT_A_PAIR_CODE });
    expect(check).not.toHaveBeenCalled();
    const r = await offerOf(GOOD, check);
    expect(r.kind).toBe("refused");
    expect(r.kind === "refused" && r.error).toContain("certificate pin");
  });

  it("a cancelled scan does nothing", async () => {
    const check = vi.fn();
    expect(await offerOf(null, check)).toEqual({ kind: "none" });
    expect(await offerOf("  ", check)).toEqual({ kind: "none" });
    expect(check).not.toHaveBeenCalled();
  });

  it("checks through os_pc_pair_check, which never pairs", async () => {
    const invoke = vi.fn(async () => ({ name: "Office PC", endpoints: ["https://pc.example.com:18994"] }));
    vi.stubGlobal("__TAURI__", { core: { invoke }, event: { listen: async () => () => {} } });
    expect(await hostOs.pcPairCheck!(GOOD)).toEqual({ name: "Office PC", endpoints: ["https://pc.example.com:18994"] });
    expect(invoke).toHaveBeenCalledWith("os_pc_pair_check", { payload: GOOD });
    expect(invoke).not.toHaveBeenCalledWith("os_pc_pair", expect.anything());
  });
});

describe("bosPair channel", () => {
  it("exists only where the Android host gives it", () => {
    expect(pairChannel({})).toBeNull();
    expect(pairChannel({ bosPair: { postMessage() {}, onmessage: null } })).not.toBeNull();
  });

  it("reads only its own events", () => {
    expect(parsePairEvent('{"ev":"pairLink","text":"battalion://pair?v=1"}')).toEqual({ ev: "pairLink", text: "battalion://pair?v=1" });
    expect(parsePairEvent('{"ev":"scan","ok":false,"text":null,"error":"no scanner"}')).toEqual({ ev: "scan", ok: false, text: null, error: "no scanner" });
    expect(parsePairEvent('{"ev":"native"}')).toBeNull();
    expect(parsePairEvent("not json")).toBeNull();
  });

  it("asks for the link that opened BattalionOS, and routes later links", () => {
    const { c, posted } = fakeChannel();
    const links: string[] = [];
    new PairBridge(c, (t) => links.push(t));
    expect(posted).toEqual([{ op: "hello" }]);
    c.say({ ev: "pairLink", text: GOOD });
    c.say({ ev: "pairLink", text: null });
    c.say({ ev: "pairLink", text: GOOD });
    expect(links).toEqual([GOOD, GOOD]);
  });

  it("scan: the scanned text goes to the same check; cancel is null; no scanner is an error", async () => {
    const { c, posted } = fakeChannel();
    const b = new PairBridge(c, () => {});
    const p1 = b.scan();
    expect(posted.at(-1)).toEqual({ op: "scan" });
    c.say({ ev: "scan", ok: true, text: GOOD });
    const scanned = await p1;
    expect(scanned).toBe(GOOD);
    expect(await offerOf(scanned, async () => ({ name: "Office PC" }))).toEqual({ kind: "confirm", text: GOOD, name: "Office PC" });
    const p2 = b.scan();
    c.say({ ev: "scan", ok: true, text: null });
    expect(await p2).toBeNull();
    const p3 = b.scan();
    c.say({ ev: "scan", ok: false, text: null, error: "The code scanner is not available on this phone." });
    await expect(p3).rejects.toThrow("not available");
  });

  it("a scan that never answers ends as a cancel", async () => {
    vi.useFakeTimers();
    const { c } = fakeChannel();
    const p = new PairBridge(c, () => {}).scan(1000);
    vi.advanceTimersByTime(1001);
    expect(await p).toBeNull();
    vi.useRealTimers();
  });
});

describe("Your PC panel", () => {
  const pc = (scan: boolean): PcActions => ({
    list: async () => ({ sources: [], autoUpdate: false, pollMinutes: 1 }),
    pair: vi.fn(async () => {}),
    check: vi.fn(async () => ({ name: "Office PC" })),
    scan: scan ? async () => null : undefined,
    unpair: async () => {},
    autoUpdate: async () => {},
    changed: () => {},
  });
  const a = {} as never;

  it("shows Scan QR only where the phone can scan", () => {
    const withScan = renderToStaticMarkup(createElement(YourPc, { m: initial, a, pc: pc(true), details: () => {} }));
    expect(withScan).toContain("Scan QR");
    expect(withScan).toContain(PC_HOW_SCAN.replace(/'/g, "&#x27;").replace(/>/g, "&gt;"));
    const without = renderToStaticMarkup(createElement(YourPc, { m: initial, a, pc: pc(false), details: () => {} }));
    expect(without).not.toContain("Scan QR");
    expect(without).toContain(PC_HOW.replace(/>/g, "&gt;"));
  });

  it("an offered link does not pair by itself", () => {
    const p = pc(true);
    renderToStaticMarkup(createElement(YourPc, { m: initial, a, pc: p, details: () => {}, offer: { text: GOOD, n: 1 } }));
    expect(p.pair).not.toHaveBeenCalled();
  });
});
