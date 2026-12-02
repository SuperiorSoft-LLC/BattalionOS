#!/usr/bin/env bash
# CM-C2: regenerates tests/fixtures with real `cosign sign --key` against a throwaway local registry:2.
# Usage: COSIGN=/path/to/cosign gen-fixtures.sh   (throwaway keys; private keys are deleted, never committed)
set -euo pipefail
COSIGN=${COSIGN:-cosign}
HERE=$(cd "$(dirname "$0")" && pwd); FX=$HERE/fixtures; mkdir -p "$FX"
NAME=bos-test-c2-$RANDOM$RANDOM; PORT=$((20000 + RANDOM % 10000)); T=$(mktemp -d)
trap 'docker rm -f "$NAME" >/dev/null 2>&1 || true; rm -rf "$T"' EXIT
docker run -d --name "$NAME" -p 127.0.0.1:$PORT:5000 registry:2 >/dev/null
for i in $(seq 30); do curl -sf "http://127.0.0.1:$PORT/v2/" >/dev/null && break; sleep 1; done
export COSIGN_PASSWORD=""
(cd "$T" && "$COSIGN" generate-key-pair >/dev/null && mv cosign.pub good.pub && mv cosign.key good.key \
  && "$COSIGN" generate-key-pair >/dev/null && mv cosign.pub other.pub)
docker pull -q hello-world >/dev/null
REF=127.0.0.1:$PORT/c2/hello
docker tag hello-world "$REF:1"; docker push -q "$REF:1" >/dev/null
DIGEST=$(curl -sI -H 'Accept: application/vnd.docker.distribution.manifest.v2+json, application/vnd.oci.image.manifest.v1+json' \
  "http://127.0.0.1:$PORT/v2/c2/hello/manifests/1" | tr -d '\r' | awk -F': ' 'tolower($1)=="docker-content-digest"{print $2}')
"$COSIGN" sign --yes --allow-insecure-registry --use-signing-config=false --new-bundle-format=false --tlog-upload=false --key "$(cygpath -w "$T/good.key" 2>/dev/null || echo "$T/good.key")" "$REF@$DIGEST" 2>&1 | tail -3
TAG=${DIGEST/:/-}.sig
curl -sf -H 'Accept: application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json' \
  "http://127.0.0.1:$PORT/v2/c2/hello/manifests/$TAG" -o "$FX/sig-manifest.json"
PD=$(grep -o '"digest": *"sha256:[0-9a-f]*"' "$FX/sig-manifest.json" | tail -1 | grep -o 'sha256:[0-9a-f]*')
curl -sf "http://127.0.0.1:$PORT/v2/c2/hello/blobs/$PD" -o "$FX/payload.json"
cp "$T/good.pub" "$FX/good.pub"; cp "$T/other.pub" "$FX/other.pub"; echo -n "$DIGEST" > "$FX/image-digest.txt"
echo "digest $DIGEST payload $PD"
