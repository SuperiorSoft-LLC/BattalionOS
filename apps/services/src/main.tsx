// SPDX-License-Identifier: Apache-2.0
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "../vendor/kit/styles.css";
import { App } from "./App";
import { connect } from "@battalionos/app-api";
import { serviceActions } from "./actions";
import { osServices, servicesOver, type ServicesApi } from "./api";
import { mockEngine } from "./mock/engine";

/**
 * The mock's options from the address, so every state can be looked at: `?mock=docker-off`, `empty`, `slow`, `no-servers`,
 * `server-down` (home-server offline), `audit-broken` (one edited audit line on home-server), `old-release` (the picked
 * manager release is older than the manager: "Update manager" asks for Downgrade).
 */
function mockFrom(search: string) {
  const mock = new URLSearchParams(search).get("mock") ?? "";
  const flags = new Set(mock.split(","));
  return mockEngine({
    dockerOff: flags.has("docker-off"),
    empty: flags.has("empty"),
    servers: !flags.has("no-servers"),
    serverDown: flags.has("server-down"),
    auditBroken: flags.has("audit-broken"),
    ...(flags.has("old-release") ? { managerRelease: { version: "0.0.9", signedAs: "SuperiorSoft manager release 0.0.9" } } : {}),
    latencyMs: flags.has("slow") ? 1200 : 120,
    pickCatalogText: () =>
      new Promise((resolve) => {
        const input = Object.assign(document.createElement("input"), { type: "file", accept: ".json,application/json" });
        input.onchange = () => void (input.files?.[0]?.text().then(resolve, () => resolve(null)) ?? resolve(null));
        input.oncancel = () => resolve(null);
        input.click();
      }),
  });
}

/** Under BattalionOS: the OS's engine when it serves `os_services_targets` (CM-A7); an OS without it, or `?mock`, runs the mock. */
async function pick(): Promise<{ api: ServicesApi; preview: boolean }> {
  const os = osServices();
  if (os && !new URLSearchParams(location.search).has("mock")) {
    const answered = await Promise.race([os.targets().then(() => true, () => false), new Promise<boolean>((r) => setTimeout(() => r(false), 1500))]);
    if (answered) return { api: os, preview: false };
  }
  return { api: servicesOver(mockFrom(location.search), async () => "preview-catalog.json"), preview: true };
}

void pick().then(({ api, preview }) => {
  // CAL-AGENT-1: under the OS, agents' app actions (app.json `actions`) are answered by this page.
  if (window.parent !== window) connect({ backend: "os" }).onAction(serviceActions(api));
  return createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <App api={api} preview={preview} />
    </StrictMode>,
  );
});
