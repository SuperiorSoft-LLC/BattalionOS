#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# CM-B4: start or stop a simulated server (TEST ONLY) on Docker Desktop.
#   test-server.sh start "<ssh-ed25519 AAAA... comment>"   -> prints "<name> <port>" (sshd on 127.0.0.1:<port>)
#   test-server.sh stop <name>                             -> removes that container and its docker volume
#   test-server.sh stop-all                                -> removes every bos-test-srv-* container and volume
# It touches only objects named bos-test-srv-* (and the image bos-test-srv:b4). Never a real server, never a prune.
set -euo pipefail
export MSYS_NO_PATHCONV=1
IMAGE=bos-test-srv:b4
DIR="$(cd "$(dirname "$0")" && pwd)"
case "${1:-}" in
  start)
    KEY="${2:?the device SSH public line}"
    docker image inspect "$IMAGE" >/dev/null 2>&1 || docker build -q -t "$IMAGE" "$DIR" >/dev/null
    NAME="bos-test-srv-$(od -An -N4 -tx1 /dev/urandom | tr -d ' \n')"
    docker run -d --name "$NAME" --privileged -p 127.0.0.1::22 -v "$NAME-docker:/var/lib/docker" \
      -e BOS_AUTHORIZED_KEY="$KEY" "$IMAGE" >/dev/null
    for _ in $(seq 1 120); do docker logs "$NAME" 2>&1 | grep -q "dockerd ready" && break; sleep 0.5; done
    PORT="$(docker port "$NAME" 22/tcp | head -n1 | sed 's/.*://')"
    echo "$NAME $PORT"
    ;;
  stop)
    N="${2:?name}"; case "$N" in bos-test-srv-*) ;; *) echo "refused: not a bos-test-srv-* name"; exit 2;; esac
    docker rm -f "$N" >/dev/null 2>&1 || true
    docker volume rm "$N-docker" >/dev/null 2>&1 || true
    ;;
  stop-all)
    for c in $(docker ps -a --filter name=bos-test-srv- --format '{{.Names}}'); do
      case "$c" in bos-test-srv-*) docker rm -f "$c" >/dev/null ;; esac
    done
    for v in $(docker volume ls -q --filter name=bos-test-srv-); do
      case "$v" in bos-test-srv-*) docker volume rm "$v" >/dev/null ;; esac
    done
    ;;
  *) echo "usage: $0 start <key> | stop <name> | stop-all"; exit 2 ;;
esac
