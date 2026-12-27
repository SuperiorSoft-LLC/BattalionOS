// SPDX-License-Identifier: MPL-2.0
// FS-PRIVATE-1: Settings, "Folders apps can't see": the calls, the picker a browser gets, and the words the person reads.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { PrivateFolders } from "../src/PrivateFoldersSettings";
import { ADMINS_ONLY, privateErrorText, privateFoldersApi } from "../src/privateFolders";

const LIST = { root: "C:\\Files", folders: [{ path: "Dev/work", there: true }] };
const noPicker = (e: unknown) => /\[client_picks\]/.test(String(e));

describe("the calls", () => {
  it("hides a folder with the host's own dialog, and shows one again", async () => {
    const calls: unknown[] = [];
    const api = privateFoldersApi(async (cmd, args) => (calls.push([cmd, args]), LIST), noPicker, async () => { throw new Error("no in-app picker here"); });
    expect(await api.get()).toEqual(LIST);
    await api.add();
    await api.remove("Dev/work");
    expect(calls).toEqual([["os_fs_private_get", undefined], ["os_fs_private_add", undefined], ["os_fs_private_remove", { path: "Dev/work" }]]);
  });
  it("uses the in-app picker where the host has none; cancelled, nothing is hidden", async () => {
    const calls: unknown[] = [];
    let chosen: string | null = "Photos/private";
    const api = privateFoldersApi(
      async (cmd, args) => {
        calls.push([cmd, args?.path]);
        if (cmd === "os_fs_private_add" && !args) throw new Error("the browser picks [client_picks]");
        return LIST;
      },
      noPicker,
      async () => chosen,
    );
    await api.add();
    expect(calls).toEqual([["os_fs_private_add", undefined], ["os_fs_private_add", "Photos/private"]]);
    calls.length = 0;
    chosen = null;
    expect(await api.add()).toEqual(LIST);
    expect(calls).toEqual([["os_fs_private_add", undefined], ["os_fs_private_get", undefined]]);
  });
  it("passes any other refusal on", async () => {
    const api = privateFoldersApi(async () => { throw new Error("there is no folder 'x' in your Files [not_found]"); }, noPicker, async () => "x");
    await expect(api.add()).rejects.toThrow("there is no folder");
  });
});

describe("the words", () => {
  it("names no command, right or code", () => {
    expect(privateErrorText(new Error("'os_fs_private_get' needs the right os.settings, which your role does not hold"))).toBe(ADMINS_ONLY);
    expect(privateErrorText({ message: "there is no folder 'x' in your Files [not_found]" })).toBe("There is no folder 'x' in your Files.");
    expect(privateErrorText("this list is changed at the computer itself, not from a browser")).toBe("This list is changed at the computer itself, not from a browser.");
  });
  it("draws while it reads", () => {
    const api = privateFoldersApi(async () => LIST, noPicker, async () => null);
    expect(renderToStaticMarkup(createElement(PrivateFolders, { api }))).toContain("Reading");
  });
});
