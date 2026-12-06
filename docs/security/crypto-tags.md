# Algorithm tags and SHA-384 (CRYPTO-TAG-1, CRYPTO-HASH-1)

Status: 2026-12-06. Follows [crypto-inventory.md](crypto-inventory.md) P5 and P6. The ids (T3, R2, ...) are the
inventory's.

**Rule.** Every format below now names its algorithm. Readers are tolerant: an absent tag means the algorithm the
format used before the tag, and an unknown tag is refused (it never verifies, never opens, never matches). Writers add
the tag where an older reader ignores it (a new JSON field). Where the tag would change a string an older reader parses
(a pin, a wire hash pinned by a published schema), the writer keeps the old form for now; the new form is read
everywhere, so the write switch is a later one-line change once the fleet reads it.

| Id | Format | Tag | Absent means | Written now | SHA-384 |
|---|---|---|---|---|---|
| T3 | BOS pairing pin (QR `c`, `cert=`, `os.json pcSources[].cert`) | `sha256:` / `sha384:` prefix; the QR's raw digest length | SHA-256 (bare hex) | bare SHA-256 (older phones read it) | read and checked; write switch later |
| R2 | BOS `pc-repo/devices.json` device | `alg` | `sha256` | `alg: sha256` | - |
| S9 | BOS remote-approve `SignedAnswer` | `v` | 1 | `v: 1` | - |
| E1 | BOS keystore `vault.json` passphrase wrap | `wraps.passphrase.alg` | `xchacha20poly1305` | yes | - |
| H2 | Services audit line (`audit.jsonl`, `audit` frames) | `alg` (inside the hash when present) | `sha256`, out of the hash | no `alg` (SHA-256): the `audit` frame v1 schema pins a 64-hex hash | read; write switch with the frame's next version |
| H3 | Services device set (`devices.json`) | `alg` (inside the hash) | `sha256` | `alg: sha384` | new versions are SHA-384, chained onto older SHA-256 ones |
| H5 | Services catalog signer fingerprint (display) | `SHA384 ` word | - | full SHA-384, 24 groups of four hex | yes (was a 128-bit SHA-256 prefix) |
| S13 | Services manifest `signature.cosign` | `keyType` | `ecdsa-p256-sha256` | not written (manifests are the publisher's) | - |
| R12 | Infantry runner bearer pin (`irb1.<name>.<pin>.<secret>`) | `sha256:` / `sha384:` prefix | SHA-256 (bare hex) | bare SHA-256 (older orchestrators read it) | read and checked over the real handshake |
| E5 | Infantry `keystore.json` sealed record | `alg` | `aes-256-gcm` | yes | - |
| S14 | Infantry `module.sig.json` | `alg`, `digestAlg` | `ed25519`, `sha256` | publishers write it (no in-repo signer) | `digestAlg: sha384` reads |
| S14 | Infantry `plugin-signers.json` key | `ed25519:` prefix | ed25519 (bare base64) | `ed25519:<base64>` | - |
| H7 | Infantry plugin folder digest | file name `module.sha384` | `module.sha256` | publishers write it | `module.sha384` is checked when present |

Already tagged before this ticket: Services `bosg_` grants (R5: `{alg, token_hash}`, SHA-384, SVC-SEC-2); the feed
`sigAlg` (S1, CRYPTO-INV-1). Not here: the sealKey `kem` field (T10) is PQ-SEAL-1's; `planSha256` (H4) is a
device-computed, device-signed wire field whose name carries the hash, so moving it needs a contract version across the
clients (its own ticket).
