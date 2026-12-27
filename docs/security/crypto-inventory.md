# Crypto inventory and post-quantum migration plan (CRYPTO-INV-1)

Status: inventory as of 2026-12-05. Read-only survey plus one seam (`sigAlg`, below). The owner holds every signing
key and CI secret; nothing here changes them.

**Why.** The NSA/CISA/ONCD joint statement of 2026-12-02 says AI-lab findings "weaken some cryptography currently in
use", without naming algorithms, and urges a faster CNSA 2.0 / post-quantum (PQ) migration. Ed25519, other ECC and old
DH groups are outside CNSA 2.0 but not known to be broken. The aim is to make every auth/crypto mechanism a swappable
layer: a format names its algorithm, a verifier dispatches on that name, and a rollout never strands an old install.

**Scope and refs surveyed** (read with `git show` / `git grep` only):

| Repo | Ref | Live line |
|---|---|---|
| BattalionOS | `origin/armory-pc-1` (4334f0d) | Rust workspace `crates/*` |
| battalionos-services | `origin/license-3` (71fdb11) | Rust workspace; uses battalion-host/keystore/ssh at BattalionOS rev 01269b2 |
| battalionos-armory, -files, -writer, -blog, -calendar | `origin/main` | web-UI packages; armory/files/writer have sign/package scripts |
| battalion-phone | local `master` (no remote) | web UI |
| hello-phone | built `dist-app/` only (not a git repo) | nothing crypto |
| infantry-ai (agenthq-standalone) | `origin/battalion-os` (a66ca6a5f, 0.8.20) | Rust `rust/` + `app/src-tauri`; Kotlin is legacy (`--legacy-backend`), except the Sites SSH half (not ported) |

Legend: **Q** = quantum exposure. *Shor* = broken outright by a cryptographically relevant quantum computer (RSA, ECC,
DH, X25519, Ed25519, P-256). *Grover* = effective strength roughly halved (SHA-256 -> ~128-bit preimage, a 256-bit
symmetric key -> ~128-bit); fine in practice. *HNDL* = harvest now, decrypt later: recorded traffic is at risk today.
**CNSA 2.0** asks for AES-256, SHA-384/512, ML-KEM-1024, ML-DSA-87, LMS/XMSS (firmware/software signing). Nothing in
these repos is CNSA 2.0 aligned yet; that is expected for a consumer OS and is the target, not a defect.
**Tag** = does the format name its algorithm/version (can it be swapped without guessing)?

## 1. Inventory

### 1.1 Library versions (Cargo.lock)

| Crate | BattalionOS | Services | Infantry AI (Rust) | Note |
|---|---|---|---|---|
| rustls | 0.23.46, `ring` provider (`crates/battalion-host/Cargo.toml:28`) | 0.23.46 via ureq, ring | 0.23.46: runner link on ring; Tauri app also has aws-lc-rs 1.19.0 via reqwest `rustls` | **ring has no ML-KEM; aws-lc-rs offers X25519MLKEM768 by default** |
| ring | 0.17.14 | 0.17.14 | 0.17.14 | |
| aws-lc-rs | absent (deliberate: host `Cargo.toml:25-26` "no aws-lc") | absent | 1.19.0 (app only) | |
| ureq | 2.12.1 (rustls+ring, webpki-roots) | 2.12.1 | 2.12.1 with `native-tls` 0.2.18 (SChannel / OpenSSL 0.10.82 / Security.framework) | |
| russh | 0.65.4 `["ring","flate2"]` (`crates/battalion-ssh/Cargo.toml:16`) | 0.65.4 (from BattalionOS) | - (Sites SSH is Kotlin: Apache MINA SSHD 2.14.0) | russh pulls **ml-kem 0.3.4** |
| ed25519-dalek | 2.2.0 (+3.0.0 via russh) | 2.2.0 / 3.0.0 | - (ring Ed25519) | |
| minisign-verify | 0.3.0 | 0.3.0 | 0.3.0 (tauri-plugin-updater 2.14.1); minisign 0.10.0 in CLI | Ed25519 only |
| rcgen | 0.13.2 (ring) | 0.13.2 | 0.13.2 | ECDSA P-256 certs |
| argon2 | 0.5.3 | 0.5.3 | - | |
| chacha20poly1305 | 0.10.1 | 0.10.1 | - | |
| sha2 / blake2 | 0.10.9 / 0.10.6 | same | sha2 0.10 | |
| ML-DSA (any) | absent | absent | absent | needed for hybrid signatures |

### 1.2 Signing and verification

