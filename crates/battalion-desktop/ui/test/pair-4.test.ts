// SPDX-License-Identifier: MPL-2.0
// PAIR-4: Settings > Paired computers: the pairing code and its countdown, Add a computer (link or address + code, the confirm,
// a locked keystore), rename, the Allow changes grant, the Unpair confirm, and the owner-only card. Each state is a first paint.
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { AddSheet, PairSheet, PeerListView, PeersDenied, PeersSettings } from "../src/PeersSettings";
import { allowsChanges, changesPatch, errorCode, isNoRight, lastSeenText, pageAddress, parseTarget, refusalText, sortPeers, statusView, type PairOffer, type PeerRow, type PeersApi } from "../src/peers";
import { hostOs } from "../src/os";

const peer = (id: string, over: Partial<PeerRow> = {}): PeerRow => ({
  id, name: id, remoteName: id, side: "dialer", url: "https://far.example", grants: { files: { on: true, write: true } }, pairedAt: 1, lastSeen: null, status: "offline", ...over,
});
const noop = () => {};
const offer = (over: Partial<PairOffer> = {}): PairOffer => ({ code: "K7Q-29XM", expiresAt: 600_000, url: "https://os.example", link: "battalion://peer?v=1&e=https%3A%2F%2Fos.example&k=K7Q-29XM", name: "droplet-1", ...over });

describe("pairing code", () => {
  it("shows the link, the code, a QR and the 10-minute countdown", () => {
    const html = renderToStaticMarkup(h(PairSheet, { offer: offer(), now: 0, onCancel: noop }));
    expect(html).toContain("K7Q-29XM");
    expect(html).toContain("battalion://peer?v=1&amp;e=");
    expect(html).toContain("Pairing QR code");
    expect(html).toContain("Expires in 10:00");
    expect(html).toContain("Cancel");
  });
  it("counts down and says when the code expired", () => {
    expect(renderToStaticMarkup(h(PairSheet, { offer: offer(), now: 61_000, onCancel: noop }))).toContain("Expires in 8:59");
    expect(renderToStaticMarkup(h(PairSheet, { offer: offer(), now: 600_000, onCancel: noop }))).toContain("The code expired");
  });
  it("without an address shows the code only and says why", () => {
    const html = renderToStaticMarkup(h(PairSheet, { offer: offer({ link: null, url: null }), now: 0, onCancel: noop }));
    expect(html).toContain("data-peers-no-link");
    expect(html).not.toContain("data-peers-link");
  });
});

describe("the address in the link", () => {
  it("is the page's origin in a browser when https or loopback, else left to the host", () => {
    expect(pageAddress({ protocol: "https:", hostname: "os.example", origin: "https://os.example" })).toBe("https://os.example");
    expect(pageAddress({ protocol: "http:", hostname: "127.0.0.1", origin: "http://127.0.0.1:8820" })).toBe("http://127.0.0.1:8820");
    expect(pageAddress({ protocol: "http:", hostname: "192.168.1.5", origin: "http://192.168.1.5" })).toBeUndefined();
    expect(pageAddress({ protocol: "tauri:", hostname: "localhost", origin: "tauri://localhost" })).toBeUndefined();
    expect(pageAddress(undefined)).toBeUndefined();
  });
});

