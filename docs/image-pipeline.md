# The local image pipeline (CM-C1L)

Build, push and sign the Cloud Manager's images **on this PC**, and write a **signed local catalog** that points at
them. Publishing to ghcr.io comes later (phase C) and needs the owner's real key; nothing here uses it.

## The pieces

| Piece | What it is | Stays? |
|---|---|---|
| `bos-local-registry` | A `registry:2` container on **`127.0.0.1:18980`** (loopback only; set `BOS_REGISTRY_PORT` to move it; ports 18990, 18995, 8787, 8788, 8797, 8798 and 9222 are refused). `--restart unless-stopped`. | Yes |
| `bos-local-registry-data` | Its named volume: pushed images survive a restart or a re-create of the container. | Yes |
| `<local repo>/test-keys/local-pipeline/` | The **test** keys: `cosign.key`/`cosign.pub` (cosign, empty password) and `catalog-test.key`/`catalog-test.pub` (minisign; signs the manifests and the catalog). Made on first use. Never a release key; the scripts refuse `battalionos-signing` and `.infantry-keys`. | Yes |
| `<local repo>/tools/cosign-v3.1.6-*` | cosign, downloaded on first use and checked against the sha256 pinned in `scripts/image-publish.sh` (or set `COSIGN`). | Yes |
| `<local repo>/test-catalog/local/` | The signed local catalog (below). Re-written on each run. | Yes |