| # | What | Algorithm | Library | Where | Protects | Q / CNSA | Tag |
|---|---|---|---|---|---|---|---|
| S1 | App package (`.bosapp`) signatures | minisign `ED` (Ed25519 over BLAKE2b-512); legacy `Ed` refused | minisign-verify 0.3 | BOS `crates/battalion-host/src/armory/sig.rs:9-24`, `package.rs:53`; key pinned at first install `catalog.rs:212`, `armory/mod.rs:16-17` | package integrity + author | Shor / no | minisign 2-byte alg id only; feed had none -> **`sigAlg` added (this ticket)** |
| S2 | App signing scripts | same, Node `node:crypto`; secret key unlocked by scrypt (libsodium scryptsalsa208sha256 params) | Node 22 | armory/files/writer `scripts/minisign.mjs:17-60,85-87`, `scripts/package.mjs:77-88`; BOS `templates/page-app/scripts/minisign.mjs:5-80`; Services `scripts/minisign.mjs:85` | publishing | Shor / no | as S1 |
| S3 | OS desktop update (MSI) | minisign Ed25519 (Tauri signer key) | own verifier -> `sig::verify_stream` | BOS `armory/osupdate.rs:265-267`, pubkey `crates/battalion-desktop/tauri.conf.json:21`; CI `.github/workflows/os-desktop-release.yml:103-109`, `packaging/release-os.ps1:51` | OS self-update | Shor / no | minisign id only |
| S4 | **One key for OS updates and bundled apps** | - | - | CI maps `BOS_UPDATER_PRIVATE_KEY` -> `BOS_APP_SIGNING_KEY` (BOS `android-release.yml:111-112`, `os-desktop-release.yml:94-95`; armory/files `release.yml:65-74`; Services `release.yml:72-81`) | - | key-separation issue, not PQ | owner |
| S5 | Android OS update feed | **unsigned**; SHA-256 of APK only, over webpki HTTPS, plus APK cert continuity | - | BOS feed built `android-release.yml:176`; checked `osupdate.rs:292-318` | phone OS update | the APK signature (below) is the real anchor | none |
| S6 | Android APK signing | apksigner defaults (v1/v2/v3 by minSdk), v4 `.idsig` deleted; key alg in the `BOS_ANDROID_KEYSTORE_B64` secret (unknown here) | build-tools 36.0.0 | BOS `android-release.yml:157-161`; debug-only signingConfig `gen/android/app/build.gradle.kts:59` | APK identity | Shor (RSA/EC) / no; Android has no PQ APK scheme yet | platform |
| S7 | Device local-repo key | Ed25519 + BLAKE2b key id; **stored unencrypted** `<home>/keys/local-repo.key` | ed25519-dalek 2 | BOS `armory/devicekey.rs:5,35,142-149`; Infantry CLI `infantry-cli/src/localrepo.rs:54-74` (also unencrypted) | dev/local repo | Shor | minisign id |
| S8 | Keystore signing capability | minisign `ED` from vault key | keystore | BOS `crates/battalion-keystore/src/lib.rs:735-743`, `caps.rs:401`, `keyvault.rs:341` | app signatures, SSH | Shor | minisign id |
| S8b | Signing keys page (KEYS-UI-1) | minisign `ED` from a key file sealed in the vault (`os/signing/<id>`); password-protected files opened by scrypt | minisign 0.10 | BOS `crates/battalion-host/src/signing.rs` | OS, app and program updates | Shor | minisign id |
| S9 | Remote-approve answers | minisign `ED` from the phone device key over `battalionos-approval-v1\n...` | minisign-verify | BOS `armory/pcrepo/approvals.rs:40,96-112,197-199` | install approvals | Shor | domain `-v1`; JSON `SignedAnswer` has no version |
| S10 | Services device commands/sessions, catalogs, manager releases | minisign `ED` | minisign-verify 0.3 | Services `crates/battalion-services-auth/src/devices.rs:109-118`, `lib.rs:189,419`; `battalion-services-api/src/message.rs:7` (`battalionos-services-v1`); `battalion-services/src/catalogs.rs:24`, `bin/catalog-sign.rs`; `bos-cloud-manager/src/release.rs:47-49`; `services-engine/src/remote.rs:352` | control plane | Shor | domain `-v1` + minisign id |
| S11 | Services sealKey + connect-auth | raw Ed25519 | ed25519-dalek 2 | Services `battalion-services-api/src/dialhome.rs:13-17,365-388` | manager link | Shor | domain strings `-v1` |
| S12 | OpenSSH user certs | `ssh-ed25519-cert-v01` | russh / ssh-key | Services `dialhome.rs:7-9,75`, `battalion-services-remote/src/auth.rs:34`; BOS `crates/battalion-ssh/src/client.rs:27`; Infantry Kotlin `SitesSsh.kt:72-76` | SSH login | Shor | SSH alg names (swappable) |
| S13 | cosign image signatures | ECDSA P-256 / SHA-256 | p256 0.13.2 | Services `crates/battalion-cosign/src/lib.rs:12,58,79` | container images | Shor | none (by key) |
| S14 | Infantry plugin signatures `module.sig.json` | Ed25519 over hex `folder_digest` (SHA-256) | ring | Infantry `rust/crates/compose/src/sources.rs:391-403,419-421,432-456,474-488` | plugin code | Shor | **none** (`{publicKey,digest,signature,license}`) |
| S15 | Infantry Armory app updates | Ed25519 (`UnparsedPublicKey(ED25519)`) | ring | Infantry `rust/crates/compose/src/armory.rs:10,237-264` | daemon-installed apps | Shor | none |
| S16 | Infantry desktop shell update | minisign Ed25519 | tauri-plugin-updater 2.14.1 | Infantry `app/src-tauri/tauri.conf.json:49`, `app/src-tauri/src/update.rs:30-35` | app self-update | Shor | minisign id |
| S17 | Infantry Android APK update | feed `signature` empty; SHA-256 + HTTPS + APK signing | - | Infantry `app/src-tauri/src/feed.rs:194-196`, `android_update.rs:76` | phone app update | as S5 | none |

