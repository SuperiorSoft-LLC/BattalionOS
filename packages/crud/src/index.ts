// SPDX-License-Identifier: MPL-2.0
// @battalion/crud: the core CRUD view building blocks of BattalionOS apps. A collection is a JSON definition (schema.ts);
// its records are JSON on the OS (stores.ts); the views draw it (views.tsx). docs/crud/DESIGN.md has the whole design.
export * from "./schema";
export * from "./records";
export * from "./stores";
export * from "./fields";
export * from "./kinds";
export * from "./kind-fields";
export * from "./relations";
export * from "./views";
export * from "./edit";
export * from "./list";
export { applyOsTheme, followOsTheme, isDarkColor } from "./theme";
export { mount, type MountOptions, type Mounted } from "./mount";
export * from "./access";
export * from "./markdown";
// CRUD-SB-1: the optional StarBase store (records in a StarBase CMS collection over its REST API).
export * from "./starbase";
