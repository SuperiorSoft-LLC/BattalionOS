// SPDX-License-Identifier: MPL-2.0
// GENERATED from crates/battalion-app-api/schemas/catalog.schema.json by src/gen.ts. Do not edit: change the schema,
// then run UPDATE_GEN=1 pnpm vitest run test/gen.test.ts.

export type Catalog = { schema: 2; apps: CatalogApp[] };
export type CatalogApp = { id: string; name: string; publisher?: string; summary?: string; license?: string; icon?: string; homepage?: string; publicKey: string; contract: CatalogContract; permissions?: string[]; channels: { [key: string]: string }; platforms?: string[]; category?: string; description?: string; screenshots?: string[]; keywords?: string[]; docs?: string; publicKeyPq?: KeyIntro; publicKeyPqRotations?: KeyRotation[]; publicKeyRotations?: EdKeyRotation[] };
export type KeyIntro = { alg: "ml-dsa-65"; key: string; version: number; signature: string };
export type KeyRotation = { alg: "ml-dsa-65"; key: string; version: number; prevAlg: string; prevKey: string; signature: string; signaturePq: string };
export type EdKeyRotation = { alg: "minisign-ed25519"; key: string; version: number; prevAlg: "minisign-ed25519"; prevKey: string; signature: string; signaturePq?: string };
export type CatalogContract = { min: number; max: number };
