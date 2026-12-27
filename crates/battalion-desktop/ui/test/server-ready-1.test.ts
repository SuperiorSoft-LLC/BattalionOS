// SPDX-License-Identifier: MPL-2.0
// SERVER-READY-1: a server left alone has a locked keystore; the paired desktop and the server's own desktop say what waits for it.
// SERVER-UNATTENDED-1: its backups and its sites' keys do not any more, so the words changed with it.
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import appSrc from "../src/App.tsx?raw";
import { OsNoticeToasts } from "../src/OsNoticeViews";
import { addNotice } from "../src/osNotices";
import { PeerWaits } from "../src/PeersSettings";
import type { PeerRow } from "../src/peers";
import { keystoreWaits, lookAtServers, tell, waitsNotice, waitsText } from "../src/serverKeystore";

const apps = [{ id: "services", installed: true }];
const peer = (over: Partial<PeerRow> = {}): PeerRow => ({ id: "p1", name: "srv", remoteName: "srv", side: "dialer", url: "https://os.example.com", grants: {}, pairedAt: 1, lastSeen: null, status: "online", ...over });

describe("a locked keystore on a server", () => {
  it("matters only when there is one, it is locked, and Services keeps keys in it", () => {
    expect(keystoreWaits({ keystore: { exists: true, unlocked: false }, apps })).toBe(true);
    expect(keystoreWaits({ keystore: { exists: true, unlocked: true }, apps })).toBe(false);
    expect(keystoreWaits({ keystore: { exists: false, unlocked: false }, apps })).toBe(false);
    expect(keystoreWaits({ keystore: { exists: true, unlocked: false }, apps: [{ id: "services", installed: false }] })).toBe(false);
  });
  it("asks the online servers this computer dials, and leaves out one that does not answer", async () => {
    const setup = vi.fn(async (id: string) => {
      if (id === "p3") throw new Error("no answer [timeout]");
      return { keystore: { exists: true, unlocked: id === "p2" }, apps };
    });
    const list = async () => ({ name: "me", peers: [peer(), peer({ id: "p2", name: "two" }), peer({ id: "p3" }), peer({ id: "p4", status: "offline" }), peer({ id: "p5", side: "listener" as PeerRow["side"] })] }) as never;
    expect(await lookAtServers({ list, setup })).toEqual([{ id: "p1", name: "srv", waits: true }, { id: "p2", name: "two", waits: false }]);
    expect(setup).toHaveBeenCalledTimes(3);
    expect(await lookAtServers({ list: async () => Promise.reject(new Error("no right")), setup })).toEqual([]);
  });
  it("is told once each time it locks, and taken back when it is unlocked", () => {
    expect(tell(new Set(), [{ id: "p1", waits: true }, { id: "p2", waits: false }])).toEqual({ post: ["p1"], retract: [] });
    expect(tell(new Set(["p1"]), [{ id: "p1", waits: true }])).toEqual({ post: [], retract: [] });
    expect(tell(new Set(["p1"]), [{ id: "p1", waits: false }])).toEqual({ post: [], retract: ["p1"] });
    // No answer is not "unlocked".
    expect(tell(new Set(["p1"]), [])).toEqual({ post: [], retract: [] });
  });
  it("says what stops, what goes on, and where to unlock it", () => {
    const row = renderToStaticMarkup(h(PeerWaits, { name: "srv" }));
    for (const t of ["certificates and their backups go on", "unlock it once", "Start &gt; Computers &gt; srv"]) expect(row).toContain(t);
    expect(waitsText("srv")).toContain("cannot edit what its sites say");
    expect(waitsText("srv")).not.toMatch(/no backups|not renew/);
    const list = addNotice([], waitsNotice("p1", "srv"), "k", 1);
    const html = renderToStaticMarkup(h(OsNoticeToasts, { n: { list, open: vi.fn(), hide: vi.fn(), dismiss: vi.fn(), clear: vi.fn() } }));
    expect(html).toContain("Its sites cannot be edited until its keystore is unlocked");
    expect(html).not.toContain("No backups");
    expect(html).toContain("Open</button>");
    expect(waitsNotice(null, "This server").tag).not.toBe(waitsNotice("p1", "srv").tag);
  });
  it("the shell asks for the paired servers and, on a server, for itself", () => {
    expect(appSrc).toContain("useServerKeystores(os.peers, ownWaits, osNotices.post, osNotices.retract)");
  });
});
