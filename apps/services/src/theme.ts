// SPDX-License-Identifier: Apache-2.0
// Light and dark follow the OS. Under BattalionOS the shell pushes `{bos:1, event:"os_theme", tokens}` to every app frame at
// start and on each light/dark change (WM-4); the page reads the window background token and sets `.dark` on <html>, which
// the kit's palette (vendor/kit/styles.css) follows. In a plain browser: `?theme=light|dark`, else the system preference.
import { useEffect } from "react";

/** Relative luminance of a #rrggbb colour (0 black .. 1 white); null for anything else. */
export function luminance(hex: string): number | null {
  const m = /^#?([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(hex.trim());
  if (!m) return null;
  const [r, g, b] = [m[1], m[2], m[3]].map((x) => {
    const c = Number.parseInt(x!, 16) / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r! + 0.7152 * g! + 0.0722 * b!;
}

/** Dark when the OS theme message's window background is dark; null when the message is not an os_theme. */
export function darkFromOsTheme(data: unknown): boolean | null {
  const d = data as { bos?: unknown; event?: unknown; tokens?: Record<string, unknown> } | null;
  if (!d || d.bos !== 1 || d.event !== "os_theme" || !d.tokens) return null;
  const bg = d.tokens["--bos-win-bg"];
  const l = typeof bg === "string" ? luminance(bg) : null;
  return l == null ? null : l < 0.4;
}

export function useOsTheme(): void {
  useEffect(() => {
    const root = document.documentElement;
    const set = (dark: boolean) => root.classList.toggle("dark", dark);
    const forced = new URLSearchParams(window.location.search).get("theme");
    if (forced === "light" || forced === "dark") {
      set(forced === "dark");
      return;
    }
    const inFrame = window.parent !== window;
    const mq = window.matchMedia?.("(prefers-color-scheme: dark)");
    if (!inFrame && mq) set(mq.matches);
    const onMq = (e: MediaQueryListEvent) => !inFrame && set(e.matches);
    const onMsg = (e: MessageEvent) => {
      if (e.source !== window.parent) return;
      const dark = darkFromOsTheme(e.data);
      if (dark != null) set(dark);
    };
    mq?.addEventListener?.("change", onMq);
    window.addEventListener("message", onMsg);
    return () => {
      mq?.removeEventListener?.("change", onMq);
      window.removeEventListener("message", onMsg);
    };
  }, []);
}