describe("add a computer", () => {
  it("takes a pairing link, or an address and a code", () => {
    expect(parseTarget("battalion://peer?v=1&e=https%3A%2F%2Fos.example&k=ABC", "")).toEqual({ target: { link: "battalion://peer?v=1&e=https%3A%2F%2Fos.example&k=ABC" }, url: "https://os.example" });
    expect(parseTarget("https://os.example", " ABC ")).toEqual({ target: { url: "https://os.example", code: "ABC" }, url: "https://os.example" });
    expect(parseTarget("https://os.example", "")).toBeNull();
    expect(parseTarget("battalion://peer?v=1&e=x", "")).toBeNull();
    expect(parseTarget("os.example", "ABC")).toBeNull();
  });
  it("asks for the code only when no link was pasted", () => {
    expect(renderToStaticMarkup(h(AddSheet, { onPair: () => Promise.resolve(), onCancel: noop }))).toContain("data-peers-add-code");
    expect(renderToStaticMarkup(h(AddSheet, { onPair: () => Promise.resolve(), onCancel: noop, initialText: "battalion://peer?v=1&e=https%3A%2F%2Fa&k=1" }))).not.toContain("data-peers-add-code");
  });
  it("names the other computer in the confirm when the link carries its name (PAIR-FU)", () => {
    const link = "battalion://peer?v=1&e=https%3A%2F%2Fos.example&k=ABC&n=droplet-1";
    expect(parseTarget(link, "")?.name).toBe("droplet-1");
    const html = renderToStaticMarkup(h(AddSheet, { onPair: () => Promise.resolve(), onCancel: noop, initialText: link, initialConfirm: true }));
    expect(html).toContain("droplet-1");
    expect(html).toContain("https://os.example");
    expect(html).toMatch(/Pair with .*droplet-1.*\(.*https:\/\/os\.example.*\)\?/);
  });
  it("keeps the pairing code on one line (PAIR-FU, phone width)", () => {
    const html = renderToStaticMarkup(h(PairSheet, { offer: { code: "ABCD-EFGH-JKMN-PQRS", expiresAt: 10, url: null, link: null, name: "pc" }, now: 0, onCancel: noop }));
    expect(html.match(/<p[^>]*data-peers-code[^>]*>/)?.[0]).toContain("whitespace-nowrap");
  });
  it("confirms the address with Allow changes on before Pair", () => {
    const html = renderToStaticMarkup(h(AddSheet, { onPair: () => Promise.resolve(), onCancel: noop, initialText: "https://os.example", initialCode: "ABC", initialConfirm: true }));
    expect(html).toContain("Pair with <span class=\"font-medium break-all\">https://os.example</span>?");
    expect(html.match(/<button[^>]*data-peers-allow-write[^>]*>/)?.[0]).toContain("aria-checked=\"true\"");
    expect(html).toContain("data-peers-do-pair");
  });
  it("refuses clearly on a locked keystore", () => {
    const e = new Error("the keystore refused the pairing secret: locked [locked]");
    expect(errorCode(e)).toBe("locked");
    const text = refusalText(e);
    expect(text).toContain("The keystore is locked");
    const html = renderToStaticMarkup(h(AddSheet, { onPair: () => Promise.reject(e), onCancel: noop, initialText: "https://os.example", initialCode: "ABC", initialError: text }));
    expect(html).toContain("role=\"alert\"");
    expect(html).toContain("The keystore is locked");
    expect(refusalText("no keystore [no_vault]")).toContain("no keystore yet");
    expect(refusalText("wrong code [pair_refused]")).toBe("The other computer refused the code: wrong code");
  });
});

