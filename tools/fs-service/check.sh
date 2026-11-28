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
py=""
for c in python3 python; do "$c" -I -c pass >/dev/null 2>&1 && { py="$c"; break; }; done  # skips a store stub that only prints
[ -n "$py" ] || { echo "check.sh: python 3 is needed" >&2; exit 2; }
compose() { docker compose -p "$project" -f "$here/compose.yaml" "$@"; }
cleanup() {
  compose down -v --remove-orphans >/dev/null 2>&1 || true
  docker image rm "$image" >/dev/null 2>&1 || true
  rm -rf "$tmp"
}
trap cleanup EXIT

# A free high port: ask the OS for one on loopback, then hand it to Docker.
port="$("$py" -I -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()')"
# The token never reaches the command line or the log: written to a private file, read by the service as a secret.
"$py" -I -c 'import secrets,sys; open(sys.argv[1], "w").write(secrets.token_hex(32))' "$tmp/token"
chmod 600 "$tmp/token"

export FS_SERVICE_PORT="$port" FS_SERVICE_IMAGE="$image" FS_SERVICE_TOKEN_PATH="$tmp/token" FS_SERVICE_LABEL="remote"
compose up -d --build --quiet-pull
volume="$(docker volume ls -q --filter "label=com.docker.compose.project=$project" | head -n 1)"
for _ in $(seq 1 50); do
  "$py" -I -c 'import socket,sys; socket.create_connection(("127.0.0.1", int(sys.argv[1])), 1).close()' "$port" 2>/dev/null && break
  sleep 0.2
done
"$py" -I "$here/spike-test.py" "http://127.0.0.1:$port" "$tmp/token" "volume:$volume"
