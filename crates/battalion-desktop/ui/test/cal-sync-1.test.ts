// SPDX-License-Identifier: MPL-2.0
// CAL-SYNC-1: on a phone, an app page's file calls reach a root the call names (a paired PC's `pc-<id>`) and the root list; a call
// on the phone's own root keeps the old refusal words, so a page that tells "no files here" by them still does.
import { describe, expect, it } from "vitest";
import { FS_NOT_ON_PHONE, phoneFsCall } from "../src/frames";

describe("CAL-SYNC-1 phone file calls", () => {
  it("serves the root list and calls that name another root", () => {
    expect(phoneFsCall("os_fs_roots", {})).toBe(true);
    expect(phoneFsCall("os_fs_roots", undefined)).toBe(true);
    expect(phoneFsCall("os_fs_list", { root: "pc-abc123def456", path: "Collections/items/records" })).toBe(true);
    expect(phoneFsCall("os_fs_write", { root: "pc-x", path: "a", data: "b" })).toBe(true);
  });

  it("refuses the phone's own root as before", () => {
    expect(phoneFsCall("os_fs_stat", {})).toBe(false);
    expect(phoneFsCall("os_fs_list", { path: "" })).toBe(false);
    expect(phoneFsCall("os_fs_read", { root: "local", path: "a" })).toBe(false);
    expect(phoneFsCall("os_fs_read", { root: "", path: "a" })).toBe(false);
    expect(phoneFsCall("os_fs_read", { root: 7, path: "a" })).toBe(false);
    expect(FS_NOT_ON_PHONE).toMatch(/not available/i);
  });
});
