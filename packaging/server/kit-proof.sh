#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# SERVER-KIT-1: a server kit sets up an empty server over SSH, with nothing of ours reachable from it (docs/server-install.md).
#
#   packaging/server/kit-proof.sh kit <linux bos-server> <image with ui and apps> <services .bosapp>   a kit, signed with a throwaway key
#   packaging/server/kit-proof.sh up                 the empty server (Debian 12, systemd, sshd, curl: nothing else) and a test CA
#   packaging/server/kit-proof.sh cut <seconds>      end the server's SSH sessions (a lost connection), then go on
#   packaging/server/kit-proof.sh down               remove the containers, the volumes, the network and the image made here
#
# The run itself is crates/battalion-server-setup/examples/kit-proof.rs, on this computer, against 127.0.0.1:$KIT_SSH_PORT.
# The bos-server must be built with the throwaway key's public half in tauri.conf.json (as build-dev-image.sh does).
#
# Environment: QA (default ~/BattalionOS/.qa-build/server-kit-1; $QA/throwaway.key is the signing key), KIT_SSH_PORT (default 18922).
# The server's own internet is open (Docker and caddy come from their makers); it has no route or address to anything of ours.
set -euo pipefail
export MSYS_NO_PATHCONV=1
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
hostpath() { if command -v cygpath >/dev/null 2>&1; then cygpath -m "$1"; else printf '%s' "$1"; fi; }
die() { echo "kit-proof: $*" >&2; exit 1; }
QA=$(hostpath "${QA:-$HOME/BattalionOS/.qa-build/server-kit-1}")
PORT=${KIT_SSH_PORT:-18922}
case "$PORT" in 8787|8788|18980|18990) die "port $PORT is reserved" ;; esac
SRV=kit1-srv CA=kit1-pebble NET=kit1-net IMAGE=kit1-empty-server:test SUBNET=172.31.252.0/24 SRV_IP=172.31.252.10 CA_IP=172.31.252.20 NAME=os.test
KEY="$QA/throwaway.key"

case "${1:-}" in
kit)
  bin=${2:?linux bos-server} from=${3:?image} services=${4:?services .bosapp}
  mkdir -p "$QA/kit" "$QA/apps" "$QA/ui"
  c=$(docker create "$from")
  docker cp "$c:/usr/share/bos/ui/." "$QA/ui"
  docker cp "$c:/usr/share/bos/bundled/." "$QA/apps-from" 2>/dev/null || true
  docker rm "$c" >/dev/null
  cp "$QA"/apps-from/armory-*-linux-x86_64.bosapp "$QA"/apps-from/files-*-linux-x86_64.bosapp "$services" "$QA/apps/"
  # Signed again: these packages carry other keys' signatures, and a kit's apps must have the OS key's (here the throwaway one).
  node --input-type=module -e '
    import fs from "node:fs"; import path from "node:path"; import { pathToFileURL } from "node:url";
    const [lib, key, dir] = process.argv.slice(1);
    const { parseSecretKey, signBytes } = await import(pathToFileURL(lib).href);
    const k = parseSecretKey(fs.readFileSync(key, "utf8"), "");
    for (const f of fs.readdirSync(dir).filter((f) => f.endsWith(".bosapp"))) fs.writeFileSync(path.join(dir, f + ".minisig"), signBytes(k, fs.readFileSync(path.join(dir, f)), f));
  ' "$(hostpath "$here/../../templates/page-app/scripts/minisign.mjs")" "$KEY" "$QA/apps"
  bash "$here/make-bundle.sh" "$QA/kit" --bin "$bin" --ui "$QA/ui" --bundled "$QA/apps" --kit
  kit=$(ls "$QA"/kit/bos-server-*-linux-x86_64.tar.gz | head -n 1)
  node "$(hostpath "$here/feed-entry.mjs")" "$QA/kit/latest.json" "$kit" "$KEY" --kit-json "$QA/kit/kit.json"
  # The same version with a signature of other bytes by the same key: for the refusal on the server.
  node --input-type=module -e '
    import fs from "node:fs"; import { pathToFileURL } from "node:url";
    const [lib, key, from, to] = process.argv.slice(1);
    const { parseSecretKey, signBytes } = await import(pathToFileURL(lib).href);
    const j = JSON.parse(fs.readFileSync(from, "utf8"));
    j.sigs.signature = Buffer.from(signBytes(parseSecretKey(fs.readFileSync(key, "utf8"), ""), Buffer.from("other bytes"), "x")).toString("base64");
    fs.writeFileSync(to, JSON.stringify(j));
  ' "$(hostpath "$here/../../templates/page-app/scripts/minisign.mjs")" "$KEY" "$QA/kit/kit.json" "$QA/kit/other.json"
  ;;
