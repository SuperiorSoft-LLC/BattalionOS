<!-- SPDX-License-Identifier: MPL-2.0 -->
# @battalion/crud

Core CRUD views for BattalionOS apps over JSON collections (MPL-2.0). Design: [docs/crud/DESIGN.md](../../docs/crud/DESIGN.md).

- Built app (Node): depend on `link:<path>/packages/crud`, import `@battalion/crud` and `@battalion/crud/styles.css`.
- Plain app (no Node for the app author): copy `dist/battalion-crud.js` and `dist/battalion-crud.css` into the app folder
  and import them from the page. `BATTALION_CRUD_COPY_TO=<app>/lib pnpm build` refreshes such a copy.
- Depends on no OS client: a store takes one `OsCall` (`bos.call` of `@battalionos/app-api`, or `send` of `bos-frame.js`).
- `pnpm install && pnpm test && pnpm build` here; a standalone package like `packages/app-api`.
