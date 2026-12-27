// SPDX-License-Identifier: MPL-2.0
// OS-APPROVE-REMOTE-1: every kind of PC approval on the paired phone. An agent's app action reads as the PC's own action prompt
// (same title, line, arguments, plan state and Allow label), a grant as the PC's origin sheet, and any later kind still shows
// its title; the Approvals list names each waiting request.
import { describe, expect, it } from "vitest";
import { actionLine, actionTitle, allowLabel, argRows, planState } from "../src/actions";
import { originTitle } from "../src/netOrigin";
import { actionOfferOf, isInstall, listLine, originRequestOf, requestSentText, requestsHint, requestTitle, type PcApproval } from "../src/remoteApprove";

const base: PcApproval = { pc: "pc1", pcName: "Desk", rid: "a1", appId: "calendar", name: "Calendar", agent: "pm", version: "events.add", kind: "action", permissions: [], addedPermissions: [], removedPermissions: [], sha256: "ab".repeat(32), at: 1 };
const shifts = { events: [{ title: "Shift", start: "2026-12-09T08:00" }, { title: "Shift", start: "2026-12-10T08:00" }] };

describe("app requests on the phone", () => {
  it("an action reads exactly as the PC prompt", () => {
    const r: PcApproval = { ...base, title: "Add events", args: shifts };
    const o = actionOfferOf(r);
    expect(isInstall(r)).toBe(false);
    expect(requestTitle(r)).toBe(actionTitle(o));
    expect(actionLine(o)).toBe("pm asks Calendar to: Add events. Nothing changes until you allow it.");
    expect(argRows(o.args)).toEqual(argRows(shifts));
    expect(planState(o)).toBe("none");
    expect(allowLabel(o)).toBe(allowLabel({ ...o, previewAction: null }));
    expect(listLine(r)).toBe("Add events in Calendar (pm)");
    expect(requestSentText(r, true, "Desk")).toMatch(/^Allowed\. Desk hands it to Calendar/);
    expect(requestSentText(r, false, "Desk")).toMatch(/^Declined\./);
  });

  it("a Services plan: loading while pending, then the plan, then a refusal offers no Allow", () => {
    expect(planState(actionOfferOf({ ...base, title: "Update server", planPending: true }))).toBe("loading");
    expect(planState(actionOfferOf({ ...base, title: "Update server", plan: { summary: "1 change", changes: [] } }))).toBe("ready");
    expect(planState(actionOfferOf({ ...base, title: "Update server", plan: { refused: "the server is busy" } }))).toBe("refused");
    expect(planState(actionOfferOf({ ...base, title: "Update server", planError: "timeout" }))).toBe("failed");
  });

  it("a connection grant reads as the PC's origin sheet", () => {
    const r: PcApproval = { ...base, rid: "net-1", kind: "grant", version: "net.request_origin", title: "Connect to a server", name: "Notes", appId: "notes", args: { origin: "http://files.example.com:8080", localNet: true, insecure: true, reason: "sync" } };
    const o = originRequestOf(r);
    expect(o).toEqual({ rid: "net-1", id: "notes", name: "Notes", origin: "http://files.example.com:8080", localNet: true, insecure: true, reason: "sync" });
    expect(requestTitle(r)).toBe(originTitle(o));
  });

  it("a later kind still shows its title", () => {
    const r: PcApproval = { ...base, kind: "future-kind", version: "camera.use", title: "Use the camera" };
    expect(requestTitle(r)).toBe("Calendar: Use the camera?");
  });

  it("the requests switch hint: on by default, off, needs a key", () => {
    expect(requestsHint({ hasKey: true })).toMatch(/^On:/);
    expect(requestsHint({ approveRequests: false, hasKey: true })).toMatch(/^Off/);
    expect(requestsHint({ approveRequests: true, hasKey: false })).toMatch(/Open BattalionOS on the phone/);
  });
});
