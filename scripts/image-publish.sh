#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# CM-C1L: build (or load, or mirror) one linux/amd64 image, push it to the LOCAL registry, sign it with the LOCAL test
# cosign key, print its digest and pin it in a service.json. See docs/image-pipeline.md.
#
#   scripts/image-publish.sh --repo bos/cloud-manager --tag 0.1.0 --dockerfile crates/bos-cloud-manager/Dockerfile
#   scripts/image-publish.sh --repo bos/starbase --tag 1.0.0 --tar starbase.tar --smoke-http 3000:/healthz --manifest m.json
#   scripts/image-publish.sh --repo bos/mirror/postgres --tag 17.2.0 --from postgres:17.2-alpine --manifest m.json
#   scripts/image-publish.sh registry     start (or reuse) the local registry and print its address
#   scripts/image-publish.sh keys         make (or reuse) the local test keys and print where they are
#   scripts/image-publish.sh verify <127.0.0.1:PORT/repo@sha256:...>   battalion-cosign verify against the test key
#
# Options:
#   --dockerfile F [--context DIR] [--build-arg K=V]...   build from a Dockerfile (context: the repository root)
#   --tar FILE                                           docker load a saved image (it must hold exactly one image)
#   --from REF                                           pull REF for linux/amd64 and re-publish it (a mirror, design C3)
#   --repo NAME --tag TAG                                where it goes in the registry
#   --smoke-http PORT:PATH                               run the image first and require HTTP 200 on PATH
#   --smoke-env K=V, --smoke-network NET                 environment / docker network for that smoke run
#   --manifest service.json                              pin image.ref/digest/platforms and signature.cosign.key in it
#   --target local|ghcr                                  local (the default). ghcr refuses to run unless --i-mean-ghcr
#                                                        and --owner-key <the owner's cosign key> are both given.
# Environment (all optional):
#   BOS_REGISTRY_PORT   the local registry's loopback port (default 18980)
#   BOS_LOCAL_REPO      the local repo folder (default ~/BattalionOS Files/Dev/local-repo, the folder of
#                       scripts/local-os-repo.ps1): test keys in test-keys/local-pipeline, cosign in tools, the catalog in
#                       test-catalog/local. Never the OS's own data folder (BOS-LOCALREPO-1).
#   BOS_MIN_FREE_GB     refuse to build, load or pull when the disk holding Docker's data has less free (default 10)
#   COSIGN              a cosign binary; else cosign on PATH; else v3.1.6 is downloaded to <local repo>/tools and
#                       checked against the sha256 pinned below
#
# Docker objects: the registry container bos-local-registry and its volume bos-local-registry-data STAY (they are the
# local registry). Smoke-test containers are named bos-c1l-smoke-* and removed on exit. Nothing else is touched.
# The last line printed is `DIGEST <registry>/<repo>@sha256:<hex>`.
set -euo pipefail
export MSYS_NO_PATHCONV=1 # Git Bash: keep /paths in docker arguments as they are
cd "$(dirname "$0")/.."
ROOT=$(pwd)

PORT=${BOS_REGISTRY_PORT:-18980}
REG_NAME=bos-local-registry
REG_VOLUME=bos-local-registry-data
REG_IMAGE=registry:2
COSIGN_VERSION=v3.1.6
# sha256 of the release assets of sigstore/cosign v3.1.6 (from its cosign_checksums.txt, pinned here on purpose).
cosign_sha() {
  case "$1" in
    cosign-windows-amd64.exe) echo 0a5abb35f16b18266d6f3991cb69f8933c4449c1eafb475ae57bde554b273ddf ;;
    cosign-linux-amd64) echo 318a99ade4156a0c4113aa983b46c0a0830fa7896a096c63121ee47b610a94c6 ;;
    cosign-linux-arm64) echo bbb2ebc765f483cf9fac42da8763dddc2b55b350ee12ea0c44a520a6d6d52334 ;;
    cosign-darwin-arm64) echo 0ce6045c42e9f21427b3a8b70d54b130ca35cdd88a38358cc303fc6fec7366ba ;;
  esac
}

die() { echo "image-publish: $*" >&2; exit 1; }
step() { echo "##infantry progress $*"; }
winpath() { if command -v cygpath >/dev/null 2>&1; then cygpath -w "$1"; else echo "$1"; fi; }

case "$PORT" in 18990|8787|8788|8797|8798|9222|18995) die "port $PORT is reserved (owner daemon, UI, MCP, browser, cloud manager)";; esac
[[ "$PORT" =~ ^[0-9]{2,5}$ ]] || die "BOS_REGISTRY_PORT must be a port number"

