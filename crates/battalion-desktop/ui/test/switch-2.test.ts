// SPDX-License-Identifier: MPL-2.0
// SWITCH-2: a paired computer that dials this one (no address for it here, e.g. a PC behind a home router seen from a server) opens
// through the pairing link: the menu says "Opens through the link" and lets it open; one that is offline, locked or unpaired still
// says why; the opened desktop is the host's address on this computer's own gateway (the tunnel host), shown full-screen with Back;
// the host's "not_available" words (Browser access off over there, no host name for the tunnel here) are shown as they are.
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { ComputerMenu, RemoteDesktopView } from "../src/ComputerSwitch";
import type { PeerList, PeerRow } from "../src/peers";
import { closedReason, computerEntries, openComputer, openRefusal, THROUGH_LINK } from "../src/switcher";

const peer = (id: string, over: Partial<PeerRow> = {}): PeerRow => ({
  id, name: id, remoteName: id, side: "listener", url: null, grants: { files: { on: true, write: true } }, pairedAt: 1, lastSeen: null, status: "online", direct: false, tunnel: true, ...over,
});
const list = (peers: PeerRow[]): PeerList => ({ peers, pairingUntil: null, capabilities: [{ id: "files", available: true }, { id: "desktop", available: true, onWhenMissing: true }], name: "droplet" });
const noop = () => {};

describe("a computer behind NAT in the computer menu", () => {
  it("opens through the link when it is online, and says so", () => {
    const entries = computerEntries(list([
      peer("home-pc"),
      peer("office", { side: "dialer", url: "https://office.example", direct: true, tunnel: false }),
      peer("old", { tunnel: false }),
      peer("laptop", { status: "offline" }),
      peer("nas", { status: "unpaired" }),
    ]));
    expect(entries.map((e) => [e.id, e.canOpen, e.note, e.hint])).toEqual([
      ["home-pc", true, null, THROUGH_LINK],
      ["office", true, null, null],
      ["old", false, "Not reachable directly yet", null],
      ["laptop", false, "Offline", null],
      ["nas", false, "Unpaired on the other side", null],
    ]);
    const html = renderToStaticMarkup(h(ComputerMenu, { here: "droplet", entries, busy: null, error: null, onPick: noop }));
    expect(html).toContain("data-computer=\"home-pc\" data-computer-open=\"true\"");
    expect(html).toContain("Opens through the link");
    expect(html).not.toMatch(/data-computer="home-pc"[^>]*disabled/);
    expect(html).toMatch(/data-computer="laptop"[^>]*disabled/);
  });

  it("a locked keystore is the dialer's matter: through the link only the link status counts", () => {
    expect(closedReason(peer("home-pc", { status: "connecting" }))).toBe("Offline");
    expect(closedReason(peer("home-pc"))).toBeNull();
  });

  it("opens the address on this computer's own gateway, full-screen with Back", async () => {
    const url = "http://peer-p1234567890a.localhost:8080/_bos/peer/enter?t=abc&ticket=def";
    const open = vi.fn(async () => ({ url, name: "Home PC", expiresAt: 1, tunnel: true }));
    const entry = computerEntries(list([peer("p1234567890a", { name: "Home PC" })]))[0]!;
    const r = await openComputer({ open }, entry);
    expect(open).toHaveBeenCalledWith("p1234567890a");
    expect(r).toEqual({ remote: { id: "p1234567890a", name: "Home PC", url } });
    if (!("remote" in r)) throw new Error("opened");
    const html = renderToStaticMarkup(h(RemoteDesktopView, { remote: r.remote, here: "droplet", phone: false, onBack: noop }));
    expect(html).toContain(`src="${url.replace(/&/g, "&amp;")}"`);
    expect(html).toContain("Back to droplet");
  });

  it("says what is missing when the host cannot serve it", async () => {
    const e = new Error("Home PC does not serve its desktop: turn on Browser access on Home PC [not_available]");
    expect(openRefusal(e, "Home PC")).toBe("Home PC does not serve its desktop: turn on Browser access on Home PC");
    const entry = computerEntries(list([peer("home-pc")]))[0]!;
    const r = await openComputer({ open: async () => { throw e; } }, entry);
    expect(r).toEqual({ error: "Home PC does not serve its desktop: turn on Browser access on Home PC" });
    // The far side's grant: the same words as SWITCH-1.
    expect(openRefusal(new Error("refused [permission]"), "Home PC")).toContain("Can open this desktop");
  });
});
