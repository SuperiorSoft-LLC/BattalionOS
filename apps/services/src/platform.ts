// SPDX-License-Identifier: Apache-2.0
// The platform views rule: a view with a phone layout has a `.phone.tsx` sibling (Shell.tsx / Shell.phone.tsx), and the
// page picks one here. Phone = BattalionOS on Android (`?platform=android`, set by the phone shell) or a window narrower
// than PHONE_MAX_PX (a narrow desktop window gets the phone layout too, so nothing is ever cut off).
import { useSyncExternalStore } from "react";

export type Platform = "desktop" | "phone";
export const PHONE_MAX_PX = 640;

export function platformOf(width: number, search: string): Platform {
  const forced = new URLSearchParams(search).get("platform");
  if (forced === "android" || forced === "phone") return "phone";
  if (forced === "desktop") return "desktop";
  return width < PHONE_MAX_PX ? "phone" : "desktop";
}

const subscribe = (cb: () => void) => {
  window.addEventListener("resize", cb);
  return () => window.removeEventListener("resize", cb);
};

export function usePlatform(): Platform {
  return useSyncExternalStore(subscribe, () => platformOf(window.innerWidth, window.location.search), () => "desktop");
}
