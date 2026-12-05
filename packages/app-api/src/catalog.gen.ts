// SPDX-License-Identifier: MPL-2.0
// GENERATED from crates/battalion-app-api/schemas/catalog.schema.json by src/gen.ts. Do not edit: change the schema,
// then run UPDATE_GEN=1 pnpm vitest run test/gen.test.ts.

export type Catalog = { schema: 2; apps: CatalogApp[] };
export type CatalogApp = { id: string; name: string; publisher?: string; summary?: string; license?: string; icon?: string; homepage?: string; publicKey: string; contract: CatalogContract; permissions?: string[]; channels: { [key: string]: string }; platforms?: string[]; category?: string; description?: string; screenshots?: string[] };
export type CatalogContract = { min: number; max: number };
