// SPDX-License-Identifier: MPL-2.0
// `pnpm build`: dist/battalion-crud.js, ONE ES module with React inside (production build), and dist/battalion-crud.css.
// That file is the no-Node way to use the views: a plain app copies the two files into its own folder (no Node for the
// app author). BATTALION_CRUD_COPY_TO=<app>/lib makes the build refresh such a copy.
import react from "@vitejs/plugin-react";
import { copyFileSync, mkdirSync } from "node:fs";
import { defineConfig } from "vite";

export default defineConfig(({ command }) => ({
  plugins: [
    react(),
    {
      name: "copy-to-plain-app",
      apply: "build",
      closeBundle() {
        const to = process.env.BATTALION_CRUD_COPY_TO;
        if (!to) return;
        mkdirSync(to, { recursive: true });
        for (const f of ["battalion-crud.js", "battalion-crud.css"]) copyFileSync(`dist/${f}`, `${to}/${f}`);
      },
    },
  ],
  // The bundle is React's production build; tests (vitest serve) keep the development one.
  define: command === "build" ? { "process.env.NODE_ENV": JSON.stringify("production") } : {},
  build: {
    outDir: "dist",
    emptyOutDir: true,
    cssCodeSplit: false,
    minify: true,
    rolldownOptions: { output: { minify: true } },
    lib: { entry: "src/bundle.ts", formats: ["es"], fileName: () => "battalion-crud.js", cssFileName: "battalion-crud" },
  },
}));
