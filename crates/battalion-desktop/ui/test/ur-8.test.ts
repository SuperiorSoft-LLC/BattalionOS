// SPDX-License-Identifier: MPL-2.0
// UR-8: Settings > Users: the id made from a name, who can be edited, the role choices, and the card's first paint.
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { UsersSettings } from "../src/UsersSettings";
import { canEdit, canSetPassword, signInSwitches, formatSize, roleChoices, slugFor, sortUsers, uniqueId, type UserRow, type UsersApi } from "../src/users";

const row = (id: string, role: string, name = id): UserRow => ({ id, name, role, hasPassword: false });

describe("adding a person", () => {
  it("makes the id from the name and keeps it unique", () => {
    expect(slugFor("  Sam O'Neil ")).toBe("sam-o-neil");
    expect(slugFor("!!!")).toBe("");
    expect(uniqueId("Sam", [])).toBe("sam");
    expect(uniqueId("Sam", ["sam", "sam-2"])).toBe("sam-3");
    expect(uniqueId("", ["sam"])).toBe("");
  });
});

describe("who can be changed", () => {
  it("never the owner or the signed-in person", () => {
    expect(canEdit(row("owner", "owner"), "sam")).toBe(false);
    expect(canEdit(row("sam", "admin"), "sam")).toBe(false);
    expect(canEdit(row("kim", "user"), "sam")).toBe(true);
  });
  it("offers no owner role, and keeps an unusual current role listed", () => {
    expect(roleChoices("user")).toEqual(["admin", "user", "guest"]);
    expect(roleChoices("helper")).toEqual(["admin", "user", "guest", "helper"]);
  });
  it("lists the owner first, then by name", () => {
    expect(sortUsers([row("b", "user", "Bea"), row("owner", "owner", "Zed"), row("a", "user", "Al")]).map((u) => u.id)).toEqual(["owner", "a", "b"]);
  });
});

describe("the card", () => {
  it("says it is reading before the list arrives", () => {
    const never = new Promise<never>(() => {});
    const api: UsersApi = { list: () => never, add: () => never, remove: () => never, setRole: () => never, setPassword: () => never, setGuest: () => never, loginStatus: () => never, setLogin: () => never, backups: () => never, deleteBackup: () => never };
    expect(renderToStaticMarkup(h(UsersSettings, { api }))).toContain("Reading…");
  });
});

describe("the backups row", () => {
  it("shows sizes in a readable unit", () => {
    expect(formatSize(0)).toBe("0 B");
    expect(formatSize(1536)).toBe("1.5 KB");
    expect(formatSize(5 * 1024 * 1024)).toBe("5.0 MB");
  });
});

describe("UR-FIX-1: set password", () => {
  it("is offered for anyone editable but a guest, never the owner or oneself", () => {
    expect(canSetPassword(row("kim", "user"), "owner")).toBe(true);
    expect(canSetPassword(row("kim", "admin"), "owner")).toBe(true);
    expect(canSetPassword(row("g", "guest"), "owner")).toBe(false);
    expect(canSetPassword(row("owner", "owner"), "kim")).toBe(false);
    expect(canSetPassword(row("kim", "user"), "kim")).toBe(false);
  });
});

describe("BUG-HUNT-2: the sign-in switches", () => {
  it("are there on a PC, and on a server only while its sign-in is still off", () => {
    expect(signInSwitches({ enabled: true, user: "owner" })).toEqual({ login: true, guests: true });
    expect(signInSwitches({ enabled: true, user: "owner", alwaysSignIn: true })).toEqual({ login: false, guests: false });
    expect(signInSwitches({ enabled: false, user: "owner", alwaysSignIn: true })).toEqual({ login: true, guests: false });
  });
});