### 1.3 Key exchange / TLS / SSH

| # | What | Algorithm | Where | Protects | Q | Tag |
|---|---|---|---|---|---|---|
| T1 | BOS outbound HTTPS (catalogs, feeds, OS updates) | rustls+ring: X25519 / P-256 / P-384 ECDHE, TLS 1.2+1.3 | ureq in `crates/battalion-host` | integrity (packages are also signed/hashed) | Shor; HNDL low (public data) | TLS negotiates |
| T2 | PC<->phone pairing TLS | **TLS 1.3 only**, rustls+ring; cert rcgen **ECDSA P-256/SHA-256**, self-signed SAN `battalionos-pc`; key `tls-key.der` unencrypted | BOS `armory/pcrepo/tls.rs:30-31,54-61,76-77,124-125` | bearer + app traffic on the LAN | Shor; **HNDL medium** (carries the device bearer) | TLS negotiates |
| T3 | Pairing pin | SHA-256 of leaf DER, hex, constant-time compare | BOS `tls.rs:35-36,95-101`; QR `v=2` `pcsource.rs:165-194`; `os.json pcSources[].cert` `pcsource.rs:62` | binding to the PC | Grover only | QR has `v=2`; **pin has no alg prefix** |
| T4 | BattalionOS SSH client | russh 0.65.4 defaults (`client.rs:141-145`, no override) -> **`mlkem768x25519-sha256` first**, then curve25519; Ed25519 user key only (`signer.rs:30`); host keys TOFU, `SHA256:` fingerprints (`known_hosts.rs:32-89,131-133`) | `crates/battalion-ssh` | Sites/Services SSH | **PQ hybrid KEX already on** whenever the server offers it (OpenSSH >= 9.9); auth still Shor | SSH names |
| T5 | Services outbound HTTPS + dial-home `wss` | rustls+ring (ureq) | Services `battalion-cosign/src/lib.rs:263-277`, `catalogs.rs:270`, `dialhome.rs:11` | registry pulls, catalogs, **manager link** | Shor; **HNDL medium** for dial-home | |
| T6 | Services Caddy edge | Caddy 2.9.1, ACME or `tls internal`, ECDSA certs | Services `crates/battalion-services/src/caddy.rs:28-69` | hosted sites | Caddy >= 2.10 (Go 1.24) offers X25519MLKEM768 by default | |
| T7 | Infantry remote-runner link | rustls+ring, **TLS 1.2 and 1.3** (`with_safe_default_protocol_versions`), self-signed P-256 runner cert, SHA-256 pin via `.dangerous()` verifier; `plain` mode has no TLS | Infantry `rust/crates/infantry-runner-link/src/tls.rs:11,56,62-71,94-128` | runner commands + bearer | Shor; **HNDL high** (agent commands, repo content, credentials cross it) | bearer `irb1` only |
| T8 | Infantry daemon HTTP/WS | plain HTTP/WS (loopback; CLI warns on cleartext `ws://`) | Infantry `infantry-cli/src/cli/mod.rs:269-283` | local | n/a | |
| T9 | Infantry HTTPS clients | daemon/CLI: native-tls (OS stack); Tauri app: reqwest+rustls on **aws-lc-rs** | Infantry `infantry-daemon/Cargo.toml`, `app/src-tauri/Cargo.toml` | API calls | app: X25519MLKEM768 offered by default; daemon: depends on the OS (Windows 11 SChannel added ML-KEM hybrid in 2025 builds) | |
| T10 | Sealed "ask" secrets | X25519 sealed box to the manager key (`battalionos-manager-sealkey-v1`) | Services `dialhome.rs:40-45,231,319-349` | user secrets in transit/at rest | **Shor; HNDL highest** | domain `-v1`, frame has no `kem` field |

### 1.4 Encryption at rest and key derivation

| # | What | Algorithm | Where | Q | Tag |
|---|---|---|---|---|---|
| E1 | BattalionOS keystore vault | **Argon2id** (m=64 MiB, t=3, p=1 default; caps m<=1 GiB, t<=64, p<=16) wraps a 32-byte VMK; **XChaCha20-Poly1305**, 24-byte nonce; AD = BLAKE2b-256 of domain+id+created | BOS `crates/battalion-keystore/src/vault.rs:4-8,59-66,127-200`, `lib.rs:93-129` | Grover only (fine) | `schema` 2, `kdf.alg`, magic `BKV2`; **AEAD has no alg field** (implied by schema) |
| E2 | Keystore latch (TPM / Android Keystore) | slot only; `NoLatch` implemented | BOS `latch.rs:4-45` | - | `kind` |
| E3 | Services vault | Argon2id m=256 MiB t=3 p=1, min passphrase 8 | Services `crates/battalion-services-vault/src/lib.rs:35-68` (cipher via battalion-keystore, E1) | Grover | as E1 |
| E4 | Services service secrets | **plaintext JSON** 0600 unless an OS SecretStore is set | Services `battalion-services/src/state.rs:13,35,533-542` | n/a | none |
| E5 | Infantry vault | AES-256-GCM (ring), 96-bit nonce; master key from DPAPI (Win) / keychain / secret-tool / `keystore.key` file, or `INFANTRY_KEYSTORE_KEY` -> **SHA-256 of the text, no salt, no KDF** | Infantry `rust/crates/infantry-vault/src/keystore.rs:22-23,61-64,574-640`, `os_vault.rs:85-95,152-177` | Grover | file `v`; **records `{nonce,ct}` untagged** |
| E6 | Infantry vault backups | PBKDF2-HMAC-SHA256 600k (210k-10M) + AES-256-GCM, AD = header | Infantry `infantry-vault/src/backup.rs:16-18,73-116`, `limits.rs:24` | Grover | **fully tagged** (`format`,`v`,`kdf`,`iterations`) - the model to copy |
| E7 | Infantry Android token | AndroidKeyStore AES-256-GCM, IV‖ct base64 | Infantry `app/src-tauri/gen/android/.../KeystorePlugin.kt:44-61` | Grover | none |
| E8 | Minisign secret keys | scrypt (scryptsalsa208sha256) | S2 scripts | Grover | minisign header |

