#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# FS-REMOTE-1: build the fs-service image, run it on 127.0.0.1 on a free high port with a throw-away token, run
# spike-test.py against it, then remove ONLY what this run made: the compose project fs-remote-check-<id> (its container,
# network and volume) and the image fs-remote-check-<id>:dev. Needs Docker (Linux CI or a dev box); exits 0 only when every
# check passed. Never binds off loopback.
#   tools/fs-service/check.sh
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
id="${FS_CHECK_ID:-$$}"
project="fs-remote-check-$id"
image="fs-remote-check-$id:dev"
tmp="$(mktemp -d)"
. "$here/lib.sh"
fs_python check.sh
compose() { docker compose -p "$project" -f "$here/compose.yaml" "$@"; }
cleanup() {
  compose down -v --remove-orphans >/dev/null 2>&1 || true
  docker image rm "$image" >/dev/null 2>&1 || true
  rm -rf "$tmp"
}
trap cleanup EXIT

# A free high port: ask the OS for one on loopback, then hand it to Docker.
port="$(fs_free_port)"
# The token never reaches the command line or the log: written to a private file, read by the service as a secret.
fs_make_token "$tmp/token"
chmod 600 "$tmp/token"

export FS_SERVICE_PORT="$port" FS_SERVICE_IMAGE="$image" FS_SERVICE_TOKEN_PATH="$tmp/token" FS_SERVICE_LABEL="remote"
compose up -d --build --quiet-pull
volume="$(docker volume ls -q --filter "label=com.docker.compose.project=$project" | head -n 1)"
fs_wait_port "$port" check.sh
"$py" -I "$here/spike-test.py" "http://127.0.0.1:$port" "$tmp/token" "volume:$volume"