# BOS-LOCALREPO-1: the test keys, tools and catalog live in the local repo, never in the OS's data folder (BATTALION_HOME /
# %LOCALAPPDATA%\SuperiorSoft\BattalionOS is the installed OS's state).
bos_home() {
  if [ -n "${BOS_LOCAL_REPO:-}" ]; then echo "$BOS_LOCAL_REPO"
  elif [ -n "${USERPROFILE:-}" ]; then echo "$(cygpath -u "$USERPROFILE" 2>/dev/null || echo "$USERPROFILE")/BattalionOS Files/Dev/local-repo"
  else echo "$HOME/BattalionOS Files/Dev/local-repo"; fi
}
HOME_BOS=$(bos_home)
KEY_DIR=${BOS_TEST_KEY_DIR:-$HOME_BOS/test-keys/local-pipeline}
case "$KEY_DIR" in *battalionos-signing*|*.infantry-keys*) die "$KEY_DIR is a real key folder: the local pipeline only uses test keys";; esac

# ---- the local registry ----
ensure_registry() {
  local state
  if docker container inspect "$REG_NAME" >/dev/null 2>&1; then
    state=$(docker container inspect -f '{{.State.Running}}' "$REG_NAME")
  else
    state=missing
  fi
  if [ "$state" = missing ]; then
    step "starting $REG_NAME on 127.0.0.1:$PORT"
    docker run -d --name "$REG_NAME" --restart unless-stopped -p "127.0.0.1:$PORT:5000" \
      -v "$REG_VOLUME:/var/lib/registry" --label org.battalionos.role=local-registry "$REG_IMAGE" >/dev/null
  else
    local bound
    bound=$(docker container inspect -f '{{range $p, $b := .HostConfig.PortBindings}}{{range $b}}{{.HostPort}}{{end}}{{end}}' "$REG_NAME")
    [ "$bound" = "$PORT" ] || die "$REG_NAME already exists on port $bound, not $PORT (set BOS_REGISTRY_PORT=$bound)"
    [ "$state" = true ] || docker start "$REG_NAME" >/dev/null
  fi
  local i
  for i in $(seq 30); do curl -sf "http://127.0.0.1:$PORT/v2/" >/dev/null && return 0; sleep 1; done
  die "the registry did not answer on http://127.0.0.1:$PORT/v2/"
}

# ---- cosign and the test keys ----
ensure_cosign() {
  if [ -n "${COSIGN:-}" ]; then return; fi
  if command -v cosign >/dev/null 2>&1; then COSIGN=cosign; return; fi
  local asset
  case "$(uname -s)-$(uname -m)" in
    MINGW*|MSYS*|CYGWIN*) asset=cosign-windows-amd64.exe ;;
    Linux-x86_64) asset=cosign-linux-amd64 ;;
    Linux-aarch64) asset=cosign-linux-arm64 ;;
    Darwin-arm64) asset=cosign-darwin-arm64 ;;
    *) die "no pinned cosign for $(uname -s)-$(uname -m): set COSIGN" ;;
  esac
  COSIGN="$HOME_BOS/tools/cosign-$COSIGN_VERSION-$asset"
  if [ ! -x "$COSIGN" ]; then
    step "downloading cosign $COSIGN_VERSION"
    mkdir -p "$HOME_BOS/tools"
    curl -fsSL -o "$(winpath "$COSIGN.part")" "https://github.com/sigstore/cosign/releases/download/$COSIGN_VERSION/$asset"
    local got; got=$(sha256sum < "$COSIGN.part" | cut -d' ' -f1)
    [ "$got" = "$(cosign_sha "$asset")" ] || { rm -f "$COSIGN.part"; die "cosign download sha256 $got does not match the pinned one"; }
    mv "$COSIGN.part" "$COSIGN"; chmod +x "$COSIGN"
  fi
}

ensure_keys() {
  mkdir -p "$KEY_DIR"
  if [ ! -f "$KEY_DIR/cosign.key" ]; then
    ensure_cosign
    step "making the local TEST cosign key in $KEY_DIR"
    # A test key with an empty password: it signs local images only and is never a release key.
    (cd "$KEY_DIR" && COSIGN_PASSWORD="" "$COSIGN" generate-key-pair >/dev/null)
  fi
  if [ ! -f "$KEY_DIR/catalog-test.key" ]; then
    step "making the local TEST catalog key in $KEY_DIR"
    cargo run -q -j 2 -p battalion-services --bin catalog-sign -- new-key "$(winpath "$KEY_DIR")" catalog-test >/dev/null
  fi
}

