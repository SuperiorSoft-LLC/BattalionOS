// SPDX-License-Identifier: MPL-2.0
// LOCALREPO-PHONE-1: local repos behave the same on every platform. "Add folder..." uses the host's folder dialog where it has
// one; a host without one (a phone answers [not_available], a server [client_picks]) opens the OS's in-app picker over the
// person's own Files, and the folder chosen there is sent as a Files path (inFiles). Any other refusal is shown, not hidden.
import { describe, expect, it } from "vitest";
import { linkLocalRepo } from "../src/os";
import { createPickerHost } from "../src/webFiles";
import { CallError } from "../src/webTransport";

type Call = { cmd: string; args?: Record<string, unknown> };

function host(first: unknown) {
  const calls: Call[] = [];
  const invoke = async (cmd: string, args?: Record<string, unknown>) => {
    calls.push({ cmd, args });
    if (calls.length === 1 && first) throw first;
    return { name: "Phone", path: "x", registered: false, linked: true };
  };
  return { calls, invoke };
}

describe("Add folder... on a host with no folder dialog", () => {
  it("a phone's [not_available] opens the in-app picker; the chosen Files folder is linked with inFiles", async () => {
    const h = host(new Error("choosing a folder is not available on this device [not_available]"));
    const picker = createPickerHost();
    const p = linkLocalRepo(h.invoke, picker, "Phone");
    await new Promise((r) => setTimeout(r, 0));
    expect(picker.current()).toMatchObject({ kind: "folder" });
    picker.current()!.done("Dev/my-repo");
    await p;
    expect(h.calls).toEqual([
      { cmd: "os_local_repo_link", args: { name: "Phone", path: undefined } },
      { cmd: "os_local_repo_link", args: { name: "Phone", path: "Dev/my-repo", inFiles: true } },
    ]);
  });

  it("a server's client_picks code does the same", async () => {
    const h = host(new CallError("client_picks", "this host has no file dialog of its own: the client picks"));
    const picker = createPickerHost();
    const p = linkLocalRepo(h.invoke, picker, "Web");
    await new Promise((r) => setTimeout(r, 0));
    picker.current()!.done("repos/apps");
    await p;
    expect(h.calls[1]).toEqual({ cmd: "os_local_repo_link", args: { name: "Web", path: "repos/apps", inFiles: true } });
  });

  it("cancelling the in-app picker links nothing", async () => {
    const h = host(new Error("x [not_available]"));
    const picker = createPickerHost();
    const p = linkLocalRepo(h.invoke, picker, "Phone");
    await new Promise((r) => setTimeout(r, 0));
    picker.current()!.done(null);
    await p;
    expect(h.calls).toHaveLength(1);
  });

  it("the desktop's native dialog answers: no in-app picker", async () => {
    const h = host(null);
    const picker = createPickerHost();
    await linkLocalRepo(h.invoke, picker, "Desk");
    expect(picker.current()).toBeNull();
    expect(h.calls).toHaveLength(1);
  });

  it("another refusal (a folder without catalog.json) is shown, and a given path never falls back", async () => {
    const picker = createPickerHost();
    await expect(linkLocalRepo(host(new Error("no catalog.json in that folder")).invoke, picker, "A")).rejects.toThrow("catalog.json");
    await expect(linkLocalRepo(host(new Error("x [not_available]")).invoke, picker, "A", "C:/repo")).rejects.toThrow("not_available");
    expect(picker.current()).toBeNull();
  });
});
