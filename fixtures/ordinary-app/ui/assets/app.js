// SPDX-License-Identifier: MPL-2.0
// Each thing the page does, and what came of it: "ok", or what went wrong. The whole list is in `window.results` once `window.done` is
// true (tests/ordinary.mjs reads it).
const results = (window.results = {});
const within = (ms, p) => Promise.race([p, new Promise((_, no) => setTimeout(() => no(new Error(`nothing after ${ms} ms`)), ms))]);
const check = async (name, f) => {
  try {
    const r = await within(20000, f());
    results[name] = r === undefined || r === true ? "ok" : `wrong: ${JSON.stringify(r)}`;
  } catch (e) {
    results[name] = `failed: ${e && e.message ? e.message : e}`;
  }
  const row = document.getElementById("results").insertRow();
  row.insertCell().textContent = name;
  row.insertCell().textContent = results[name];
};
const json = async (r) => (r.ok ? r.json() : Promise.reject(new Error(`${r.status} ${(await r.text()).slice(0, 120)}`)));
const same = (a, b) => a === b || { got: a, want: b };

await check("styles", async () => same(getComputedStyle(document.querySelector("h1")).color, "rgb(1, 2, 3)"));
await check("address of its own", async () => (location.origin !== "null" && location.pathname === "/ui/index.html") || location.href);
await check("fetch", async () => same((await json(await fetch("/api/hello?who=you"))).hello, "you"));
await check("fetch by location.origin", async () => same((await json(await fetch(`${location.origin}/api/hello?who=you`))).hello, "you"));
await check("a path nobody has is a 404", async () => same((await fetch("/api/nothing")).status, 404));
await check("cookie", async () => {
  await json(await fetch("/api/login", { method: "POST" }));
  return same((await json(await fetch("/api/me"))).signedIn, true);
});
await check("cookie the page reads", async () => document.cookie.includes("theme=dark") || document.cookie);
await check("cookie the page sets", async () => {
  document.cookie = "mine=1; path=/";
  return document.cookie.includes("mine=1") || document.cookie;
});
await check("localStorage", async () => {
  localStorage.setItem("k", "v");
  return same(localStorage.getItem("k"), "v");
});
await check("IndexedDB", () => new Promise((ok, no) => {
  const r = indexedDB.open("db");
  r.onsuccess = () => ok(true);
  r.onerror = () => no(r.error);
}));
await check("WebSocket", () => new Promise((ok, no) => {
  const w = new WebSocket(`${location.protocol === "https:" ? "wss" : "ws"}://${location.host}/ws`);
  w.onopen = () => w.send("hi");
  w.onmessage = (m) => (w.close(), ok(same(m.data, "echo hi")));
  w.onerror = () => no(new Error("the socket did not open"));
}));
await check("server-sent events", () => new Promise((ok, no) => {
  const seen = [];
  const s = new EventSource("/api/events");
  s.onmessage = (m) => seen.push(m.data) === 3 && (s.close(), ok(same(seen.join(), "0,1,2")));
  s.onerror = () => (s.close(), no(new Error("the stream broke")));
}));
await check("redirect", async () => same((await json(await fetch("/api/old"))).hello, "you"));
await check("redirect to a full address", async () => same((await json(await fetch("/api/old-full"))).hello, "you"));
await check("upload of 20 MB", async () => {
  const b = new Uint8Array(20 * 1024 * 1024).fill(1);
  const r = await json(await fetch("/api/upload", { method: "POST", body: b }));
  return same(`${r.bytes} ${r.sum}`, `${b.length} ${b.length}`);
});
await check("download", async () => {
  const r = await fetch("/api/report.csv");
  return same(`${r.headers.get("content-disposition")} ${await r.text()}`, 'attachment; filename="report.csv" a,b\r\n1,2\r\n');
});
await check("a page the program makes", () => new Promise((ok, no) => {
  const f = document.createElement("iframe");
  f.src = "/about";
  f.onload = () => {
    try {
      ok(same(f.contentDocument.title, "About, with its script"));
    } catch (e) {
      no(e);
    }
  };
  document.body.append(f);
}));
await check("a form", () => new Promise((ok, no) => {
  const f = document.createElement("iframe");
  f.name = "answer";
  const form = Object.assign(document.createElement("form"), { method: "POST", action: "/api/form", target: "answer" });
  form.append(Object.assign(document.createElement("input"), { name: "a", value: "1" }));
  f.onload = () => {
    const t = f.contentDocument?.body?.textContent;
    if (t === undefined) no(new Error("another address"));
    else if (t) ok(same(t, "got a=1"));
  };
  document.body.append(f, form);
  form.submit();
}));
await check("service worker", async () => {
  await navigator.serviceWorker.register("/sw.js");
  await navigator.serviceWorker.ready;
  if (!navigator.serviceWorker.controller) await new Promise((ok) => navigator.serviceWorker.addEventListener("controllerchange", ok, { once: true }));
  return same(await (await fetch("/from-the-worker")).text(), "worker");
});
await check("signed in through the worker", async () => same((await json(await fetch("/api/me"))).signedIn, true));
window.done = true;