### 1.5 Hashing

| # | What | Algorithm | Where | Compared? | Tag |
|---|---|---|---|---|---|
| H1 | Package download integrity | SHA-256 | BOS `armory/net.rs:18-27`, `package.rs:30,49`; feeds `pack.rs:264-272` | yes (exact) | field name only; origin records use SRI `sha256-<hex>` (`origin.rs:5,63,282`) - tagged |
| H2 | Services audit hash chain | `sha256(prevHash_hex ‖ canonical_json(line - hash))` | Services `battalion-services-api/src/canonical.rs:132-138`, `command.rs:398-433`, `battalion-services-auth/src/audit.rs` | yes | **none**; `compute_hash` re-serialises the struct, so a new field must be added to the struct first |
| H3 | Services device-set chain | `sha256(prevSetHash ‖ canonical({version,devices}))` | Services `battalion-services-auth/src/devices.rs:1-10` | yes | `schema: 1`, no hash alg |
| H4 | planSha256 (devices sign over it) | SHA-256 | Services `canonical.rs:53-70`, `settings.rs:65`, `release.rs:35-38` | ct_eq | field name |
| H5 | Catalog signer fingerprint | SHA-256 **truncated to 128 bits** | Services `catalogs.rs:58` | yes | none; weakest hash use (~64-bit under Grover; still impractical) |
| H6 | Key fingerprints | SHA-256 first 8 bytes (display) | BOS `sig.rs:27-35` | display only | - |
| H7 | Infantry plugin folder digest | SHA-256 over sorted name\0len\0bytes | Infantry `compose/src/sources.rs:409-421` | yes | none |
| H8 | Content addressing / ids | SHA-256 (ticket/chat images, scripts, slug truncated to 3 bytes) | Infantry various | ids, not security | - |
| H9 | BLAKE2b | minisign prehash, key ids, vault AD | BOS `devicekey.rs:17,35`, `vault.rs:166-200` | - | - |
| H10 | SHA-1 / MD5 | only inside russh / tungstenite (WS handshake) | transitive | - | - |

### 1.6 Random tokens and bearers

| # | Token | Entropy / RNG | Stored | Compare | Where | Tag |
|---|---|---|---|---|---|---|
| R1 | BOS pair code | 80 bits, getrandom, no modulo bias | SHA-256 | constant time, single use, rate-limited | `pcrepo/pairing.rs:15-16,26-30,80,94-108` | none |
| R2 | BOS device bearer `<deviceId>.<secret>` | 160 bits | PC: `hex(sha256)` in `devices.json`; **phone: plaintext** `<home>/keys/pc-sources/<id>.secret` | constant time | `pairing.rs:18-20,157,193-213`; `pcsource.rs:9` | `devices.json` `schema`; hash and bearer untagged |
| R3 | BOS app per-start token | 128 bits getrandom; **falls back to RandomState(pid,time) if getrandom fails** | plaintext `run/<id>/token` | constant time | `armory/process.rs:529-543`, `caps.rs:201-215` | none |
| R4 | fs-service token | >= 32 chars | - | constant time | `tools/fs-service/src/lib.rs:28,61-63,159` | none |
| R5 | `bosg_` deploy grants | 256 bits getrandom, hex | SHA-256 in `agent/grants.json` | **`==` on hashes** (low risk) | Services `services-engine/src/agent.rs:28-46,96-123` | prefix `bosg_`; hash untagged |
| R6 | Services session tokens | 256 bits | SHA-256 map key | hash lookup | Services `battalion-services-auth/src/lib.rs:393,427-438` | none |
| R7 | Services page key | 256 bits | BattalionOS keystore, app record `engine/page-key` (SECRET-HANDOFF-1, Services `2960ad1` on `secret-handoff-1`); the old `store.json` `services.engineKey` is removed after an equal read-back. Plaintext `store.json` only on an OS whose keystore does not serve the app | constant time | Services `services-engine/src/page_key.rs`, `server.rs:33-55` | none |
| R8 | Services manager client nonce | getrandom, **error ignored** (`let _ = getrandom(..)` -> zeros on failure) | - | - | Services `bos-cloud-manager/src/client.rs:22` | - |
| R9 | Starbase `sbt_` | **not on these branches** (Services `docs/web-site-service.md:54`: Starbase has no service token yet) | - | - | - | - |
| R10 | Infantry daemon token | >= 32 chars | SHA-256 | constant-time XOR fold | Infantry `infantry-daemon/src/auth.rs:18-20,61,84-90,175` | none |
| R11 | Infantry phone/CLI/tunnel tokens | UUIDv4-based (~244 bits) | file (no chmod on Windows) | SHA-256 map | Infantry `app/src-tauri/src/daemon.rs:157-164`, `infantry-cli/src/cli/local_cmds.rs:436-498`, `tunnel.rs:31,46` | none |
| R12 | Infantry runner bearer `irb1.<name>.<pin>.<secret>` | 160 bits getrandom | runner: plaintext `<link>/bearer`; orchestrator: plaintext `link.json` (0600 unix) | constant time | Infantry `infantry-runner-link/src/pairing.rs:16-31,143-222`, `store.rs:3-5,81-138` | `irb1` |
| R13 | Infantry trigger webhook | HMAC-SHA256, replay window | - | constant time | Infantry `rust/plugins/official/Infantry_Triggers/daemon/src/webhook.rs:11-67` | `v1=` |
| R14 | Bearer for bos-fs-service in apps | user-supplied | **plaintext localStorage** when "remember" | - | apps `vendor/app-api/src/remote.ts:43,69,212` | none; allows `http://` |

