// SPDX-License-Identifier: MPL-2.0
// CM-B8: the phone's words for approving the PC's server changes: the route a tapped "Approve on <server>" notice carries
// (untrusted text from the PC), and the plan sheet's title, op names, plan fingerprint and after-tap text.
import { describe, expect, it } from "vitest";
import { parseRoute } from "../src/phoneNotices";
import { opText, planFingerprint, servicesSentText, servicesTitle } from "../src/remoteServices";

describe("approve server changes from the phone", () => {
  it("a tapped services notice opens the sheet for its request; anything odd opens nothing", () => {
    expect(parseRoute("services:r-upd-1")).toEqual({ kind: "services", rid: "r-upd-1" });
    expect(parseRoute("services:add-Ab9.x")).toEqual({ kind: "services", rid: "add-Ab9.x" });
    expect(parseRoute("services:")).toEqual({ kind: "none" });
    expect(parseRoute("services:../x")).toEqual({ kind: "none" });
    expect(parseRoute("services:a/b")).toEqual({ kind: "none" });
    expect(parseRoute(`services:${"a".repeat(65)}`)).toEqual({ kind: "none" });
  });

  it("the sheet names the change, the server and the plan it signs", () => {
    expect(servicesTitle({ title: "Update Starbase 1.4.0 → 1.5.0", targetName: "my-vps" })).toBe("Update Starbase 1.4.0 → 1.5.0 on my-vps?");
    expect(opText("update")).toBe("Update");
    expect(opText("backup.restore")).toBe("Restore a backup of");
    expect(opText("something.new")).toBe("something.new");
    expect(planFingerprint("abcdef0123456789".repeat(4))).toBe("abcd ef01 2345");
  });

  it("after the tap", () => {
    const r = { targetName: "my-vps", pcName: "DESK" };
    expect(servicesSentText(true, r)).toContain("DESK sends it to my-vps");
    expect(servicesSentText(false, r)).toBe("Declined. Nothing changes on my-vps.");
  });
});
