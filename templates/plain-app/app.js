// SPDX-License-Identifier: Apache-2.0
// The plain starter: one OS call on load (os_store_get, the app's own store, no permission needed) and one on each click
// (os_store_set). bos-frame.js is the frame transport of @battalionos/app-api, as plain JavaScript (docs/apps/no-node.md).
import { frameTransport } from "./bos-frame.js";

const status = document.getElementById("status");
const clicks = document.getElementById("clicks");
const button = document.getElementById("click");

function show(text, ok) {
  status.textContent = text;
  status.className = ok ? "ok" : "err";
}

if (window.parent === window) {
  show("Not inside BattalionOS: install this app in the Armory to call the OS.", false);
} else {
  const os = frameTransport(window.parent, window, { timeoutMs: 10000 });
  let n = 0;
  try {
    n = (await os.send("os_store_get", { key: "clicks" })) ?? 0;
    clicks.textContent = String(n);
    show("OS call ok: os_store_get answered " + JSON.stringify(n), true);
    button.disabled = false;
  } catch (e) {
    show("OS call failed: " + e.message, false);
  }
  button.addEventListener("click", async () => {
    try {
      await os.send("os_store_set", { key: "clicks", value: n + 1 });
      n += 1;
      clicks.textContent = String(n);
      show("OS call ok: os_store_set saved " + n, true);
    } catch (e) {
      show("OS call failed: " + e.message, false);
    }
  });
}
