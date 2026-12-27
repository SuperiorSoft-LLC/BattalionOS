// SPDX-License-Identifier: MPL-2.0
// PAIR-FIX-1: opening a paired computer ends in its desktop or in a plain message, never in an endless "Loading..."; a page in a
// frame never uses the desktop's bridge; the desktop's own pages draw nothing inside a stranger's frame.
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it, vi } from "vitest";
import { FRAME_MAY, RemoteDesktopView } from "../src/ComputerSwitch";
import { DidNotLoad, LoadingCover } from "../src/LoadingCover";
import { isDesktopHost, pickOs } from "../src/os";
import { farState, framedByStranger, OPEN_WAIT_MS, openingNotice, tellAround, within } from "../src/remoteReady";
import { openComputer, type ComputerEntry } from "../src/switcher";
import { errorCode } from "../src/peers";
import type { WebAuth } from "../src/webTransport";

afterEach(() => vi.unstubAllGlobals());
const framed = (post: (...a: unknown[]) => void = () => {}) => {
  const w: Record<string, unknown> = { parent: { postMessage: post } };
  w.self = w;
  w.top = {};
  vi.stubGlobal("window", w);
};
const remote = { id: "p", name: "srv", url: "http://127.0.0.1:8820/?ticket=t", tells: true };
const view = (initial: object, over: object = {}) => renderToStaticMarkup(h(RemoteDesktopView, { remote, here: "pc", phone: false, onBack: () => {}, onRetry: () => {}, initial, ...over }));

describe("the bridge belongs to the window's own page", () => {
  it("is used by a top page, never by a page in a frame", async () => {
    vi.stubGlobal("__TAURI__", { core: { invoke: async () => null }, event: { listen: async () => () => {} } });
    expect(isDesktopHost()).toBe(true);
    framed();
    expect(isDesktopHost()).toBe(false);
    // The page then asks its own server who is signed in.
    const session = vi.fn(async () => ({ signedIn: false, login: true }));
    const assign = vi.fn();
    expect(await pickOs({ auth: { session } as unknown as WebAuth, location: { protocol: "http:", host: "127.0.0.1:8820", assign } })).toBeNull();
    expect(session).toHaveBeenCalled();
    expect(assign).toHaveBeenCalledWith("login.html");
  });
  it("the desktop's own pages draw nothing in a stranger's frame; a server's page is meant to be framed", () => {
    vi.stubGlobal("location", { protocol: "http:", hostname: "tauri.localhost" });
    expect(framedByStranger()).toBe(false);
    framed();
    expect(framedByStranger()).toBe(true);
    vi.stubGlobal("location", { protocol: "http:", hostname: "127.0.0.1" });
    expect(framedByStranger()).toBe(false);
  });
  it("the server's frame may not navigate the window or read the clipboard", () => {
    expect(FRAME_MAY).not.toContain("top-navigation");
    const html = view({});
    expect(html).toContain(`sandbox="${FRAME_MAY}"`);
    expect(html).not.toContain("clipboard-read");
  });
});

describe("an opening ends", () => {
  it("believes only its own frame, at the address opened, and only known states", () => {
    const f = {};
    const ok = { source: f, origin: "http://127.0.0.1:8820", data: { bosDesktop: "ready" } };
    expect(farState(ok, f, remote.url)).toBe("ready");
    expect(farState({ ...ok, source: {} }, f, remote.url)).toBeNull();
    expect(farState({ ...ok, origin: "http://evil.example" }, f, remote.url)).toBeNull();
    expect(farState({ ...ok, data: { bosDesktop: "<b>hi</b>" } }, f, remote.url)).toBeNull();
    expect(farState({ ...ok, data: null }, f, remote.url)).toBeNull();
    expect(farState(ok, null, remote.url)).toBeNull();
  });
  it("is at most 10 s, with Try again and Back to this computer", () => {
    expect(OPEN_WAIT_MS).toBeLessThanOrEqual(10_000);
    expect(view({})).not.toContain("data-remote-failed");
    const late = view({ late: true, loaded: true });
    expect(late).toContain("srv&#x27;s desktop did not open");
    expect(late).toContain("Try again");
    expect(late).toContain("Back to this computer");
    expect(view({ late: true, loaded: true, state: "ready" })).not.toContain("data-remote-failed");
    expect(view({ late: true }, { error: "srv did not answer." })).toContain("srv did not answer.");
  });
  it("says a lost sign-in and a refused address at once; an older computer gets a note, not a cover", () => {
    const o = { state: null, tells: true, loaded: true, late: false } as const;
    expect(openingNotice("srv", o)).toBeNull();
    expect(openingNotice("srv", { ...o, state: "sign_in" })).toMatchObject({ kind: "cover", text: expect.stringContaining("signed in") });
    expect(openingNotice("srv", { ...o, state: "address" })).toMatchObject({ kind: "cover", text: expect.stringContaining("address") });
    expect(openingNotice("srv", { ...o, tells: false, late: true })!.kind).toBe("note");
    expect(openingNotice("srv", { ...o, tells: false, loaded: false, late: true })!.kind).toBe("cover");
  });
  it("a computer that never answers the click is a refusal too", async () => {
    const c = { id: "p", name: "srv", canOpen: true } as ComputerEntry;
    expect(await openComputer({ open: () => new Promise(() => {}) }, c, 5)).toEqual({ error: "srv did not answer. Check that it is on and try again." });
    await expect(within(Promise.resolve(1), 5, "x")).resolves.toBe(1);
    expect(await openComputer({ open: async () => ({ url: "http://a/", name: "", expiresAt: 1, tellsState: true }) }, c)).toEqual({ remote: { id: "p", name: "srv", url: "http://a/", tells: true } });
  });
  it("the far page tells the window around it, and nobody when it is not framed", () => {
    const post = vi.fn();
    tellAround("ready");
    framed(post);
    tellAround("ready");
    expect(post.mock.calls).toEqual([[{ bosDesktop: "ready" }, "*"]]);
  });
  it("the desktop's own Loading ends, and a refused address is said", async () => {
    expect(renderToStaticMarkup(h(LoadingCover, {}))).toContain("Loading…");
    expect(renderToStaticMarkup(h(LoadingCover, { waitMs: 0 }))).toContain("Try again");
    expect(renderToStaticMarkup(h(DidNotLoad, { text: "why" }))).toContain("why");
    const e = await pickOs({ auth: { session: async () => ({ signedIn: true, login: true, openAt: "https://os.example" }) } as unknown as WebAuth }).then(() => null, (x) => x);
    expect(String(e)).toContain("https://os.example");
    // main.tsx reads the code this way, to tell the window around it.
    expect(errorCode(e)).toBe("address");
  });
});
