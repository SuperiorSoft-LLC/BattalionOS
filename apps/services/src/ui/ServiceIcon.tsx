// SPDX-License-Identifier: Apache-2.0
// A service's tile: its initials on a tone picked from its id, so the same service always looks the same (catalogs carry
// icons later; an https or data: icon replaces the initials then, the Armory's icon rule).
import { cn } from "../../vendor/kit";

const TONES = ["bg-info/15 text-info", "bg-ok/15 text-ok", "bg-warn/15 text-warn", "bg-primary/15 text-primary", "bg-muted text-foreground"];

export function initials(name: string): string {
  const words = name.replace(/[^A-Za-z0-9 ]/g, " ").trim().split(/\s+/).filter(Boolean);
  if (words.length >= 2) return (words[0]![0]! + words[1]![0]!).toUpperCase();
  const w = words[0] ?? "?";
  const caps = w.replace(/[^A-Z]/g, "");
  return (caps.length >= 2 ? caps.slice(0, 2) : w.slice(0, 2)).replace(/^./, (c) => c.toUpperCase());
}

export function ServiceIcon({ id, name, size = "md" }: { id: string; name: string; size?: "sm" | "md" | "lg" }) {
  let h = 0;
  for (const c of id) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  return (
    <div
      aria-hidden
      className={cn(
        "grid shrink-0 place-items-center rounded-md border font-semibold tracking-tight",
        TONES[h % TONES.length],
        size === "sm" ? "size-7 text-[11px]" : size === "lg" ? "size-12 text-base" : "size-9 text-xs",
      )}
    >
      {initials(name)}
    </div>
  );
}
