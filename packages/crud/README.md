<!-- SPDX-License-Identifier: MPL-2.0 -->
# @battalion/crud

Core CRUD views for BattalionOS apps over JSON collections (MPL-2.0). Design: [docs/crud/DESIGN.md](../../docs/crud/DESIGN.md).

- Built app (Node): depend on `link:<path>/packages/crud`, import `@battalion/crud` and `@battalion/crud/styles.css`.
- Plain app (no Node for the app author): import `/_bos/sdk/crud/1/battalion-crud.js` and link
  `/_bos/sdk/crud/1/battalion-crud.css`; the OS serves them in every app origin (CRUD-7, design section 12). Or copy
  `dist/battalion-crud.js` and `dist/battalion-crud.css` into the app folder and import them from the page (your copy
  wins). `BATTALION_CRUD_COPY_TO=<app>/lib pnpm build` refreshes such a copy.
- A change to `dist/` reaches the OS at its next build (`crates/battalion-host/src/sdk.rs` embeds it). A breaking change
  to what apps import gets a new major there.
- Depends on no OS client: a store takes one `OsCall` (`bos.call` of `@battalionos/app-api`, or `send` of `bos-frame.js`).
- `pnpm install && pnpm test && pnpm build` here; a standalone package like `packages/app-api`.
