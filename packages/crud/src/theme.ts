// SPDX-License-Identifier: MPL-2.0
// CRUD-9: the default skin follows the OS theme. The OS pushes `{bos:1, event:"os_theme", tokens}` (the --bos-win-*
// window tokens, WM-4) to every app frame at start and on a light/dark change; this puts them on the page root and marks
// the scheme (`data-bos-scheme`), and styles.css maps the --bcrud-* variables onto them. Outside the OS nothing arrives
// and the skin keeps its own palette (light, dark under prefers-color-scheme). An app overrides any --bcrud-* variable.

type Root = { style: { setProperty(name: string, value: string): void }; setAttribute(name: string, value: string): void };
type Win = { parent: unknown; addEventListener(type: "message", fn: (e: { source?: unknown; data: unknown }) => void): void };

/** Is a CSS colour dark? `#rgb`, `#rrggbb` and `rgb()` are read; anything else is null. */
export function isDarkColor(c: string): boolean | null {
  const s = c.trim();
  let rgb: number[] | null = null;
  const hex = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(s);
  if (hex) {
    const h = hex[1].length === 3 ? [...hex[1]].map((x) => x + x).join("") : hex[1];
    rgb = [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16));
  } else {
    const m = /^rgba?\(\s*([\d.]+)[\s,]+([\d.]+)[\s,]+([\d.]+)/i.exec(s);
    if (m) rgb = [m[1], m[2], m[3]].map(Number);
  }
  if (!rgb) return null;
  return 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2] < 128;
}

/** Put one `os_theme` message on `root`. False when the message is not one. */
export function applyOsTheme(root: Root, data: unknown): boolean {
  const d = data as { bos?: unknown; event?: unknown; tokens?: unknown } | null;
  if (!d || typeof d !== "object" || d.bos !== 1 || d.event !== "os_theme" || !d.tokens || typeof d.tokens !== "object") return false;
  const tokens = d.tokens as Record<string, unknown>;
  for (const [k, v] of Object.entries(tokens)) if (k.startsWith("--bos-") && typeof v === "string") root.style.setProperty(k, v);
  const dark = typeof tokens["--bos-win-bg"] === "string" ? isDarkColor(tokens["--bos-win-bg"] as string) : null;
  if (dark !== null) root.setAttribute("data-bos-scheme", dark ? "dark" : "light");
  return true;
}

const followed = new WeakSet<object>();
/** Follow the OS theme on this page (once per window; `mount` calls it). Messages only from the parent frame count. */
export function followOsTheme(win: Win | undefined = typeof window === "undefined" ? undefined : (window as unknown as Win), root?: Root): void {
  if (!win || followed.has(win) || win.parent === win) return;
  const el = root ?? (typeof document === "undefined" ? undefined : (document.documentElement as unknown as Root));
  if (!el) return;
  followed.add(win);
  win.addEventListener("message", (e) => {
    if (e.source !== undefined && e.source !== null && e.source !== win.parent) return;
    applyOsTheme(el, e.data);
  });
}
