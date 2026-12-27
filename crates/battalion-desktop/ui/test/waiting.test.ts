// SPDX-License-Identifier: MPL-2.0
// REVIEW-NEXT-2 D3: a request that comes while the screen is locked, or while its person is away, is shown when they are back.
import { afterEach, describe, expect, it, vi } from "vitest";
import app from "../src/App.tsx?raw";
import { hostOs } from "../src/os";
import noticeViews from "../src/OsNoticeViews.tsx?raw";
import { lockedOut, readWaiting } from "../src/waiting";

afterEach(() => vi.unstubAllGlobals());

describe("the waiting requests", () => {
  it("stay known while the host says locked, and are read again at the sign-in", async () => {
    let locked = true;
    const hear: ((e: { payload: unknown }) => void)[] = [];
    vi.stubGlobal("__TAURI__", {
      core: { invoke: async () => { if (locked) throw "'os_personal_requests' waits: the session is locked [locked]"; return [{ rid: "r2" }]; } },
      event: { listen: async (name: string, cb: (e: { payload: unknown }) => void) => (name === "os://login-changed" && hear.push(cb), () => {}) },
    });
    let list: unknown[] = [{ rid: "r1" }];
    const load = () => readWaiting(() => hostOs.personalRequests!() as Promise<unknown[]>, (l) => (list = l));
    const off = hostOs.onSignedIn!(() => void load());
    await load();
    expect(list).toEqual([{ rid: "r1" }]);
    hear[0]!({ payload: { locked: true } });
    locked = false;
    await Promise.resolve();
    expect(list).toEqual([{ rid: "r1" }]);
    hear[0]!({ payload: { user: "owner", locked: false, switched: true } });
    await vi.waitFor(() => expect(list).toEqual([{ rid: "r2" }]));
    off();
  });
  it("any other refusal empties the list", async () => {
    let list: unknown[] = [1];
    await readWaiting(async () => { throw new Error("needs the right os.apps.install [denied]"); }, (l) => (list = l));
    expect(list).toEqual([]);
  });
  it("an app asked for at a locked start: no error is shown", () => {
    expect(lockedOut("'os_take_open_request' waits: the session is locked [locked]")).toBe(true);
    const take = app.slice(app.indexOf("const takeRequest"));
    expect(take.slice(0, take.indexOf("}, [os, open]);"))).toContain("if (!lockedOut(errText(e))) setNotice(");
  });
  it("the OS's own notices (a version that went back): no error while locked, read at the sign-in", () => {
    expect(noticeViews).toContain("lockedOut(e) || fail?.(");
    expect(noticeViews).toContain("os.onSignedIn?.(take)");
  });
  it("the desktop reads all four lists, and the app asked for, at the sign-in", () => {
    const at = app.slice(app.indexOf("os.onSignedIn?.("));
    const body = at.slice(0, at.indexOf("}), ["));
    for (const l of ["takeRequest()", "loadPersonal()", "loadActions()", "loadCollReqs()", "keysHere?.requests()"]) expect(body).toContain(l);
  });
});
