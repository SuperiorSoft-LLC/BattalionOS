// SPDX-License-Identifier: MPL-2.0
// CM-A7: the Services app's page calls (os_services_*) reach the host's os_frame_services for the frame's own app only (the host
// checks services.manage); the Services events reach only the frames of apps whose Services call was answered; the names match
// the host's services_calls.rs.
import rs from "../../src/services_calls.rs?raw";
import { describe, expect, it } from "vitest";
import { answer, armoryEventsFor, SERVICES_COMMANDS, SERVICES_HOLDERS, type FrameBackend, type FrameEntry } from "../src/frames";
import { nativeBackend } from "../src/nativeWindow";

const winS = { name: "services" };
const winB = { name: "files" };
const frames: FrameEntry[] = [
  { id: "services", origin: "http://127.0.0.1:5001", window: winS },
  { id: "files", origin: "http://127.0.0.1:5002", window: winB },
];
const msg = (cmd: string, args?: unknown, id = "r1") => ({ bos: 1, id, cmd, args });
const from = (source: unknown, origin: string, data: unknown) => ({ source, origin, data });

function backend(holders: string[]) {
  const calls: string[] = [];
  const no = async () => {
    throw new Error("unused");
  };
  const be: FrameBackend = {
    appStatus: no, appHealth: no, badge: no, close: () => {}, minimize: () => {}, pickFolder: no, pickFile: no, openExternal: no, loginOpen: no, loginClose: no, notify: no, scanCode: no, win: no,
    // What the host does: refuse an app that does not hold services.manage.
    services: async (id, cmd, args) => {
      calls.push(`${id} ${cmd} ${JSON.stringify(args)}`);
      if (!holders.includes(id)) throw new Error(`permission: app '${id}' may not make Services calls: only an app with the 'services.manage' permission, signed by BattalionOS itself, may`);
      return cmd === "os_services_targets" ? [{ id: "this-pc", reachable: true }] : null;
    },
  };
  return { be, calls };
}

describe("the Services app's calls", () => {
  it("are the host's services_calls.rs COMMANDS, name for name", () => {
    const host = [...rs.matchAll(/pub const [A-Z_]+: &str = "(os_services_[a-z_]+)";/g)].map((m) => m[1]!).filter((n) => !/_(progress|done|changed)$/.test(n)).sort();
    expect([...SERVICES_COMMANDS].sort()).toEqual(host);
  });
  it("go to os_frame_services for the frame's own app, with the page's args", async () => {
    SERVICES_HOLDERS.clear();
    const { be, calls } = backend(["services"]);
    const r = await answer(frames, from(winS, "http://127.0.0.1:5001", msg("os_services_targets")), be);
    expect(r?.message).toEqual({ bos: 1, id: "r1", ok: true, result: [{ id: "this-pc", reachable: true }] });
    await answer(frames, from(winS, "http://127.0.0.1:5001", msg("os_services_list", { target: "this-pc" }, "r2")), be);
    expect(calls).toEqual(["services os_services_targets {}", 'services os_services_list {"target":"this-pc"}']);
    expect(SERVICES_HOLDERS.has("services")).toBe(true);
  });
  it("of another app are refused by the host, and that app never hears the Services events", async () => {
    SERVICES_HOLDERS.clear();
    const { be } = backend(["services"]);
    const r = await answer(frames, from(winB, "http://127.0.0.1:5002", msg("os_services_targets")), be);
    expect(r?.message).toMatchObject({ ok: false, error: expect.stringContaining("services.manage") });
    expect(SERVICES_HOLDERS.has("files")).toBe(false);
    await answer(frames, from(winS, "http://127.0.0.1:5001", msg("os_services_targets")), be);
    const out = armoryEventsFor(frames, SERVICES_HOLDERS, "os_services_changed", { target: "this-pc" });
    expect(out).toEqual([{ to: winS, origin: "http://127.0.0.1:5001", message: { target: "this-pc", bos: 1, event: "os_services_changed" } }]);
  });
  it("without a host that serves them say so", async () => {
    const { be } = backend([]);
    delete be.services;
    const r = await answer(frames, from(winS, "http://127.0.0.1:5001", msg("os_services_targets")), be);
    expect(r?.message).toMatchObject({ ok: false, error: expect.stringContaining("not_available") });
  });
  it("from a popped-out window speak for that window's app only", async () => {
    const seen: string[] = [];
    const be = nativeBackend({ app: "services", wid: "w-services-1" } as never, async () => null, { frameServices: async (id: string, cmd: string) => (seen.push(`${id} ${cmd}`), null) } as never);
    await be.services!("files", "os_services_targets", {});
    expect(seen).toEqual(["services os_services_targets"]);
  });
});