describe("the list", () => {
  it("draws name, status and last seen; online first", () => {
    const html = renderToStaticMarkup(h(PeerListView, { peers: [peer("zed", { status: "online" }), peer("al", { lastSeen: 1000 })], now: 1000 + 5 * 60_000, onRename: noop, onChanges: noop, onUnpair: noop }));
    expect(html).toContain("Online");
    expect(html).toContain("Offline");
    expect(html).toContain("Last seen 5 min ago");
    expect(html).toContain("Online now");
    expect(sortPeers([peer("al"), peer("zed", { status: "online" })]).map((p) => p.id)).toEqual(["zed", "al"]);
    expect(renderToStaticMarkup(h(PeerListView, { peers: [], now: 0, onRename: noop, onChanges: noop, onUnpair: noop }))).toContain("No computer is paired yet.");
  });
  it("names each status in words", () => {
    expect(statusView("locked").text).toBe("Keystore locked");
    expect(statusView("unpaired").text).toBe("Unpaired on the other side");
    expect(statusView(undefined).text).toBe("Offline");
    expect(lastSeenText({ lastSeen: null, status: "offline" }, 0)).toBe("never");
  });
  it("renames in place", () => {
    const html = renderToStaticMarkup(h(PeerListView, { peers: [peer("pc", { name: "Anthony PC" })], now: 0, onRename: noop, onChanges: noop, onUnpair: noop, initialRenaming: "pc" }));
    expect(html).toContain("data-peer-rename-field");
    expect(html).toContain("value=\"Anthony PC\"");
    expect(html).toContain("data-peer-rename-save");
  });
  it("Allow changes is the files write grant", () => {
    expect(allowsChanges(peer("a"))).toBe(true);
    expect(allowsChanges(peer("a", { grants: { files: { on: true, write: false } } }))).toBe(false);
    expect(allowsChanges(peer("a", { grants: {} }))).toBe(false);
    expect(changesPatch(false)).toEqual({ files: { on: true, write: false } });
  });
  it("asks before Unpair", () => {
    const closed = renderToStaticMarkup(h(PeerListView, { peers: [peer("pc")], now: 0, onRename: noop, onChanges: noop, onUnpair: noop }));
    expect(closed).not.toContain("data-peer-unpair-confirm");
    const open = renderToStaticMarkup(h(PeerListView, { peers: [peer("pc")], now: 0, onRename: noop, onChanges: noop, onUnpair: noop, initialUnpairing: "pc" }));
    expect(open).toContain("role=\"alertdialog\"");
    expect(open).toContain("Unpair pc?");
  });
  it("says what an unpaired computer that is off cannot be told", () => {
    const on = renderToStaticMarkup(h(PeerListView, { peers: [peer("pc", { status: "online" })], now: 0, onRename: noop, onChanges: noop, onUnpair: noop, initialUnpairing: "pc" }));
    expect(on).not.toContain("up to an hour");
    for (const status of ["offline", "locked", "connecting"] as const) {
      const open = renderToStaticMarkup(h(PeerListView, { peers: [peer("pc", { status })], now: 0, onRename: noop, onChanges: noop, onUnpair: noop, initialUnpairing: "pc" }));
      expect(open).toContain("stay signed in for up to an hour");
      expect(open).toContain("unpair on pc too");
    }
  });
});

describe("owner only", () => {
  it("knows the host's refusal of os.peers.manage", () => {
    expect(isNoRight(new Error("'os_peer_list' needs the right os.peers.manage, which your role does not hold"))).toBe(true);
    expect(isNoRight(new Error("locked [locked]"))).toBe(false);
    expect(renderToStaticMarkup(h(PeersDenied))).toContain("Only the owner");
  });
  it("says it is reading before the list arrives", () => {
    const never = new Promise<never>(() => {});
    const api: PeersApi = { list: () => never, start: () => never, cancel: () => never, add: () => never, set: () => never, remove: () => never };
    expect(renderToStaticMarkup(h(PeersSettings, { api }))).toContain("Reading…");
  });
});

describe("the calls", () => {
  it("are the PAIR-1 commands, nothing new", async () => {
    const invoke = vi.fn(async () => ({}));
    vi.stubGlobal("__TAURI__", { core: { invoke }, event: { listen: async () => () => {} }, window: {} });
    try {
      const p = hostOs.peers!;
      await p.list();
      await p.start();
      await p.cancel();
      await p.add({ link: "battalion://peer?v=1&e=a&k=b" }, false);
      await p.add({ url: "https://a", code: "C" }, true);
      await p.set("id1", { grants: changesPatch(true) });
      await p.set("id1", { name: "Desk" });
      await p.remove("id1");
      expect(invoke.mock.calls).toEqual([
        ["os_peer_list", undefined],
        ["os_peer_pair_start", {}],
        ["os_peer_pair_cancel", undefined],
        ["os_peer_add", { link: "battalion://peer?v=1&e=a&k=b", allowWrite: false }],
        ["os_peer_add", { url: "https://a", code: "C", allowWrite: true }],
        ["os_peer_set", { id: "id1", grants: { files: { on: true, write: true } } }],
        ["os_peer_set", { id: "id1", name: "Desk" }],
        ["os_peer_remove", { id: "id1" }],
      ]);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