Tokens and symmetric secrets of >= 128 bits are already PQ-safe (Grover leaves >= 64-bit, and these are online
secrets). Their issues are hygiene (plaintext storage, RNG fallbacks), not quantum.

## 2. What is actually at risk

1. **HNDL now:** T10 (X25519-sealed secrets), T7 (runner link), T5 (dial-home), T2 (pairing). Anyone recording this
   traffic today can read it once ECDH falls. Fix: hybrid ML-KEM KEX.
2. **Forgery later:** every signature (S1-S17) is Ed25519/P-256. Not urgent for live forgery (needs a working quantum
   computer), but the *trust anchors* are pinned on devices for years, so the hybrid path must ship long before it is
   needed. Fix: dual signatures.
3. **Not at risk:** Argon2id, XChaCha20-Poly1305, AES-256-GCM, SHA-256/BLAKE2b integrity, >= 128-bit tokens.
   CNSA 2.0 would still prefer AES-256 and SHA-384; that is alignment, not a break.

## 3. Migration plan (ordered by risk x effort)

Each step names its owner gate. "Owner" means it touches signing keys, CI secrets or a release.

### P1. Hybrid PQ KEX for TLS (high risk, low effort)
Switch rustls from `ring` to `aws-lc-rs` (rustls 0.23.46 then offers and prefers **X25519MLKEM768** by default, with
classical fallback) in: BOS `battalion-host` (pairing TLS T2 and ureq T1), Services ureq (T5), Infantry
`infantry-runner-link` (T7). Pin TLS 1.3 on the runner link like pairing already does.
- **Trade-off:** aws-lc-rs needs cmake + a C toolchain (and NASM on Windows) and adds ~2-4 MB; the host comment "no
  aws-lc" records that it was avoided for Android/Windows build simplicity. Alternatives: `rustls-post-quantum` (same
  aws-lc dependency), or a pure-Rust provider (`rustls-rustcrypto` + `ml-kem`, already in the tree via russh) -
  pure Rust but less reviewed and slower. Recommendation: aws-lc-rs behind a cargo feature `pq-tls` (default on for
  desktop, verified on the Android build before it becomes default there). Reversible: it is a provider switch.
- No owner gate (no keys). Needs CI build images to carry cmake/NASM.

### P2. Hybrid KEX for sealed secrets (highest HNDL, medium effort)
Replace the X25519 sealed box (T10) with an HPKE-style X25519+ML-KEM-768 hybrid, a new domain
`battalionos-manager-sealkey-v2`, and a `kem` field in the sealKey frame. The manager publishes both keys; clients
seal with v2 when offered, v1 otherwise; v1 is refused after a set date. **Expensive to reverse**: the manager key
format and the frame are a wire contract between devices and the manager.

### P3. SSH (already done for KEX; verify only)
russh 0.65.4 already prefers `mlkem768x25519-sha256` (T4). Add a test that pins it first in the negotiated list so a
dependency bump cannot drop it silently; confirm target servers run OpenSSH >= 9.9. User/host keys stay Ed25519 until
OpenSSH ships a PQ signature (none standard yet). Infantry's Kotlin Sites SSH (MINA 2.14) does not have ML-KEM; it
goes away with the Rust port.

