// SPDX-License-Identifier: MPL-2.0
// WEB-APPS-1: on a server (no OS updater of its own) the Armory app's OS update calls end with the coded `[not_available]`; that is
// no reason to call the Armory app broken (it worked in the browser and the shell switched to the built-in panel).
import { describe, expect, it } from "vitest";
import { armoryCallBreaks } from "../src/osUpdateSafe";

describe("WEB-APPS-1: a host without an OS updater does not break the Armory app", () => {
  it("a coded not_available OS update answer is an outcome", () => {
    expect(armoryCallBreaks("os_armory_os_check", "'os_armory_os_check': this host has no OS updater of its own [not_available]")).toBe(false);
    expect(armoryCallBreaks("os_armory_os_state", "'os_armory_os_state': this host has no OS updater of its own [not_available]")).toBe(false);
  });
  it("an uncoded refusal of an OS call, or a not-available Armory call, still breaks it", () => {
    expect(armoryCallBreaks("os_armory_os_check", "the Armory calls are not available on this device yet")).toBe(true);
    expect(armoryCallBreaks("os_armory_catalog", "the Armory calls are not available on this device yet")).toBe(true);
  });
});
