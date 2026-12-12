// SPDX-License-Identifier: MPL-2.0
import { defineConfig } from "vitest/config";
import { searchForWorkspaceRoot } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { resolve } from "node:path";

// Built to ui/dist (tauri.conf.json frontendDist). login.html stays a static second page; window.html is the host page of a native
// window (WM-6); terminal.html is a BattalionOS terminal window (BOS-TERM-1).
// WEB-4: `vite build --mode web` is the browser bundle bos-server serves (`web.root`): the shell and the sign-in page only (the
// native-window and terminal pages are desktop windows), into dist-web.
export default defineConfig(({ mode }) => {
  const web = mode === "web";
  const pages = { index: resolve(import.meta.dirname, "index.html"), login: resolve(import.meta.dirname, "login.html") };
  return {
  plugins: [react(), tailwindcss()],
  base: "./",
  build: { outDir: web ? "dist-web" : "dist", rollupOptions: { input: web ? pages : { ...pages, window: resolve(import.meta.dirname, "window.html"), terminal: resolve(import.meta.dirname, "terminal.html") } } },
  // BOS-31: the dev server of the OS's own screens, on this PC's loopback only (never --host), on a port the dev script chooses.
  // REF-BOS-T1: the kit's window client imports app-api's frame transport (packages/app-api/src), outside this root.
  server: {
    host: "127.0.0.1", port: Number(process.env.BOS_UI_PORT ?? 1431), strictPort: true,
    fs: { allow: [searchForWorkspaceRoot(process.cwd()), resolve(import.meta.dirname, "../../../packages/app-api/src")] },
  },
  test: { include: ["test/**/*.test.ts"], environment: "node" },
  };
});
