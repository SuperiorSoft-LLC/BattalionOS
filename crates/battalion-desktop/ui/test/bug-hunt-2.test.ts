// SPDX-License-Identifier: MPL-2.0
// BUG-HUNT-2: what a person met using the desktop: a snap preview away from where the window lands, a Start menu whose top is off a
// short screen, an answer drawn behind the Settings window, Enter that does nothing, and "CallError:" in front of a refusal.
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { WindowFrame } from "../kit/blocks/window-frame";
import { errText } from "../src/os";
import { armoryCallBreaks, checkOsNow } from "../src/osUpdateSafe";
import { PairSheet } from "../src/PeersSettings";
import { codeSpent } from "../src/peers";
import { OsUpdateSection } from "../src/PhoneSettings";
import { Taskbar } from "../src/Taskbar";
import { CONNECTION_LOST_TEXT, watchConnection } from "../src/connection";
import { createWebTransport, type SocketLike } from "../src/webTransport";
import { rowsIn, withPage, type FileEntry } from "../src/webFiles";
import pickerSrc from "../src/FilePicker.tsx?raw";
import appSrc from "../src/App.tsx?raw";
import usersSrc from "../src/UsersSettings.tsx?raw";

const none = () => {};

describe("the snap preview", () => {
  it("is placed from the window it belongs to, as its numbers are", () => {
    const s = renderToStaticMarkup(h(WindowFrame, { title: "Notes", snapPreview: { x: -40, y: 12, w: 400, h: 300 } }));
    const style = /data-win-part="snap-preview"[^>]*style="([^"]*)"/.exec(s)![1]!;
    expect(style).toContain("position:absolute");
    expect(style).toContain("left:-40px;top:12px");
  });
});

describe("the Start menu", () => {
  it("never grows past the top of the screen: it scrolls", () => {
    const s = renderToStaticMarkup(h(Taskbar, { items: [], installedIds: Array.from({ length: 40 }, (_, i) => `app-${i}`), label: (id: string) => id, icon: () => null, onOpen: none, onTask: none, onArmory: none, onExit: none, start: true, onStart: none } as never));
    const menu = /role="menu" aria-label="Start" class="([^"]*)"/.exec(s)![1]!;
    expect(menu).toMatch(/max-h-\[calc\(100vh-/);
    expect(menu).toContain("overflow-y-auto");
    expect(menu).not.toContain("70vh");
  });
});

describe("Check for OS updates in Settings", () => {
  it("shows its answer in Settings, not only behind it", () => {
    const s = renderToStaticMarkup(h(OsUpdateSection, { onCheckOs: none, notice: { text: "BattalionOS 0.2.22 is up to date.", tone: "ok" }, onDismiss: none }));
    expect(s).toContain("BattalionOS 0.2.22 is up to date.");
    expect(renderToStaticMarkup(h(OsUpdateSection, { onCheckOs: none, notice: null, onDismiss: none }))).not.toContain("role=\"status\"");
    // A newer OS has its own card on the desktop: Settings makes room for it.
    expect(appSrc).toMatch(/r\.kind === "available"\) \{ setSettings\(false\);/);
  });
});

describe("Settings > Users", () => {
  it("Enter sets the password, and a refusal is said without the name of an error", () => {
    expect(usersSrc).toMatch(/data-user-password-field[^/]*onKeyDown=\{\(e\) => e\.key === "Enter" && setPassword\(\)\}/);
    expect(usersSrc).not.toContain("String(e)");
  });
});

describe("a computer with no updater of its own (a server)", () => {
  it("never says it is up to date, and offers no check", async () => {
    const r = await checkOsNow({ osUpdateCheck: async () => ({ current: null, available: null }) } as never, String);
    expect(r).toEqual({ kind: "failed", text: "This BattalionOS does not look for updates itself. Update it from the computer it is paired with." });
    expect(appSrc.match(/onCheckOs=\{canCheckOs \? checkOs : undefined\}/g)).toHaveLength(2);
  });
});

