// SPDX-License-Identifier: MPL-2.0
// The page from the cache first, as an app that works offline does.
importScripts("/assets/worker-part.js");
addEventListener("install", (e) => e.waitUntil(caches.open("v1").then((c) => c.add("/assets/style.css")).then(() => skipWaiting())));
addEventListener("activate", (e) => e.waitUntil(clients.claim()));
addEventListener("fetch", (e) => {
  const u = new URL(e.request.url);
  if (u.pathname === "/from-the-worker") return e.respondWith(new Response(self.part));
  // Everything else the page asks goes through the worker too.
  if (u.pathname.startsWith("/api/me")) return e.respondWith(fetch(e.request));
  if (e.request.mode !== "navigate" && !u.pathname.startsWith("/assets/")) return;
  e.respondWith(
    caches.open("v1").then(async (c) => {
      const key = u.pathname;
      const kept = await c.match(key);
      if (kept) return kept;
      const r = await fetch(e.request);
      if (r.ok) await c.put(key, r.clone());
      return r;
    }),
  );
});
