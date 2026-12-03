// SPDX-License-Identifier: Apache-2.0
// "Add catalog" against the mock engine, through the real command names: a trusted signer adds at once; an untrusted
// one is refused until the person trusts its key; an unsigned web catalog is refused, an unsigned local file needs the
// explicit flag; a changed catalog is refused.
import { describe, expect, it } from "vitest";
import { servicesOver } from "../src/api";
import { mockEngine, SAMPLE_CATALOG_URL, SAMPLE_SIGNER } from "../src/mock/engine";

type Sources = NonNullable<NonNullable<Parameters<typeof mockEngine>[0]>["catalogSources"]>;
const make = (catalogSources?: Sources) => servicesOver(mockEngine({ stepMs: 0, latencyMs: 0, catalogSources }), async () => "C:/mine/catalog.json");
const text = JSON.stringify({ schema: 1, entries: [{ id: "extra-svc", name: "Extra", versions: [{ version: "1.0.0", summary: "", memoryMinMb: 64, image: { ref: "x", digest: "sha256:" + "0".repeat(64), sizeMb: 1 } }] }] });

describe("add catalog", () => {
  it("an untrusted signer shows its fingerprint, is refused to add, and is added after the person trusts the key", async () => {
    const api = make();
    const p = await api.catalogProbe(SAMPLE_CATALOG_URL);
    expect(p).toMatchObject({ state: "untrusted", keyId: SAMPLE_SIGNER.keyId, fingerprint: SAMPLE_SIGNER.fingerprint, name: SAMPLE_SIGNER.name });
    await expect(api.catalogAdd(SAMPLE_CATALOG_URL)).rejects.toThrow(/catalog-untrusted-key/);
    await api.catalogTrust({ keyId: SAMPLE_SIGNER.keyId, publicKey: SAMPLE_SIGNER.publicKey, label: SAMPLE_SIGNER.name });
    expect(await api.catalogProbe(SAMPLE_CATALOG_URL)).toMatchObject({ state: "trusted", signer: { keyId: SAMPLE_SIGNER.keyId, fingerprint: SAMPLE_SIGNER.fingerprint } });
    await api.catalogAdd(SAMPLE_CATALOG_URL);
    expect((await api.catalog("this-pc")).sources.map((s) => s.url)).toContain(SAMPLE_CATALOG_URL);
  });

  it("a key the catalog did not name cannot be trusted", async () => {
    const api = make();
    await expect(api.catalogTrust({ keyId: "0000000000000000", publicKey: "RWQother", label: "x" })).rejects.toThrow(/catalog-untrusted-key/);
  });

  it("a catalog that does not carry its signer's key cannot be verified or added", async () => {
    const { publicKey: _p, ...bare } = SAMPLE_SIGNER;
    const api = make({ "https://a.example/c.json": { text, signer: bare } });
    const p = await api.catalogProbe("https://a.example/c.json");
    expect(p).toMatchObject({ state: "untrusted", keyId: bare.keyId });
    expect((p as { publicKey?: string }).publicKey).toBeUndefined();
    await expect(api.catalogAdd("https://a.example/c.json")).rejects.toThrow(/catalog-untrusted-key/);
  });

  it("a changed catalog and an unsigned web catalog are refused", async () => {
    const api = make({ "https://t.example/c.json": { text, tampered: true, signer: SAMPLE_SIGNER }, "https://u.example/c.json": { text, unsigned: true } });
    expect(await api.catalogProbe("https://t.example/c.json")).toMatchObject({ state: "refused", code: "catalog-bad-signature" });
    expect(await api.catalogProbe("https://u.example/c.json")).toMatchObject({ state: "refused", code: "catalog-unsigned" });
    await expect(api.catalogAdd("https://t.example/c.json")).rejects.toThrow(/catalog-bad-signature/);
    expect(await api.catalogProbe("https://down.example/c.json")).toMatchObject({ state: "refused", code: "catalog-source-down" });
  });

  it("an unsigned local file warns, and is added only with the explicit flag", async () => {
    const api = make({ "file:///C:/mine/catalog.json": { text, unsigned: true } });
    const url = (await api.pickCatalogFile())!;
    expect(url).toBe("file:///C:/mine/catalog.json");
    const p = await api.catalogProbe(url);
    expect(p).toMatchObject({ state: "unsigned", fromFile: true, services: 1 });
    expect((p as { warning: string }).warning).toMatch(/not signed/);
    await expect(api.catalogAdd(url)).rejects.toThrow(/catalog-unsigned/);
    await api.catalogAdd(url, true);
    expect((await api.catalog("this-pc")).entries.some((e) => e.id === "extra-svc")).toBe(true);
  });
});
