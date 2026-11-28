#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# FS-REMOTE-4: a file service for an app page in a plain browser. Builds tools/fs-service into fs-remote-try-fs:dev, runs
# the container fs-remote-try-browser on 127.0.0.1:<free port> (files in the volume fs-remote-try-browser-data) with CORS
# open to the Files (127.0.0.1:5173) and Writer (127.0.0.1:5174) dev servers, and prints the url and token to paste into
# their "Connect to a file service" form (`pnpm dev` in battalionos-files / battalionos-writer).
#   tools/fs-service/try-browser.sh           start (or restart) it and print url + token
#   tools/fs-service/try-browser.sh --stop    remove the container (the volume is kept)
#   tools/fs-service/try-browser.sh --reset   remove the container and its volume
# Touches only names starting fs-remote-try-browser (and the image fs-remote-try-fs:dev). Never binds off loopback.
# FS_TRY_ORIGINS overrides the allowed origins (comma list).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
name="fs-remote-try-browser"
volume="$name-data"
image="fs-remote-try-fs:dev"
state="${FS_TRY_STATE:-$here/secrets}"   # gitignored; holds the token file
origins="${FS_TRY_ORIGINS:-http://127.0.0.1:5173,http://127.0.0.1:5174}"

remove() { docker rm -f "$name" >/dev/null 2>&1 || true; }
case "${1:-}" in
  --stop) remove; echo "Removed $name (volume $volume kept)."; exit 0 ;;
  --reset) remove; docker volume rm "$volume" >/dev/null 2>&1 || true; rm -f "$state/try-browser.token"; echo "Removed $name and $volume."; exit 0 ;;
  "") ;;
  *) echo "usage: $0 [--stop|--reset]" >&2; exit 2 ;;
esac

py=""
for c in python3 python; do "$c" -I -c pass >/dev/null 2>&1 && { py="$c"; break; }; done
[ -n "$py" ] || { echo "try-browser.sh: python 3 is needed" >&2; exit 2; }
docker info >/dev/null 2>&1 || { echo "try-browser.sh: Docker is not running" >&2; exit 2; }

mkdir -p "$state"
tok="$state/try-browser.token"
[ -s "$tok" ] || "$py" -I -c 'import secrets,sys; open(sys.argv[1], "w").write(secrets.token_hex(32))' "$tok"
chmod 600 "$tok" 2>/dev/null || true
port="$("$py" -I -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()')"

echo "Building $image (the first time takes several minutes)..." >&2
docker build -q -t "$image" -f "$here/Dockerfile" "$repo" >/dev/null
remove
# The token goes in as FS_SERVICE_TOKEN from a file on this machine (a bind mount of a single file is not portable to
# Docker Desktop on every shell), never on the command line: --env-file reads it.
envf="$(mktemp)"
trap 'rm -f "$envf"' EXIT
printf 'FS_SERVICE_TOKEN=%s\n' "$(cat "$tok")" >"$envf"
docker run -d --name "$name" --read-only --cap-drop ALL --security-opt no-new-privileges:true \
  -p "127.0.0.1:$port:8080" -v "$volume:/data" --env-file "$envf" \
  -e FS_SERVICE_LABEL=docker -e FS_SERVICE_ORIGINS="$origins" "$image" >/dev/null

for _ in $(seq 1 50); do
  "$py" -I -c 'import socket,sys; socket.create_connection(("127.0.0.1", int(sys.argv[1])), 1).close()' "$port" 2>/dev/null && break
  sleep 0.2
done

cat <<EOF
File service running: container $name, files in the Docker volume $volume.
  url:   http://127.0.0.1:$port
  token: $(cat "$tok")
Paste both into "Connect to a file service" in Files (http://127.0.0.1:5173) or Writer (http://127.0.0.1:5174),
started with \`pnpm dev\`. Allowed origins: $origins
Stop: $0 --stop    Fresh start: $0 --reset
EOF