cosign_verify_tool() { cargo run -q -j 2 -p battalion-cosign --bin battalion-cosign -- "$@"; }

# ---- subcommands ----
case "${1:-}" in
  registry) ensure_registry; echo "REGISTRY 127.0.0.1:$PORT (container $REG_NAME, volume $REG_VOLUME)"; exit 0 ;;
  keys) ensure_keys; echo "KEYS $KEY_DIR (cosign.pub, catalog-test.pub; the .key files are test keys)"; exit 0 ;;
  verify) [ -n "${2:-}" ] || die "usage: image-publish.sh verify <127.0.0.1:PORT/repo@sha256:...>"
          cosign_verify_tool verify "$2" --key "$(winpath "$KEY_DIR/cosign.pub")"; exit $? ;;
esac

DOCKERFILE= CONTEXT=. TAR= FROM= REPO= TAG= SMOKE= MANIFEST= TARGET=local MEAN_GHCR= OWNER_KEY=
BUILD_ARGS=() SMOKE_OPTS=()
while [ $# -gt 0 ]; do
  case "$1" in
    --dockerfile) DOCKERFILE=$2; shift 2 ;;
    --context) CONTEXT=$2; shift 2 ;;
    --build-arg) BUILD_ARGS+=(--build-arg "$2"); shift 2 ;;
    --tar) TAR=$2; shift 2 ;;
    --from) FROM=$2; shift 2 ;;
    --repo) REPO=$2; shift 2 ;;
    --tag) TAG=$2; shift 2 ;;
    --smoke-http) SMOKE=$2; shift 2 ;;
    --smoke-env) SMOKE_OPTS+=(-e "$2"); shift 2 ;;
    --smoke-network) SMOKE_OPTS+=(--network "$2"); shift 2 ;;
    --manifest) MANIFEST=$2; shift 2 ;;
    --target) TARGET=$2; shift 2 ;;
    --i-mean-ghcr) MEAN_GHCR=1; shift ;;
    --owner-key) OWNER_KEY=$2; shift 2 ;;
    *) die "unknown argument $1 (see the header of $0)" ;;
  esac
done
[ -n "$REPO" ] && [ -n "$TAG" ] || die "--repo and --tag are required"
n=0; for s in "$DOCKERFILE" "$TAR" "$FROM"; do [ -n "$s" ] && n=$((n + 1)); done
[ "$n" -eq 1 ] || die "give exactly one of --dockerfile, --tar, --from"

