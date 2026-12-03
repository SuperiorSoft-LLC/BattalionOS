#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# CM-C1L: publish the five images to the local registry (scripts/image-publish.sh), then write and sign the LOCAL test
# catalog with their real digests. See docs/image-pipeline.md.
#
#   scripts/local-catalog.sh                     everything (the cloud-manager build is the slow step)
#   SKIP_CLOUD_MANAGER=1 scripts/local-catalog.sh
#
# Environment: STARBASE_TAR (default: the C6c image under BattalionOS Files: health.exec + web block), OUT (default
# <local repo>/test-catalog/local), plus what image-publish.sh reads (BOS_REGISTRY_PORT, BOS_LOCAL_REPO, COSIGN).
# Output: OUT/catalog.json(.minisig), OUT/manifests/*.json(.minisig), OUT/images.txt (every ref@digest, one per line:
# postgres, caddy, starbase, backup (CM-BKP-1: the bos-backup helper, signed like the rest), cloud-manager).
# Docker objects made here and removed on exit: bos-c1l-smoke-pg, bos-c1l-smoke-net (plus image-publish's own).
set -euo pipefail
export MSYS_NO_PATHCONV=1
cd "$(dirname "$0")/.."
PUB=scripts/image-publish.sh
winpath() { if command -v cygpath >/dev/null 2>&1; then cygpath -w "$1"; else echo "$1"; fi; }
step() { echo "##infantry progress $*"; }
sign() { cargo run -q -j 2 -p battalion-services --bin catalog-sign -- "$@"; }

eval "$(bash $PUB keys | sed -n 's/^KEYS \(.*\) (.*/KEY_DIR="\1"/p')"
REGISTRY=$(bash $PUB registry | sed -n 's/^REGISTRY \([^ ]*\).*/\1/p')
HOME_BOS=$(dirname "$(dirname "$KEY_DIR")")
OUT=${OUT:-$HOME_BOS/test-catalog/local}
STARBASE_TAR=${STARBASE_TAR:-$HOME/BattalionOS Files/Dev/proposals/cloud-manager/starbase-c6c.tar}

mkdir -p "$OUT/manifests"
cp fixtures/local-catalog/catalog.json "$OUT/catalog.json"
cp crates/battalion-services/fixtures/catalog/manifests/postgres-17.2.0.json crates/battalion-services/fixtures/catalog/manifests/caddy-2.9.1.json "$OUT/manifests/"
cp fixtures/local-catalog/starbase-0.1.0.json "$OUT/manifests/"
: > "$OUT/images.txt"
LOG=$(mktemp)
# Runs image-publish.sh with its output shown, and sets D to the ref@digest it printed last.
publish() { bash $PUB "$@" | tee "$LOG"; D=$(tail -1 "$LOG" | sed -n 's/^DIGEST //p'); [ -n "$D" ] || { echo "no digest" >&2; exit 1; }; }

trap 'rm -f "$LOG"; docker rm -f bos-c1l-smoke-pg >/dev/null 2>&1 || true; docker network rm bos-c1l-smoke-net >/dev/null 2>&1 || true' EXIT

step "1/5 postgres mirror"
publish --repo bos/mirror/postgres --tag 17.2.0 --from postgres:17.2-alpine --manifest "$OUT/manifests/postgres-17.2.0.json"
echo "postgres $D" >> "$OUT/images.txt"

step "2/5 caddy mirror"
publish --repo bos/mirror/caddy --tag 2.9.1 --from caddy:2.9.1-alpine --manifest "$OUT/manifests/caddy-2.9.1.json"
echo "caddy $D" >> "$OUT/images.txt"

step "3/5 starbase (smoke test /healthz against the postgres mirror)"
docker network create bos-c1l-smoke-net >/dev/null
docker run -d --name bos-c1l-smoke-pg --network bos-c1l-smoke-net -e POSTGRES_PASSWORD=smoke -e POSTGRES_USER=starbase \
  -e POSTGRES_DB=starbase "$(sed -n 's/^postgres //p' "$OUT/images.txt")" >/dev/null
for i in $(seq 60); do docker exec bos-c1l-smoke-pg pg_isready -U starbase -d starbase >/dev/null 2>&1 && break; sleep 1; done
publish --repo bos/starbase --tag 0.1.0 --tar "$STARBASE_TAR" --smoke-http 3000:/healthz --smoke-network bos-c1l-smoke-net \
  --smoke-env "DATABASE_URL=postgres://starbase:smoke@bos-c1l-smoke-pg:5432/starbase" --manifest "$OUT/manifests/starbase-0.1.0.json"
echo "starbase $D" >> "$OUT/images.txt"

# CM-BKP-1: the backup helper (std-only Rust, a quick build). Both engines take its digest and this cosign key as
# backupImage / backupCosignKey.
VER=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
step "4/5 bos-backup helper (cargo build in docker, -j 2)"
publish --repo bos/backup --tag "$VER" --dockerfile crates/bos-backup/Dockerfile --build-arg CARGO_JOBS=2
echo "backup $D" >> "$OUT/images.txt"

if [ "${SKIP_CLOUD_MANAGER:-0}" != 1 ]; then
  step "5/5 bos-cloud-manager (cargo build in docker, -j 2)"
  publish --repo bos/cloud-manager --tag "$VER" --dockerfile crates/bos-cloud-manager/Dockerfile --build-arg CARGO_JOBS=2
  echo "cloud-manager $D" >> "$OUT/images.txt"
fi

step "signing the catalog"
for m in "$OUT"/manifests/*.json; do sign sign-manifest "$(winpath "$m")" --key "$(winpath "$KEY_DIR/catalog-test.key")"; done
sign set-publisher "$(winpath "$OUT/catalog.json")" --pub "$(winpath "$KEY_DIR/catalog-test.pub")" --name "BattalionOS local test key"
sign sign "$(winpath "$OUT/catalog.json")" --key "$(winpath "$KEY_DIR/catalog-test.key")"

step "verifying"
FAILS=0
check() { if "$@"; then :; else FAILS=$((FAILS + 1)); fi; }
check sign verify "$(winpath "$OUT/catalog.json")" --pub "$(winpath "$KEY_DIR/catalog-test.pub")"
for m in "$OUT"/manifests/*.json; do check sign verify-manifest "$(winpath "$m")" --pub "$(winpath "$KEY_DIR/catalog-test.pub")"; done
while read -r name ref; do check bash $PUB verify "$ref"; done < "$OUT/images.txt"
echo "CATALOG $(winpath "$OUT/catalog.json") (registry $REGISTRY, $FAILS failed checks)"
cat "$OUT/images.txt"
exit "$FAILS"
