// SPDX-License-Identifier: MPL-2.0
// DEV-INSTALL-1: an app package (`.bosapp`) reaching the phone from outside: "Open with" / Share from another app, or the picker
// behind Armory's "Install from file". The Android host copies the file into the OS home and hands the shell only its path over
// `window.bosPackage` (MainActivity.kt). Installing goes through the host's os_install_from_folder: its checks, and the person's
// confirm for a package this OS cannot verify. Nothing here installs.
import { hostChannel, type HostChannel } from "./channel";

export function packageChannel(w: unknown = typeof window === "undefined" ? undefined : window): HostChannel | null {
  return hostChannel("bosPackage", w);
}

/** What the host says on `bosPackage`. */
export type PackageEvent = { kind: "file"; path: string; name: string } | { kind: "error"; error: string } | { kind: "cancelled" };

export function parsePackageEvent(data: string): PackageEvent | null {
  try {
    const o = JSON.parse(data) as { ev?: unknown; path?: unknown; name?: unknown; error?: unknown; cancelled?: unknown };
    if (o?.ev !== "package") return null;
    if (o.cancelled === true) return { kind: "cancelled" };
    if (typeof o.error === "string") return { kind: "error", error: o.error };
    if (typeof o.path === "string" && o.path !== "") return { kind: "file", path: o.path, name: typeof o.name === "string" && o.name ? o.name : o.path.split(/[\\/]/).pop() ?? o.path };
    return null;
  } catch {
    return null;
  }
}

/** The one listener of `bosPackage`: every package (opened with BattalionOS, shared, or picked) goes to `onPackage`. */
export class PackageBridge {
  constructor(private c: HostChannel, onPackage: (e: PackageEvent) => void) {
    c.onmessage = (e) => {
      const m = parsePackageEvent(e.data);
      if (m) onPackage(m);
    };
    // The package that opened BattalionOS (if any) waits in the host until the shell asks.
    c.postMessage(JSON.stringify({ op: "hello" }));
  }

  /** Opens Android's file picker; the chosen package arrives through `onPackage`. */
  pick() {
    this.c.postMessage(JSON.stringify({ op: "pick" }));
  }
}

export const INSTALL_FROM_FILE = "Install from file";
export const INSTALL_FROM_FILE_HINT = "Install a test app from a .bosapp file on this phone (a download, a USB copy, or one shared from another app). Needs Developer installs; a package this phone cannot verify asks you first.";
