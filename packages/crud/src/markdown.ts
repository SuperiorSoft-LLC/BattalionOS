// SPDX-License-Identifier: MPL-2.0
// BLOG-1: a small, safe Markdown renderer for the `markdown` field kind. No dependency, no raw HTML: every character of
// the source is escaped first, then a subset is turned into markup (headings, paragraphs, emphasis, inline code, code
// blocks, lists, quotes, rules, links and images). A link or image only keeps an http(s), mailto, relative or `#` url;
// any other (javascript:, data:, ...) is dropped to its text. An app that needs full CommonMark replaces the kind's
// Display (`kinds={{markdown: {...markdownKind, Display: Mine}}}`), the renderer is only the default.

const esc = (s: string) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;").replace(/'/g, "&#39;");

/** A url a link or image may keep: http(s), mailto, a relative path or a fragment. Already escaped text in, or undefined. */
export function safeUrl(url: string): string | undefined {
  const u = url.trim();
  if (/^(https?:|mailto:)/i.test(u)) return u;
  if (/^[a-z][a-z0-9+.-]*:/i.test(u)) return undefined; // any other scheme
  return u;
}

function inline(text: string): string {
  // Code spans first, kept away from the other rules.
  const codes: string[] = [];
  let s = text.replace(/`([^`]+)`/g, (_, c: string) => `\u0001${codes.push(`<code>${c}</code>`) - 1}\u0002`);
  s = s.replace(/!\[([^\]]*)\]\(([^)\s]+)\)/g, (m, alt: string, url: string) => {
    const u = safeUrl(url);
    return u ? `<img src="${u}" alt="${alt}" loading="lazy">` : alt;
  });
  s = s.replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, (m, t: string, url: string) => {
    const u = safeUrl(url);
    return u ? `<a href="${u}" rel="noopener noreferrer">${t}</a>` : t;
  });
  s = s.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>").replace(/__([^_]+)__/g, "<strong>$1</strong>");
  s = s.replace(/\*([^*]+)\*/g, "<em>$1</em>").replace(/(^|\W)_([^_]+)_(?=\W|$)/g, "$1<em>$2</em>");
  return s.replace(/\u0001(\d+)\u0002/g, (_, i: string) => codes[+i]!);
}

/** Markdown source to HTML that is safe to put in the page (see the head of this file for the subset). */
export function renderMarkdown(src: string): string {
  const lines = esc(src.replace(/\r\n?/g, "\n")).split("\n");
  const out: string[] = [];
  let para: string[] = [];
  const flush = () => {
    if (para.length) out.push(`<p>${inline(para.join(" "))}</p>`);
    para = [];
  };
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i]!;
    if (/^```/.test(line)) {
      flush();
      const body: string[] = [];
      while (++i < lines.length && !/^```/.test(lines[i]!)) body.push(lines[i]!);
      out.push(`<pre><code>${body.join("\n")}</code></pre>`);
      continue;
    }
    const h = /^(#{1,6})\s+(.*)$/.exec(line);
    if (h) {
      flush();
      out.push(`<h${h[1]!.length}>${inline(h[2]!.replace(/\s+#+\s*$/, ""))}</h${h[1]!.length}>`);
      continue;
    }
    if (/^\s*([-*_])(\s*\1){2,}\s*$/.test(line)) {
      flush();
      out.push("<hr>");
      continue;
    }
    if (/^&gt;\s?/.test(line)) {
      flush();
      const q: string[] = [];
      for (; i < lines.length && /^&gt;\s?/.test(lines[i]!); i++) q.push(lines[i]!.replace(/^&gt;\s?/, ""));
      i--;
      out.push(`<blockquote>${renderInner(q)}</blockquote>`);
      continue;
    }
    const li = /^\s*([-*+]|\d+[.)])\s+/;
    if (li.test(line)) {
      flush();
      const ordered = /^\s*\d/.test(line);
      const items: string[] = [];
      for (; i < lines.length && li.test(lines[i]!); i++) items.push(`<li>${inline(lines[i]!.replace(li, ""))}</li>`);
      i--;
      out.push(ordered ? `<ol>${items.join("")}</ol>` : `<ul>${items.join("")}</ul>`);
      continue;
    }
    if (line.trim() === "") flush();
    else para.push(line.trim());
  }
  flush();
  return out.join("\n");
}

/** A quote's lines: already escaped, so only the block rules run again (no second escape). */
function renderInner(lines: string[]): string {
  return lines.filter((l) => l.trim() !== "").map((l) => `<p>${inline(l.trim())}</p>`).join("");
}

/** The text of Markdown with its marks taken out: for a table cell, an excerpt or a search. */
export function markdownText(src: string): string {
  return src
    .replace(/```[\s\S]*?```/g, " ")
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1")
    .replace(/^\s{0,3}(#{1,6}|>|[-*+]|\d+[.)])\s+/gm, "")
    .replace(/[*_`]/g, "")
    .replace(/\s+/g, " ")
    .trim();
}