`<local repo>` is `BOS_LOCAL_REPO`, else `%USERPROFILE%\BattalionOS Files\Dev\local-repo` (the folder of
`scripts/local-os-repo.ps1`, BOS-LOCALREPO-1): the test pipeline never writes into the OS's own data folder.
`<BattalionOS dir>` (the OS's data folder, used below for its trust list) is `BATTALION_HOME`, else
`%LOCALAPPDATA%\SuperiorSoft\BattalionOS`.

To remove all of it: `docker rm -f bos-local-registry`, `docker volume rm bos-local-registry-data`, then delete the
three folders above.

## One image: `scripts/image-publish.sh` (or `.ps1`)

```text
scripts/image-publish.sh --repo bos/cloud-manager --tag 0.1.0 --dockerfile crates/bos-cloud-manager/Dockerfile --build-arg CARGO_JOBS=2
scripts/image-publish.sh --repo bos/starbase --tag 0.1.0 --tar starbase.tar --smoke-http 3000:/healthz --manifest service.json
scripts/image-publish.sh --repo bos/mirror/caddy --tag 2.9.1 --from caddy:2.9.1-alpine --manifest service.json
scripts/image-publish.sh registry | keys | verify 127.0.0.1:18980/<repo>@sha256:<hex>
```

In order: build (or `docker load`, or pull a mirror) for **linux/amd64** with no attestations, so the registry holds one
plain manifest; an optional smoke run that must answer HTTP 200; push; sign with `cosign sign --key` (the classic
`sha256-<hex>.sig` tag, no transparency log); verify with **`battalion-cosign`** (this repo's verifier, the code the
engine runs); pin `image.ref`, `image.digest`, `image.platforms` and `signature.cosign.key` in the given `service.json`
(`catalog-sign set-image`, which refuses a result that is not a valid manifest). The last line is
`DIGEST <registry>/<repo>@sha256:<hex>`.

**Disk guard.** Before it builds, loads or pulls, the script checks the free space on the disk that holds Docker's data
and refuses under `BOS_MIN_FREE_GB` (default 10; `DOCKER_DATA_DIR` names another folder to measure). Builds and pulls
are what fill a small disk fastest.

`--target ghcr` exists for later and refuses to run without both `--i-mean-ghcr` and `--owner-key <the owner's cosign
key>`; it is not part of this pipeline and has not been run.

## The catalog: `scripts/local-catalog.sh` (or `.ps1`)

Publishes the five images, then writes and signs the catalog:

| Image | Source | Repository |
|---|---|---|
| postgres | mirror of `postgres:17.2-alpine` (design C3) | `127.0.0.1:18980/bos/mirror/postgres:17.2.0` |
| caddy | mirror of `caddy:2.9.1-alpine` (design C3) | `127.0.0.1:18980/bos/mirror/caddy:2.9.1` |
| starbase | `docker load` of the C6 proof image (`STARBASE_TAR`), smoke-tested on `/healthz` against the postgres mirror first | `127.0.0.1:18980/bos/starbase:0.1.0` |
| bos-backup | built from `crates/bos-backup/Dockerfile` (`-j 2`): the backup helper, busybox + the PostgreSQL 17 client + `/bos-backup` (CM-BKP-1) | `127.0.0.1:18980/bos/backup:<workspace version>` |
| bos-cloud-manager | built from `crates/bos-cloud-manager/Dockerfile` (`-j 2`) | `127.0.0.1:18980/bos/cloud-manager:<workspace version>` |

The catalog lists the three **services** (starbase, postgres, caddy). bos-cloud-manager is the engine itself, not a
service the Services app installs, so it is signed and listed in `images.txt` but has no catalog entry. So is bos-backup:
an engine sets it as `backupImage` with `backupCosignKey` (This PC: `os.json` `services`; a server: signed
`settings.set`), and an update of a service with data is refused `no-snapshot` until it is set.

Output in `<local repo>/test-catalog/local/`: `catalog.json` + `catalog.json.minisig`, `manifests/*.json` +
`.minisig` (starbase's manifest is `fixtures/local-catalog/starbase-0.1.0.json`, copied from WebServices rust-port b2d3f26
`docker/starbase/manifest.json`, with C6c's (rust-port 5e79cb9, `starbase-c6c.tar`) `health.exec`
`["/starbase-server","healthcheck"]` and `web` block on port `http`; postgres and caddy start from
`crates/battalion-services/fixtures/catalog/manifests/`), and `images.txt` (every `ref@digest`). It ends by checking
the catalog signature, each manifest signature and each image signature, prints one line per failure and exits with
the number of failures.

`SKIP_CLOUD_MANAGER=1` skips the slow build.

## Adding the local catalog in the Services app

1. Run `scripts/local-catalog.ps1` (or `.sh`). It prints `CATALOG <path to catalog.json>`.
2. Services app, **Catalog** tab, **Add catalog…**, and give it the `file:` address of that file, for example
   `file:///C:/Users/<you>/BattalionOS%20Files/Dev/local-repo/test-catalog/local/catalog.json`. The desktop keeps it
   in `os.json` (`services.sources`); only `file:` sources are read in this version.
3. The catalog shows StarbaseCMS, PostgreSQL and Caddy. Each `service.json` is checked against its entry's `publicKey`
   (the test catalog key) before it is listed; each is pinned to its local digest and carries the test cosign key, so an
   install pulls `127.0.0.1:18980/...@sha256:...` and checks the image signature with `battalion-cosign`.
4. **Catalog trust.** The catalog also names its signer (`signer`: "BattalionOS local test key"). Where the catalog
   signature is checked against the trust list (`CatalogStore`, design 7.5; the desktop's probe/trust commands are a
   later slice), this key is not trusted by default: the trust prompt shows its fingerprint. Compare it with
   `scripts/catalog-sign verify <catalog.json> --pub <catalog-test.pub>` (prints the key id) and trust it; the key goes
   into `<BattalionOS dir>/trust/catalog-keys.json`. Remove that entry to undo it.

Loopback registries are allowed over plain http by Docker Desktop, so the pulls need no daemon setting. The catalog only
works on this PC: the image addresses are its loopback.

## The whole prototype, end to end: `scripts/cm-e2e.ps1` (CM-E2E-1)

One command re-runs the Cloud Manager scenario on a **simulated server** (`bos-test-e2e-srv`, the `scripts/test-server`
image) and on This PC, through the desktop's own Services calls (`crates/battalion-desktop/tests/cm_e2e.rs`): add server
(TOFU pin, checks, the manager from this pipeline's signed image), the local catalog (probe, trust key 72B6A8F666FC55DD,
add), `settings.set` (`domain`, `edgeTls internal`, `backupImage` + `backupCosignKey`), StarbaseCMS + PostgreSQL behind
Caddy (`/healthz` through Caddy), update and rollback (CM-BKP-1, step 5: C6c -> C6f, `starbase-c6f.tar` with the forward-only
migration V3 `collection_write_only`, manifest `stateSchema: 2`; the update takes a `pg_dump` snapshot first and the
rollback restores it: a row written before the update is there after the rollback, a row written after it is gone, and
the schema history is back at C6c's level with no V3 table), `manager.update` by takeover, remove everything and the server; then one service on This PC.
It publishes its own test tags (`*-bos-test-e2e*`), works on a sandboxed copy of the catalog in `%TEMP%os-test-e2e-run`,
prints a PASS/FAIL table and removes what it made by name (`-Keep` leaves it, `-CleanOnly` removes it). The sim reaches this
PC's registry through a pull-through `registry:2` on its own loopback `127.0.0.1:18980`, so the catalog's addresses hold
there unchanged. Set `CARGO_TARGET_DIR` outside the checkout: the manager's Docker build sends the repository root.