### P4. Hybrid signatures for update and app signing (high impact, high effort, owner-gated)
Goal: every package, OS update, plugin and catalog carries **two** signatures: the existing minisign Ed25519 and an
ML-DSA-65 (or ML-DSA-87 for CNSA) signature over the same bytes. Contract:
1. **Feed field** `sigAlg` per platform (seam added in this ticket; absent = `minisign-ed25519`) plus a new optional
   `signaturePq` (ML-DSA over the file's BLAKE2b-512, as minisign does). Catalog entry gains `publicKeyPq`.
2. **Verifier rule (dual-signature verification):** an install accepts a package when every signature the *pinned*
   key set can check is valid. A device that pinned only Ed25519 checks Ed25519 and, if the feed offers
   `publicKeyPq` signed by the pinned Ed25519 key (a key-introduction record), pins the PQ key too. After that both
   must verify. A device never accepts a feed that drops a signature it has pinned (downgrade refused).
3. **Rollout that never strands old installs:** (a) ship verifier support first (ignores PQ fields it does not
   know - old OS builds already ignore unknown JSON fields); (b) after the fleet updates, CI signs with both keys;
   (c) only much later, and only by owner decision, would Ed25519 ever become optional. The Ed25519 signature is
   never removed while any supported install relies on it.
4. Library: `ml-dsa` (RustCrypto, pure Rust) or aws-lc-rs ML-DSA (if P1 brings aws-lc in). Node scripts need a
   matching signer (`@noble/post-quantum`) - or move signing into bos-pack (Rust) so there is one implementation.
- **Owner gate:** the owner generates the ML-DSA key, stores it as a new CI secret, and approves the CI change.
  Also the moment to **split the one shared key** (S4) into an OS-update key and an app-publisher key.
- **Expensive to reverse:** once devices pin a PQ key, rotating it needs the key-introduction path. Design that
  record (signed by the old key, carrying a version) before the first PQ key is published.
- Android APK signing (S6) stays on Google's scheme; the Android OS feed (S5) gets the same dual signature as the
  desktop feed so the feed itself is authenticated, not only the APK.

### P5. SHA-384 where hashes are compared (low risk, low effort, format change)
SHA-256 is not broken and stays acceptable; move to SHA-384 only where a format is being versioned anyway (CNSA
alignment): audit chain (H2) at its next schema, device-set chain (H3), planSha256 (H4), plugin digest (H7), pins
(T3). Each needs the tag from P6 first so readers know which hash a record uses. Fix H5 (128-bit truncated
fingerprint) to a full-length digest at the same time.

### P6. Algorithm tag + version on every format that lacks one (low effort, enables P4/P5)
Add, read-tolerant first, written later: TLS pin `sha256:<hex>` (T3, R12 pin field), `devices.json` hash `alg`
(R2), Services audit line `alg` (H2: add to the struct with `#[serde(default)]` and include it in the hash only when
present), `grants.json` `{alg, hash}` (R5), keystore/vault AEAD `wraps.*.alg` (E1) and Infantry vault records
`alg` (E5), `module.sig.json` `alg` (S14), `plugin-signers.json` key type (S14), `SignedAnswer` `v` (S9), sealKey
`kem` (T10), cosign key type (S13). Infantry's backup format (E6) is the model.

### P7. KDF review (low effort)
- BOS/Services Argon2id: m=64 MiB / 256 MiB, t=3, p=1 - meets OWASP (>= 19 MiB, t>=2). Keep; already tagged and
  capped against planted parameters. No change.
- Infantry `INFANTRY_KEYSTORE_KEY` -> **SHA-256 of the text with no salt** (E5): replace with Argon2id (or HKDF if the
  input is guaranteed to be a random 256-bit key) and a stored salt/params. Not quantum, but the weakest KDF here.
- PBKDF2 600k (E6) and scrypt (E8): acceptable; leave.

### P8. Hygiene found on the way (not quantum, cheap)
R3 RNG fallback to RandomState (fail closed instead), R8 ignored getrandom error, R2/R12/R7/E4 plaintext secrets
(move into the keystore), S7 unencrypted local-repo key, R5 non-constant-time hash compare, R14 token in
localStorage over `http://`.

## 4. Follow-up tickets

| Title | Scope | Owner gate |
|---|---|---|
| PQ-TLS-1: rustls on aws-lc-rs with X25519MLKEM768 (BOS host, Services, Infantry runner link) | Add a `pq-tls` cargo feature selecting the aws-lc-rs provider for every rustls config (pairing server/client, ureq, runner link); keep ring as the off switch; pin TLS 1.3 on the runner link; a test asserts the negotiated group is X25519MLKEM768 between two in-process endpoints; prove the Windows, Linux and Android builds (cmake/NASM in CI images). | no (CI image change) |
| PQ-SEAL-1: hybrid X25519+ML-KEM-768 sealed secrets (sealkey-v2) | New sealKey frame with a `kem` field and domain `battalionos-manager-sealkey-v2`; manager publishes both keys; clients prefer v2; v1 accepted until a dated cut-off setting; round-trip and downgrade-refusal tests. | no keys; wire contract review |
| PQ-SSH-1: pin mlkem768x25519 first in battalion-ssh | Test that the client's preferred KEX list starts with `mlkem768x25519-sha256`, and a note in the Sites docs about OpenSSH >= 9.9 servers. | no |
| PQ-SIG-1: dual-signature verification (Ed25519 + ML-DSA) in the OS verifier | Verifier reads `sigAlg` / `signaturePq` / `publicKeyPq`, the key-introduction record, downgrade refusal; nothing signs with ML-DSA yet; test vectors from a throwaway key generated in the test. Ships first so the fleet can verify before anything is signed. | no |
| PQ-SIG-2: CI signs with both keys; split OS-update and app-publisher keys | bos-pack / minisign.mjs emit the PQ signature; release workflows sign twice. | **owner**: generates keys, adds CI secrets, approves |
| PQ-SIG-3: Infantry plugin and Armory signatures get `alg` and ML-DSA | `module.sig.json` `alg`, `plugin-signers.json` key type, dual verification like PQ-SIG-1. | owner for the signer keys |
| ANDROID-FEED-SIG-1: sign the Android OS feed (BOS and Infantry) | The phone OS/app feed is authenticated only by HTTPS; sign it like the desktop feed (minisign now, hybrid later). | **owner** (signing in CI) |
| CRYPTO-TAG-1: algorithm tags on untagged formats | P6 list per repo, read-tolerant, each with a parse test; Services audit line handled as described in P6. | no |
| CRYPTO-HASH-1: SHA-384 on versioned compared hashes + full-length catalog fingerprint | P5, after CRYPTO-TAG-1. | no |
| INFANTRY-KDF-1: real KDF for INFANTRY_KEYSTORE_KEY | Argon2id with stored salt/params, migration of an existing keystore on first unlock. | no |
| CRYPTO-HYGIENE-1: RNG fail-closed and plaintext secrets | R3, R8 fail closed; R2/R12/R7/E4/S7 secrets into the keystore; R5 constant-time compare. One ticket per repo. | no |

## 5. Changes made by this ticket

- `crates/battalion-app-api/src/catalog.rs`: `FeedPlatform.sig_alg` (`sigAlg` in JSON, optional, not written when
  absent) and `FeedPlatform::sig_alg()` returning `DEFAULT_SIG_ALG` = `minisign-ed25519`. Nothing writes it and the
  verifier does not branch on it yet: it is the seam PQ-SIG-1 dispatches on. Feeds stay byte-identical.
- `crates/battalion-app-api/schemas/feed.schema.json`: the optional `sigAlg` property.
- Test: `crates/battalion-app-api/tests/contract.rs` `feed_sig_alg_defaults_to_minisign_and_is_not_written_when_absent`.

## 6. PQ-SIG-1: dual-signature verification (verify only; nothing signs with ML-DSA yet)

- **Crate:** RustCrypto `ml-dsa` 0.1.2 (FIPS 204 final, pure Rust, Apache-2.0/MIT), `default-features = false` in
  `battalion-host` (no RNG, no pkcs8: verification needs neither). Chosen over aws-lc-rs ML-DSA because the host stays
  on ring (no cmake/NASM build dependency); revisit if PQ-TLS-1 brings aws-lc-rs in anyway.
- **Wire contract** (what PQ-SIG-2's signer must emit):
  - feed platform (app `feed.json` and OS `latest.json`): `sigAlg` = `minisign-ed25519+ml-dsa-65` and `signaturePq` =
    base64 of the encoded ML-DSA-65 signature over the package file's **BLAKE2b-512** (64 bytes, the hash minisign's
    prehashed mode signs), FIPS 204 context string `battalionos-package:1`.
  - key-introduction record `{alg: "ml-dsa-65", key: <base64 encoded verifying key>, version: 1, signature: <.minisig
    text>}`: the catalog entry's `publicKeyPq`, and `publicKeyPq` at the top of the OS `latest.json`. The minisign
    signature by the current Ed25519 key covers exactly
    `battalionos-key-intro:1\nalg:ml-dsa-65\nversion:1\nkey:<key>\nby:<Ed25519 key base64 line>\n`
    (`KeyIntro::message`), so a record cannot be replayed under another publisher.
- **Policy** (`crates/battalion-host/src/armory/sig.rs` `verify_dual`, used by app install/update/switch, folder
  installs and the desktop OS update): Ed25519 always verified. PQ key = the one pinned for that Ed25519 key, else the
  one a valid record introduces. With a PQ key, the package must say the hybrid `sigAlg` and carry a `signaturePq` that
  verifies, else refused (`downgrade refused`). Without one, Ed25519 alone is accepted (today's feeds), and a
  `signaturePq` the device has no key for is ignored. An unknown `sigAlg` is refused. A record not signed by the pinned
  key is refused. A pinned PQ key wins over any later introduction record; only a rotation record (PQ-SIG-1b, below)
  replaces it.
- **Pins:** `<home>/pq-pins.json`, keyed by the Ed25519 key's base64 line, written only after a package verified with both
  signatures. One store for the OS key and every publisher key; never removed by an app removal.
- **Rotation (PQ-SIG-1b):** a lost or compromised ML-DSA key is replaced by a rotation record
  `{alg, key, version, prevAlg, prevKey, signature, signaturePq}` (`KeyRotation`), offered as `publicKeyPqRotations`
  (a list, any order) on the catalog entry and at the top of the OS `latest.json`. Both keys sign exactly
  `battalionos-key-rotate:1\nprev-alg:<alg>\nprev-key:<old key>\nalg:<alg>\nversion:<n>\nkey:<new key>\nby:<Ed25519 key base64 line>\n`
  (`KeyRotation::message`): `signaturePq` is the **pinned (old) ML-DSA key's** signature, FIPS 204 context
  `battalionos-key-rotate:1` (so it can never pass as a package signature, context `battalionos-package:1`), and
  `signature` is the **current Ed25519 key's** minisign signature. A record missing either, or edited after signing, is
  refused. Policy (`check_rotation`, `follow_rotations` in `sig.rs`):
  - The version must be above the pinned version (not necessarily by one). A record at or below it is history or a replay
    and moves nothing; a package signed by its target key is refused.
  - The device follows the chain from its pin (or a freshly introduced v1 key): at each step the one record that replaces
    the current key with a higher version. Two records competing for one step are refused (a fork is never guessed). A
    device that missed several rotations follows them all in one package.
  - The package must verify under the key at the chain's end; the pin moves to it only after that (written once, at the
    end). The retired key verifies nothing any more; Ed25519-only and non-hybrid packages stay refused as downgrades.
  - Pluggable: both keys carry an alg tag and the message a format tag; `scheme` in `sig.rs` is the one place a
    signature scheme is dispatched (Ed25519 and ML-DSA, for package signatures, introductions and rotations), so another
    scheme is one more arm (an unknown scheme is refused).
  - Not a cure for both keys compromised at once. Signer side (making these records) is PQ-SIG-2's, owner-gated.
- **Ed25519 key rotation (SIG-ROT-ED-1):** the publisher's Ed25519 key, pinned per app at install (`current.json`
  `publicKey`), was trusted forever: KEY-MISMATCH-UPDATE-1 refuses an update under any other key (`KeyChanged`). It now
  rotates with the same `KeyRotation` record, `alg` = `prevAlg` = `minisign-ed25519` and both keys as minisign base64
  lines, offered as `publicKeyRotations` (a list, any order) on the catalog entry that lists the app under the new key.
  The signed bytes are `KeyRotation::message` with `by:` = the **old** Ed25519 key line (the two `alg` lines tell it from a
  post-quantum rotation). Policy (`check_ed_rotation`, `ed_chain_end`, `verify_rotated` in `sig.rs`; `key_rotates_to` and
  `KeyPolicy::Rotated` in the armory):
  - Signed by BOTH the old Ed25519 key (`signature`) AND the ML-DSA key the device pins for it (`signaturePq`, context
    `battalionos-key-rotate:1`) when one is pinned. Without a PQ pin, the old Ed25519 key's signature alone is required.
    A record signed by one of two pinned keys, by the new key vouching for itself, edited after signing, or turning the
    key into another family (or an unknown scheme) is refused.
  - Versions: `<home>/ed-pins.json` holds, per Ed25519 key line, the highest version it was reached at (a key with no
    entry is version 1, the install pin). A record must be above it; a replay (a lower or equal version, even of a
    validly signed record after the publisher rotated back) moves nothing. Never lowered or removed.
  - The same `follow_rotations` walks the chain from the pinned key (forks refused, a device that missed several
    rotations follows them all). The update is allowed only when the chain ends at the entry's `publicKey`; anything
    else stays `KeyChanged` (check_update offers nothing, update refuses).
  - The package must verify under the new key (and the carried PQ key) before anything moves; then `current.json`'s key
    is replaced, the new key's version is written to `ed-pins.json`, and the ML-DSA pin of the old key is copied to the
    new key (unless the new key already pins one), so a rotation can never shed the PQ requirement (Ed25519-only under
    the new key is still a downgrade).
  - Not covered: a lost old Ed25519 key (no record can be made: the explicit fingerprint-confirmed source switch remains
    the way), both keys compromised at once. (The OS update key and the list's Update badge: SIG-ROT-OS-1, below.)
  - Rollback (SIG-ROT-OS-1): a rollback to the version before a rotated update keeps `current.json`'s NEW key and its
    `ed-pins.json` version; the pin never moves backward, so the old key cannot sign an update in again (`KeyChanged`).
  - Update badge (SIG-ROT-OS-1): the installed list reads the cached feed of `offer_key` (the pinned key, else the key a
    cached catalog entry's recorded chain leads to from it, `key_rotates_to`), and the sources refresh reads the rotated
    entry's feed, so a rotated publisher's new version shows as Update from the list cache, not as nothing or a key
    mismatch. A stranger's entry, or a record the pinned key did not sign, still offers nothing.
- **OS update key rotation (SIG-ROT-OS-1):** the OS's Ed25519 key (`plugins.updater.pubkey` in `tauri.conf.json`) rotates
  with the same record, offered as `publicKeyRotations` at the top of the OS `latest.json` (next to `publicKeyPqRotations`).
  Policy (`os_download` in `armory/osupdate.rs`, through the same `ed_chain_end` / `follow_rotations` / `verify_rotated`
  and the one `scheme` dispatch):
  - The device's OS key is `<home>/os-key.json` (`{key: <base64 line>}`) once a rotation moved it, else the build's
    configured key. An unreadable pin file refuses the update (never a guess).
  - The installer must verify under the end of the chain from that key (each step signed by the key it replaces and by
    the OS key's pinned ML-DSA key when one is pinned; versions above `ed-pins.json`'s; forks refused; several missed
    rotations followed in one update). A key in the middle of the chain, the old key, or an Ed25519-only installer while
    a PQ key is pinned (carried over to the new key) is refused.
  - `os-key.json` and the new key's version move only after the installer verified, before any app is stopped. Never
    removed: an OS rollback (BOS-P0-2 helper) or an older build whose config still names the old key keeps trusting the
    new key, so the OS key never moves backward.
  - The Android OS feed is untouched (sha256 + the APK signing certificate, ANDROID-FEED-SIG-1).
- **Not covered:** the Android OS feed (sha256 only, ANDROID-FEED-SIG-1), Infantry plugin signatures (PQ-SIG-3), the
  signer side and keys (PQ-SIG-2, owner), including the signer of Ed25519 rotation records.
