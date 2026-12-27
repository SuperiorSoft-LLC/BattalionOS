// SPDX-License-Identifier: Apache-2.0
// `pnpm dev`: the page on http://127.0.0.1:5174. `pnpm build`: the app folder `dist-app/` = app.json + ui/ (install it from the Armory).
// app-api is taken from this repository's source (an alias, so no package link is needed).
import react from "@vitejs/plugin-react";
import { copyFileSync, existsSync, mkdirSync } from "node:fs";
import { resolve } from "node:path";
import { defineConfig } from "vite";

const appApi = resolve(import.meta.dirname, "../../packages/app-api/src/index.ts");

export default defineConfig({
  base: "./",
  resolve: { alias: { "@battalionos/app-api": appApi } },
  plugins: [
    react(),
    {
      name: "bos-app-json",
      closeBundle() {
        mkdirSync("dist-app", { recursive: true });
        copyFileSync("app.json", "dist-app/app.json");
        if (existsSync("icon.png")) copyFileSync("icon.png", "dist-app/icon.png");
      },
    },
  ],
  server: { host: "127.0.0.1", port: 5174, strictPort: true, fs: { allow: [import.meta.dirname, resolve(import.meta.dirname, "../../packages/app-api/src")] } },
  build: { outDir: "dist-app/ui", emptyOutDir: true },
});
