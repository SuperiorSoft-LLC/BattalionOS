// SPDX-License-Identifier: MPL-2.0
// SWITCH-1: the computer menu in Start (this computer and each paired one with its live status; only a computer this side dials can
// be opened, the rest say why), opening one (the host's one-time sign-in address, shown full-screen with "Back to <this computer>"),
// back, the far side's refusal in plain words, and Settings' "Can open this desktop" grant. Each state is a first paint.
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { ComputerMenu, RemoteDesktopView } from "../src/ComputerSwitch";
import { PeerListView } from "../src/PeersSettings";
import { allowsDesktop, desktopPatch, type PeerList, type PeerRow } from "../src/peers";
import { closedReason, computerEntries, openComputer, openRefusal, personChanged } from "../src/switcher";
import { hostOs } from "../src/os";

const peer = (id: string, over: Partial<PeerRow> = {}): PeerRow => ({
  id, name: id, remoteName: id, side: "dialer", url: `https://${id}.example`, grants: { files: { on: true, write: true } }, pairedAt: 1, lastSeen: null, status: "online", direct: true, ...over,
});
const list = (peers: PeerRow[]): PeerList => ({ peers, pairingUntil: null, capabilities: [{ id: "files", available: true }, { id: "desktop", available: true, onWhenMissing: true }], name: "anthony-pc" });
const noop = () => {};

describe("the computer menu", () => {
  it("lists this computer and each paired one with its status; only a direct, online one opens", () => {
    const entries = computerEntries(list([
      peer("droplet"),
      peer("laptop", { side: "listener", url: null, direct: false }),
      peer("box", { status: "offline" }),
      peer("nas", { status: "locked" }),
    ]));
    expect(entries.map((e) => [e.id, e.canOpen, e.note])).toEqual([
      ["droplet", true, null],
      ["laptop", false, "Not reachable directly yet"],
      ["box", false, "Offline"],
      ["nas", false, "Unlock your keystore to connect"],
    ]);
    const html = renderToStaticMarkup(h(ComputerMenu, { here: "anthony-pc", entries, busy: null, error: null, onPick: noop }));
    expect(html).toContain("Computers");
    expect(html).toContain("anthony-pc");
    expect(html).toContain("This computer");
    expect(html).toContain("data-computer=\"droplet\" data-computer-open=\"true\"");
    expect(html).toContain("Not reachable directly yet");
    expect(html).toMatch(/data-computer="laptop"[^>]*disabled/);
  });
  it("shows nothing until a computer is paired (or for a person who may not pair)", () => {
    expect(renderToStaticMarkup(h(ComputerMenu, { here: "x", entries: computerEntries(list([])), busy: null, error: null, onPick: noop }))).toBe("");
    expect(computerEntries(null)).toEqual([]);
  });
  it("an unpaired computer says so before anything else", () => {
    expect(closedReason(peer("a", { status: "unpaired", direct: false }))).toBe("Unpaired on the other side");
  });
});

describe("another person signs in on this screen", () => {
  it("is told apart from a lock and from the same person's unlock", () => {
    expect(personChanged({ user: "sam", locked: false, switched: true })).toBe(true);
    for (const p of [{ locked: true }, { user: "owner", locked: false, switched: false }, true, null]) expect(personChanged(p)).toBe(false);
  });
});

describe("switch and back", () => {
  it("opens the address the host answered, full-screen, with Back to this computer", async () => {
    const open = vi.fn(async (id: string) => ({ url: `https://${id}.example/?ticket=abc`, name: "Droplet", expiresAt: 1 }));
    const [c] = computerEntries(list([peer("droplet")]));
    const r = await openComputer({ open }, c!);
    expect(open).toHaveBeenCalledWith("droplet");
    expect(r).toEqual({ remote: { id: "droplet", name: "Droplet", url: "https://droplet.example/?ticket=abc" } });
    if (!("remote" in r)) throw new Error("opened");
    for (const phone of [false, true]) {
      const html = renderToStaticMarkup(h(RemoteDesktopView, { remote: r.remote, here: "anthony-pc", phone, onBack: noop }));
      expect(html).toContain("Back to anthony-pc");
      expect(html).toContain("src=\"https://droplet.example/?ticket=abc\"");
      expect(html).toContain("fixed inset-0");
      expect(html).toContain(`data-layout="${phone ? "phone" : "desktop"}"`);
    }
  });
  it("asks nothing for a computer that cannot be opened, and says why", async () => {
    const open = vi.fn();
    const [c] = computerEntries(list([peer("laptop", { direct: false })]));
    expect(await openComputer({ open }, c!)).toEqual({ error: "Not reachable directly yet" });
    expect(open).not.toHaveBeenCalled();
  });
  it("says the far side's refusals in plain words", async () => {
    const [c] = computerEntries(list([peer("droplet")]));
    const r = await openComputer({ open: async () => { throw new Error("this computer does not let you open its desktop [permission]"); } }, c!);
    expect(r).toEqual({ error: expect.stringContaining("turn on \"Can open this desktop\"") });
    expect(openRefusal(new Error("that computer is offline [unreachable]"), "Droplet")).toBe("Droplet did not answer. Check that it is on and try again.");
    // An older computer, as it answers itself and as this computer's link layer words it.
    for (const t of ["os_desktop_ticket cannot be called by a paired computer", "that computer runs an older BattalionOS that cannot do this yet. Update BattalionOS on it, then try again"]) {
      expect(openRefusal(new Error(`${t} [unsupported]`), "Droplet")).toBe("Droplet runs an older BattalionOS. Update BattalionOS on Droplet to open it from here.");
    }
    expect(openRefusal(new Error("x is not reachable directly from this computer yet [not_reachable]"), "x")).toContain("not reachable directly");
  });
});

describe("Settings > Paired computers: Can open this desktop", () => {
  it("is off without a desktop row, follows the grant, and sends only the desktop grant", () => {
    expect(allowsDesktop(peer("a"))).toBe(false);
    expect(allowsDesktop(peer("a", { grants: { desktop: { on: true, write: false } } }))).toBe(true);
    expect(allowsDesktop(peer("a", { grants: { desktop: { on: false, write: false } } }))).toBe(false);
    expect(desktopPatch(false)).toEqual({ desktop: { on: false, write: false } });
    const html = renderToStaticMarkup(h(PeerListView, { peers: [peer("pc")], now: 0, onRename: noop, onChanges: noop, onDesktop: noop, onUnpair: noop }));
    expect(html).toContain("Can open this desktop");
    expect(html).toContain("data-peer-desktop");
  });
});

describe("the call", () => {
  it("is os_peer_open", async () => {
    const invoke = vi.fn(async () => ({ url: "https://a/?ticket=t", name: "a", expiresAt: 1 }));
    vi.stubGlobal("__TAURI__", { core: { invoke }, event: { listen: async () => () => {} }, window: {} });
    try {
      await hostOs.peers!.open!("p1");
      expect(invoke.mock.calls).toEqual([["os_peer_open", { id: "p1" }]]);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
