// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
// The banner a tab shows when the daemon refused what it asked, with a Dismiss (moved into the kit by WEBUI-1).
import { Button } from "../components/button";

/** PERSONAL-UPDATE-HANG-1: `tone` "ok" draws a success notice (green, role status); the default stays the red refusal. */
export type BannerTone = "danger" | "ok";
const TONE: Record<BannerTone, string> = { danger: "border-danger/60 bg-danger/10 text-danger", ok: "border-ok/60 bg-ok/10 text-ok" };

export function RefusalBanner({ text, onDismiss, tone = "danger" }: { text: string | null; onDismiss: () => void; tone?: BannerTone }) {
  if (!text) return null;
  return (
    <div role={tone === "danger" ? "alert" : "status"} className={`mb-3 flex items-center justify-between rounded-lg border px-3 py-2 text-xs ${TONE[tone]}`}>
      <span>{text}</span>
      <Button variant="ghost" size="xs" onClick={onDismiss}>
        Dismiss
      </Button>
    </div>
  );
}
