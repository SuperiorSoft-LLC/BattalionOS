# The signed services catalog (CM-C4)

Design: `CLOUD-MANAGER.md` section 7.5. A catalog is `catalog.json` plus `catalog.json.minisig` next to it (the same
address plus `.minisig`). The signature is minisign, the Armory's (`battalion-host` signs and `minisign-verify` checks).
The engine side is `crates/battalion-services/src/catalogs.rs`.

## What the engine does

- **Verify.** `CatalogStore::load` reads the catalog and its signature and checks it against the **trusted catalog keys**,
  `<BattalionOS dir>/trust/catalog-keys.json` (`TrustList::default_path`). The result names the signer (label, key id,
  fingerprint).
- **Refuse.** No signature is `catalog-unsigned`. A file that does not match its signature is `catalog-bad-signature`.
  A signer not in the list is `catalog-untrusted-key`, with the key id and, when the catalog names its signer
  (`"signer": {"name": ..., "publicKey": ...}`) **and that key really verified the file**, the fingerprint for the trust
  prompt. A catalog that does not carry the key cannot be trusted (nothing proves who signed it). A refused catalog never
  touches the last good copy.
- **Last good copy.** A catalog that passed is kept in `<state>/catalog/<source hash>/`. When the source does not answer,
  that copy is served (marked `fromCache`), checked against the trust list as it is now, so an untrusted key stops serving
  an old copy. A wrong catalog is a refusal, not "down": it never falls back silently.
- **Unsigned local file (design Q10).** Only a `file:` source, only with `LoadOpts { allow_unsigned_local: true }`, and the
  result carries `UNSIGNED_WARNING`. An unsigned https catalog is always refused.

## The trust list and the placeholder

`catalog-keys.json` is `{"schema": 1, "keys": [{"label", "publicKey", "placeholder"?}]}`. A missing file is the shipped
default: one **placeholder** entry for SuperiorSoft (`publicKey` is `PLACEHOLDER-SUPERIORSOFT-CATALOG-KEY`, `placeholder:
true`). A placeholder is never a key: it cannot match a signature, and `TrustList::trust` refuses it.

**The owner's decision (C1/Q3):** when the real SuperiorSoft catalog key exists, replace the placeholder entry's
`publicKey` with its minisign public key line and drop `placeholder`. Nothing else changes. This work used throwaway keys
only and never touched `battalionos-signing` or `.infantry-keys`.

## Signing: `scripts/catalog-sign`

```text
scripts/catalog-sign new-key <dir> [name]                             a throwaway key pair (<name>.key, <name>.pub)
scripts/catalog-sign sign <catalog.json> --key <name>.key [--out f]   writes catalog.json.minisig
scripts/catalog-sign verify <catalog.json> --pub <name>.pub
```

(`scripts/catalog-sign.ps1` on Windows.) It refuses to read or write any path inside `battalionos-signing` or
`.infantry-keys`, and it only signs a file that parses as a catalog.

## The sample

`crates/battalion-services/fixtures/catalog/`: `catalog.json` with starbase, postgres and caddy and their manifests
(`manifests/`), the Starbase manifest shape with **placeholder digests** (`sha256:1111...`, `2222...`, `3333...`) and a
placeholder publisher key. To try it: make a throwaway key, sign the catalog, and add it in the Services app.

## The Services app

"Add catalog…" (Catalog tab): a web address or a file, the engine reads it (`os_services_catalog_probe`, saves nothing)
and the dialog shows who signed it: a trusted signer adds at once; an untrusted one shows the fingerprint to compare and
"Trust this signer and add" (`os_services_catalog_trust`, then `os_services_catalog_add`); an unsigned local file shows
the warning and needs a tick box (`allowUnsigned`); anything else is refused with the reason. The engine's command side
that answers these three commands is the next slice; the app runs them against the mock engine, with the real names.
