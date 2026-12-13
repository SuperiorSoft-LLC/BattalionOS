// SPDX-License-Identifier: MPL-2.0
// OS-NOTIFY-1 ("It is an OS"): an app's notice shows inside BattalionOS (a desktop toast and the tray's list), never as a host
// OS toast. The state rules and the kit views, without a window.
import osSrc from "../src/os.ts?raw";
import appSrc from "../src/App.tsx?raw";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { addNotice, dropNotice, hideToast, LIST_MAX, noticeLine, toastsOf, trayLabel, TOASTS_SHOWN, type OsNotice } from "../src/osNotices";
import { OsNoticeToasts, OsNoticeTray, type OsNotices } from "../src/OsNoticeViews";
import type { OsNoticeIn } from "../src/os";

const n = (over: Partial<OsNoticeIn> = {}): OsNoticeIn => ({ id: "services", app: "Services", title: "Approve deploy?", text: "web-1 waits", tag: null, route: null, ...over });
const view = (list: OsNotice[]): OsNotices => ({ list, open: vi.fn(), hide: vi.fn(), dismiss: vi.fn(), clear: vi.fn() });

describe("in-OS notice state", () => {
  it("a new notice is first in the list and shows as a toast", () => {
    const l = addNotice(addNotice([], n({ title: "one" }), "k1", 1), n({ title: "two" }), "k2", 2);
    expect(l.map((x) => x.title)).toEqual(["two", "one"]);
    expect(l.every((x) => x.toast)).toBe(true);
  });
  it("a repeat with the same app and tag replaces the earlier one; another app's tag or no tag stacks", () => {
    let l = addNotice([], n({ tag: "approval", title: "old" }), "k1", 1);
    l = addNotice(l, n({ id: "other", tag: "approval" }), "k2", 2);
    l = addNotice(l, n({ tag: null }), "k3", 3);
    l = addNotice(l, n({ tag: "approval", title: "new" }), "k4", 4);
    expect(l.map((x) => x.key)).toEqual(["k4", "k3", "k2"]);
    expect(l[0]!.title).toBe("new");
  });
  it("the list keeps at most LIST_MAX notices, dropping the oldest", () => {
    let l: OsNotice[] = [];
    for (let i = 0; i < LIST_MAX + 5; i++) l = addNotice(l, n({ title: `t${i}` }), `k${i}`, i);
    expect(l).toHaveLength(LIST_MAX);
    expect(l[0]!.title).toBe(`t${LIST_MAX + 4}`);
  });
  it("hiding a toast keeps the notice in the list; dropping removes it", () => {
    const l = addNotice(addNotice([], n(), "k1", 1), n({ title: "b" }), "k2", 2);
    const h = hideToast(l, "k1");
    expect(h).toHaveLength(2);
    expect(toastsOf(h).map((x) => x.key)).toEqual(["k2"]);
    expect(dropNotice(h, "k2").map((x) => x.key)).toEqual(["k1"]);
  });
  it("at most TOASTS_SHOWN toasts show at once, the newest", () => {
    let l: OsNotice[] = [];
    for (let i = 0; i < TOASTS_SHOWN + 2; i++) l = addNotice(l, n({ title: `t${i}` }), `k${i}`, i);
    expect(toastsOf(l).map((x) => x.key)).toEqual(Array.from({ length: TOASTS_SHOWN }, (_, i) => `k${TOASTS_SHOWN + 1 - i}`));
  });
  it("labels name the count and the app", () => {
    expect(trayLabel(0)).toBe("Notifications: none");
    expect(trayLabel(3)).toBe("Notifications: 3 new");
    expect(noticeLine(n())).toBe("Services: Approve deploy?");
  });
});

describe("in-OS notice views", () => {
  it("the desktop toast is a kit notice card naming the app, the title and the text, with Open and Close", () => {
    const html = renderToStaticMarkup(createElement(OsNoticeToasts, { n: view(addNotice([], n(), "k1", 1)) }));
    expect(html).toContain('data-os-toast="services"');
    expect(html).toContain("Services");
    expect(html).toContain("Approve deploy?");
    expect(html).toContain("web-1 waits");
    expect(html).toContain(">Open<");
    expect(html).toContain('aria-label="Dismiss Services: Approve deploy?"');
  });
  it("no toast is drawn when every toast has gone (the notice stays in the tray)", () => {
    const html = renderToStaticMarkup(createElement(OsNoticeToasts, { n: view(hideToast(addNotice([], n(), "k1", 1), "k1")) }));
    expect(html).toBe("");
  });
  it("the tray bell shows how many notices wait", () => {
    const l = addNotice(addNotice([], n(), "k1", 1), n({ title: "b" }), "k2", 2);
    const html = renderToStaticMarkup(createElement(OsNoticeTray, { n: view(l) }));
    expect(html).toContain('aria-label="Notifications: 2 new"');
    expect(html).toContain('data-os-notice-count="2"');
    expect(renderToStaticMarkup(createElement(OsNoticeTray, { n: view([]) }))).not.toContain("data-os-notice-count");
  });
});

describe("the shell wires it", () => {
  it("listens to os://os-notice and clicks through os_notice_click; no host toast from the shell", () => {
    const os = osSrc;
    expect(os).toContain('listen("os://os-notice"');
    expect(os).toContain('call("os_notice_click", { id, tag, route })');
  });
  it("App draws the toasts and the tray bell on every platform (PHONE-PARITY-1: the phone too)", () => {
    const app = appSrc;
    expect(app).toContain("useOsNotices(os, true, setNotice, () => openSyncRef.current())");
    expect(app).toContain("<OsNoticeToasts n={osNotices} />");
    expect(app).not.toContain("!phone && <OsNoticeToasts");
    expect(app).toContain("<OsNoticeTray n={osNotices} />");
    expect(app).not.toContain("!phone && <OsNoticeTray");
  });
});

describe("OS-NOTIFY-2: the OS's own notice", () => {
  const own = n({ id: "", app: "BattalionOS", title: "BattalionOS recovered" });
  it("is taken from the host's queue", () => {
    expect(osSrc).toContain('call("os_take_os_notices")');
  });
  it("shows as a toast with Close and no Open (no app is behind it)", () => {
    const html = renderToStaticMarkup(createElement(OsNoticeToasts, { n: view(addNotice([], own, "k1", 1)) }));
    expect(html).toContain("BattalionOS recovered");
    expect(html).toContain("Close");
    expect(html).not.toContain(">Open<");
  });
});