if [ "$TARGET" = ghcr ]; then
  # Phase C publishing. Kept behind two explicit switches; the local pipeline never runs it.
  [ -n "$MEAN_GHCR" ] || die "--target ghcr needs --i-mean-ghcr: it publishes to ghcr.io"
  [ -n "$OWNER_KEY" ] && [ -f "$OWNER_KEY" ] || die "--target ghcr needs --owner-key <path to the owner's cosign key>"
  case "$OWNER_KEY" in "$KEY_DIR"/*) die "the owner key cannot be the local test key";; esac
  REGISTRY=ghcr.io/superiorsoft-llc
  SIGN_KEY=$OWNER_KEY
  SIGN_PUB=${OWNER_KEY%.key}.pub
  INSECURE=()
else
  [ "$TARGET" = local ] || die "--target is local or ghcr"
  ensure_registry
  ensure_keys
  REGISTRY=127.0.0.1:$PORT
  SIGN_KEY=$KEY_DIR/cosign.key
  SIGN_PUB=$KEY_DIR/cosign.pub
  INSECURE=(--allow-insecure-registry)
fi
ensure_cosign
REF="$REGISTRY/$REPO"
SMOKE_NAME=bos-c1l-smoke-$$
trap 'docker rm -f "$SMOKE_NAME" >/dev/null 2>&1 || true' EXIT

# ---- 0. disk guard: image builds and pulls are what fill a small disk fastest ----
MIN_FREE_GB=${BOS_MIN_FREE_GB:-10}
free_gb() { df -Pk "${DOCKER_DATA_DIR:-${LOCALAPPDATA:-$HOME}}" 2>/dev/null | awk 'NR==2{print int($4/1048576)}'; }
FREE=$(free_gb)
[ -n "$FREE" ] || die "cannot read the free disk space (set DOCKER_DATA_DIR to the folder that holds Docker's data)"
[ "$FREE" -ge "$MIN_FREE_GB" ] || die "only ${FREE} GB free, under BOS_MIN_FREE_GB=${MIN_FREE_GB}: not building"
echo "disk: ${FREE} GB free (minimum ${MIN_FREE_GB})"

# ---- 1. the image ----
if [ -n "$DOCKERFILE" ]; then
  step "building $REF:$TAG (linux/amd64) from $DOCKERFILE"
  # No provenance/SBOM attestations: they would turn the push into an index; one plain amd64 manifest is signed.
  docker build --platform linux/amd64 --provenance=false --sbom=false "${BUILD_ARGS[@]}" -f "$DOCKERFILE" -t "$REF:$TAG" "$CONTEXT"
elif [ -n "$TAR" ]; then
  step "loading $TAR"
  out=$(docker load -i "$(winpath "$TAR")")
  echo "$out"
  src=$(echo "$out" | sed -n 's/^Loaded image: //p' | tail -1)
  [ -z "$src" ] && src=$(echo "$out" | sed -n 's/^Loaded image ID: //p' | tail -1)
  [ -n "$src" ] || die "docker load named no image"
  [ "$(docker image inspect -f '{{.Architecture}}' "$src")" = amd64 ] || die "$TAR is not an amd64 image"
  docker tag "$src" "$REF:$TAG"
else
  step "mirroring $FROM (linux/amd64)"
  docker pull --platform linux/amd64 -q "$FROM" >/dev/null
  docker tag "$FROM" "$REF:$TAG"
fi

# ---- 1b. smoke test ----
if [ -n "$SMOKE" ]; then
  cport=${SMOKE%%:*}; path=${SMOKE#*:}
  step "smoke test: GET $path on container port $cport"
  docker run -d --name "$SMOKE_NAME" --platform linux/amd64 "${SMOKE_OPTS[@]}" -p "127.0.0.1::$cport" "$REF:$TAG" >/dev/null
  hport=$(docker port "$SMOKE_NAME" "$cport/tcp" | head -1 | sed 's/.*://')
  ok=
  for i in $(seq 30); do
    code=$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$hport$path" || true)
    [ "$code" = 200 ] && { ok=1; break; }
    sleep 1
  done
  [ -n "$ok" ] || { docker logs --tail 20 "$SMOKE_NAME" >&2 || true; die "smoke test failed: $path answered ${code:-nothing}"; }
  echo "smoke test PASS: $path -> 200"
  docker rm -f "$SMOKE_NAME" >/dev/null
fi

# ---- 2. push ----
step "pushing $REF:$TAG"
push_out=$(docker push --platform linux/amd64 "$REF:$TAG" 2>&1) || { echo "$push_out" >&2; die "push failed"; }
echo "$push_out" | tail -2
if [ "$TARGET" = local ]; then
  # The registry is the truth: the digest it serves for the tag (a single amd64 manifest, never an index).
  hdrs=$(curl -sfI -H 'Accept: application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json' \
    "http://127.0.0.1:$PORT/v2/$REPO/manifests/$TAG" | tr -d '\r')
  DIGEST=$(echo "$hdrs" | awk -F': ' 'tolower($1)=="docker-content-digest"{print $2}')
  ctype=$(echo "$hdrs" | awk -F': ' 'tolower($1)=="content-type"{print $2}')
  case "$ctype" in *index*|*manifest.list*) die "the registry holds an index for $REPO:$TAG, not one amd64 manifest";; esac
else
  DIGEST=$(echo "$push_out" | grep -o 'digest: sha256:[0-9a-f]\{64\}' | tail -1 | cut -d' ' -f2)
fi
[[ "$DIGEST" =~ ^sha256:[0-9a-f]{64}$ ]] || die "no digest for $REF:$TAG"

# ---- 3. sign (key-based; the classic .sig tag that battalion-cosign verifies; no transparency log) ----
step "signing $REF@$DIGEST"
COSIGN_PASSWORD=${COSIGN_PASSWORD:-} "$COSIGN" sign --yes "${INSECURE[@]}" --use-signing-config=false --new-bundle-format=false \
  --tlog-upload=false --key "$(winpath "$SIGN_KEY")" "$REF@$DIGEST" 2>&1 | grep -v -i 'password' | tail -3
if [ "$TARGET" = local ]; then
  cosign_verify_tool verify "$REF@$DIGEST" --key "$(winpath "$SIGN_PUB")"
fi

# ---- 5. pin it in the manifest ----
if [ -n "$MANIFEST" ]; then
  step "pinning $MANIFEST"
  cargo run -q -j 2 -p battalion-services --bin catalog-sign -- set-image "$(winpath "$MANIFEST")" --ref "$REF" --digest "$DIGEST" \
    --platform linux/amd64 --cosign-pub "$(winpath "$SIGN_PUB")"
fi

# ---- 4. the digest ----
echo "DIGEST $REF@$DIGEST"
