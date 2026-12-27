// SPDX-License-Identifier: Apache-2.0
// The page follows the OS's light or dark look, not the browser's: the OS window around it can be dark on a PC set to light, and the
// text was then dark on dark. The OS posts `{bos: 1, event: "os_theme", tokens}` to the page when it loads and on a change.
// Outside the OS nothing is posted and the browser's own preference stands (styles.css `color-scheme: light dark`).

export type Scheme = "light" | "dark";

/** The look an `os_theme` message asks for, from its window background (`#rrggbb`); null when it is not one. */
export function schemeOf(data: unknown): Scheme | null {
  const d = data as { bos?: unknown; event?: unknown; tokens?: Record<string, unknown> | null } | null;
  if (!d || typeof d !== "object" || d.bos !== 1 || d.event !== "os_theme") return null;
  const bg = /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(String(d.tokens?.["--bos-win-bg"] ?? ""));
  if (!bg) return null;
  const [r, g, b] = bg.slice(1).map((h) => parseInt(h, 16));
  return 0.2126 * r + 0.7152 * g + 0.0722 * b < 128 ? "dark" : "light";
}

/** Follow the OS look on this page; only the window around it counts. */
export function followOsTheme(win: Window = window): void {
  if (win.parent === win) return;
  win.addEventListener("message", (e) => {
    const scheme = e.source === win.parent ? schemeOf(e.data) : null;
    if (scheme) win.document.documentElement.style.colorScheme = scheme;
  });
}