describe("the server stops while the desktop is open", () => {
  const fake = () => {
    const socks: SocketLike[] = [];
    const t = createWebTransport({ url: () => "ws://x", retryMs: () => 0, socket: () => { const s = { send() {}, close() {}, onopen: null, onmessage: null, onclose: null, onerror: null } as SocketLike; socks.push(s); return s; } });
    t.listen("x", () => {});
    return { socks, t };
  };
  const tick = () => new Promise((r) => setTimeout(r, 5));

  it("the transport says the connection was lost, once, and not when the page closes it", async () => {
    const { socks, t } = fake();
    let lost = 0;
    t.onLost(() => void lost++);
    socks[0]!.onopen!();
    socks[0]!.onclose!();
    await tick();
    socks[1]!.onclose!(); // a try that failed too
    await tick();
    expect(lost).toBe(1);
    const other = fake();
    other.t.onLost(() => void lost++);
    other.socks[0]!.onopen!();
    other.t.close();
    other.socks[0]!.onclose!();
    expect(lost).toBe(1);
  });

  it("a person is told after a moment, not for a blip, and no longer than it lasts", () => {
    let gone = () => {}, back = () => {};
    const timers = new Map<number, () => void>(), seen: boolean[] = [];
    let n = 0;
    const clock = { set: (f: () => void) => (timers.set(++n, f), n), clear: (id: number) => void timers.delete(id) };
    watchConnection({ onLost: (cb) => ((gone = cb), none), onReconnect: (cb) => ((back = cb), none) }, (v) => seen.push(v), clock);
    gone();
    back(); // a blip: its timer is gone
    expect(timers.size).toBe(0);
    gone();
    timers.forEach((f) => f());
    back();
    expect(seen).toEqual([false, true, false]);
    expect(CONNECTION_LOST_TEXT).toMatch(/Trying again/);
  });
});

describe("the file picker", () => {
  const entry = (name: string, kind: "dir" | "file") => ({ name, kind, size: 1 }) as FileEntry;
  it("shows a folder's rows only while it is that folder's list, so a row always opens what it names", () => {
    const top = { at: "", entries: [entry("long", "dir"), entry("Apps", "dir")] };
    expect(rowsIn(top, "")).toEqual(top.entries);
    expect(rowsIn(top, "Apps")).toBeNull();
    expect(rowsIn(null, "")).toBeNull();
  });
  it("adds a next page to its own folder's rows, never to another's", () => {
    const one = { at: "Many", entries: [entry("1", "file")] };
    expect(withPage(one, "Many", [entry("2", "file")], true)!.entries).toHaveLength(2);
    expect(withPage(one, "", [entry("x", "file")], true)).toEqual({ at: "", entries: [entry("x", "file")] });
  });
  it("takes a double click as one", () => {
    expect(pickerSrc).toMatch(/if \(ev\.detail > 1\) return;/);
  });
});

describe("a pairing code that was tried with a typing error", () => {
  const offer = { code: "ABCD-EFGH", expiresAt: 600_000, url: null, link: null, name: "PC" };
  it("is known as used up once the computer no longer waits with it, not before its first answer", () => {
    expect(codeSpent(offer, null, false)).toBe(false);
    expect(codeSpent(offer, null, true)).toBe(true); // it waited, and no longer does
    expect(codeSpent(offer, 600_000, true)).toBe(false);
    expect(codeSpent(offer, 700_000, true)).toBe(true); // a newer code replaced it
  });
  it("is not shown any more, and a new one is one click away", () => {
    const draw = (spent: boolean) => renderToStaticMarkup(h(PairSheet, { offer, now: 0, spent, onCancel: none, onNew: none }));
    expect(draw(false)).toContain("ABCD-EFGH");
    const s = draw(true);
    expect(s).not.toContain("ABCD-EFGH");
    expect(s).not.toContain("Expires in");
    expect(s).toContain("This code was used once and no longer works.");
    expect(s).toContain("New code");
  });
});

describe("someone who is not the owner", () => {
  it("reads in plain words what their account may not do, not the name of a call and a right", () => {
    expect(errText(new Error("'os_users_list' needs the right os.users.manage, which your role does not hold"))).toBe("Your account may not see or change this. Ask the owner of this computer.");
    expect(errText("no space left")).toBe("no space left");
  });
  it("does not make the Armory look broken when it refuses them", () => {
    expect(armoryCallBreaks("os_armory_os_check", "Your account may not do that on this computer. Ask its owner. [denied]")).toBe(false);
  });
});