up)
  # Not on a computer that is short of memory: the server may take 2.5 GB.
  if command -v powershell >/dev/null 2>&1; then
    free=$(powershell -NoProfile -Command '[int]((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory/1024)' | tr -d '\r')
    [ "$free" -ge "${KIT_MIN_FREE_MB:-5000}" ] || die "only $free MB of memory is free here, ${KIT_MIN_FREE_MB:-5000} are needed: nothing was started"
  fi
  mkdir -p "$QA/ca" "$QA/image"
  # Throwaway passwords for the two sign-ins, only here.
  [ -s "$QA/pw" ] || node -e 'require("fs").writeFileSync(process.argv[1], require("crypto").randomBytes(12).toString("hex") + "\n")' "$QA/pw"
  cat > "$QA/image/Dockerfile" <<'E'
FROM debian:12
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends systemd systemd-sysv openssh-server sudo curl ca-certificates iptables procps iproute2 \
 && rm -rf /var/lib/apt/lists/* && mkdir -p /run/sshd && useradd -m -s /bin/bash ann && useradd -m -s /bin/bash bob \
 && printf 'ann ALL=(ALL) NOPASSWD: ALL\n' > /etc/sudoers.d/ann && printf 'bob ALL=(ALL) ALL\n' > /etc/sudoers.d/bob \
 && printf 'PermitRootLogin yes\nPasswordAuthentication yes\n' > /etc/ssh/sshd_config.d/test.conf \
 && systemctl enable ssh && systemctl mask systemd-resolved.service systemd-networkd.service getty.target console-getty.service
STOPSIGNAL SIGRTMIN+3
CMD ["/sbin/init"]
E
  docker image inspect $IMAGE >/dev/null 2>&1 || docker build -q -t $IMAGE "$QA/image" >/dev/null
  if [ ! -s "$QA/ca/ca.pem" ]; then
    docker run --rm -v "$QA/ca:/c" --entrypoint sh alpine/openssl -c "cd /c \
      && openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout ca.key -out ca.pem -days 7 -subj '/CN=kit-proof CA' 2>/dev/null \
      && openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout key.pem -out leaf.csr -subj '/CN=pebble' 2>/dev/null \
      && printf 'subjectAltName=IP:$CA_IP\nextendedKeyUsage=serverAuth\n' > ext \
      && openssl x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 7 -extfile ext -out cert.pem 2>/dev/null && chmod 644 *.pem"
  fi
  cat > "$QA/ca/pebble.json" <<E
{"pebble": {"listenAddress": "0.0.0.0:14000", "managementListenAddress": "0.0.0.0:15000", "certificate": "/pebble/cert.pem",
 "privateKey": "/pebble/key.pem", "httpPort": 80, "tlsPort": 443, "ocspResponderURL": "", "externalAccountBindingRequired": false}}
E
  docker network inspect $NET >/dev/null 2>&1 || docker network create --subnet $SUBNET $NET >/dev/null
  # Docker keeps its layers in both volumes: an overlay cannot lie on the overlay this "server" is made of.
  docker container inspect $SRV >/dev/null 2>&1 || docker run -d --name $SRV --hostname kit1-srv --privileged --cgroupns=private --memory 2500m --cpus 2 \
    --tmpfs /run --tmpfs /run/lock -v kit1-docker:/var/lib/docker -v kit1-containerd:/var/lib/containerd --network $NET --ip $SRV_IP --add-host "$NAME:$SRV_IP" --add-host "www.test:$SRV_IP" -p "127.0.0.1:$PORT:22" $IMAGE >/dev/null
  docker container inspect $CA >/dev/null 2>&1 || docker run -d --name $CA --network $NET --ip $CA_IP --add-host "$NAME:$SRV_IP" --add-host "www.test:$SRV_IP" -e PEBBLE_VA_NOSLEEP=1 \
    -v "$QA/ca:/pebble:ro" --memory 256m ghcr.io/letsencrypt/pebble:latest -config /pebble/pebble.json >/dev/null
  for _ in $(seq 1 30); do docker exec $SRV systemctl is-active --quiet ssh && break; sleep 1; done
  # Passwords by stdin, never in an argument.
  for u in root ann bob; do { printf '%s:' "$u"; head -n 1 "$QA/pw"; }; done | docker exec -i $SRV chpasswd
  echo "up: ssh 127.0.0.1:$PORT; docker there: $(docker exec $SRV sh -c 'command -v docker || echo none'); /opt/bos: $(docker exec $SRV sh -c 'ls -d /opt/bos 2>/dev/null || echo none')"
  echo "fingerprint: $(docker exec $SRV ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub | cut -d' ' -f2)"
  ;;
cut)
  sleep "${2:-10}"
  # The sessions end; the listener stays.
  docker exec $SRV sh -c "pkill -f 'sshd: (root|ann)' || true"
  echo "cut the SSH sessions"
  ;;
down)
  docker rm -f -v $SRV $CA >/dev/null 2>&1 || true
  docker volume rm kit1-docker >/dev/null 2>&1 || true
  docker volume rm kit1-containerd >/dev/null 2>&1 || true
  docker network rm $NET >/dev/null 2>&1 || true
  docker image rm $IMAGE >/dev/null 2>&1 || true
  echo "removed $SRV, $CA, kit1-docker, kit1-containerd, $NET, $IMAGE"
  ;;
*) sed -n '3,9p' "$0" | sed 's/^# \{0,1\}//'; exit 2 ;;
esac
