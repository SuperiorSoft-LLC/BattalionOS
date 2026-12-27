#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# SERVER-KIT-1, the last step: from "Add a server" to a site that answers, on the empty server of kit-proof.sh (run its `kit` and `up`
# first). The site's catalog and images are on the desktop's side only and go over the pairing (battalionos-services, SERVER-CATALOG-1).
#
#   kit-site-proof.sh sources   a throwaway registry and signed catalog that the server has no route to
#   kit-site-proof.sh apart     closes the one way the server still has to it, and checks that there is none
#   kit-site-proof.sh add       "Add a server" (os_server_setup) from a new desktop home
#   kit-site-proof.sh desk      BattalionOS with Services goes on with that home and its pairing; "Set up for sites"
#   kit-site-proof.sh site      New site with its own https name, and what a visitor gets
#   kit-site-proof.sh gap, finish, offline   SETUP-GAP-1, between `desk` (with HALF=1) and `site` (with SETUP_DONE=1): a site is refused while
#                               the setup is unfinished; the setup goes on; an edge that takes the server's address offline is undone
#   kit-site-proof.sh down      what this script made
#
# Environment: QA as kit-proof.sh; SERVICES: a battalionos-services checkout with c8694f3 (c7d052b and `--domain` in its harness); SVC_QA: the QA folder its
# `scripts/split-site-proof.sh build|app` wrote; SIGN: its catalog-sign. The desktop's programs ($QA/desk-test, $QA/bos-server-desk) are
# built from a scratch copy that trusts the test authority; the kit's server program is not.
set -euo pipefail
export MSYS_NO_PATHCONV=1
hp() { if command -v cygpath >/dev/null 2>&1; then cygpath -m "$1"; else printf '%s' "$1"; fi; }
die() { echo "kit-site-proof: $*" >&2; exit 1; }
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
KIT_QA=$(hp "${QA:-$HOME/BattalionOS/.qa-build/server-kit-1}")
SERVICES=${SERVICES:?a battalionos-services checkout}
QA=$(hp "${SVC_QA:-$KIT_QA/svc}") SIGN=$(hp "${SIGN:?catalog-sign}")
REPO=$(hp "$HOME/BattalionOS Files/Dev/local-repo")
COSIGN=${COSIGN:-$REPO/tools/cosign-v3.1.6-cosign-windows-amd64.exe} SRC=${LOCAL_CATALOG:-$REPO/test-catalog/local}
NET=kit1-net INNER=kit1-inner REG=18971 DP=18932 PUB=pub.send.test NAME=os.test SITE=www.test SRV_IP=172.31.252.10 CA_IP=172.31.252.20
NODE=node:22-bookworm-slim
mkdir -p "$QA"/{run,keys,img,catalog/manifests,web/catalog/manifests}
# push, manifest, hosting and catalog: the signed sources, as in the proof of SERVER-CATALOG-1.
eval "$(sed -n '/^push() {/,/^server() {/p' "$SERVICES/scripts/send-services-proof.sh" | sed '$d')"

call() { # <desk|srv> <cmd> [args]: as the owner of that computer; srv by its own https name, from the desktop's side
  local at=http://127.0.0.1:$DP pw=/k/svc/run/desk.pw net=container:kit1-site-desk
  [ "$1" = srv ] && at=https://$NAME pw=/k/svc/run/srv.pw
  docker run --rm --network $net -v "$KIT_QA:/k:ro" -v "$(hp "$here"):/h:ro" -e NODE_EXTRA_CA_CERTS=/k/pebble-root.pem $NODE node /h/devloop-call.mjs "$at" "$pw" "$2" "${3:-{\}}"
}
field() { node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>process.stdout.write(String(JSON.parse(s)[process.argv[1]]??"")))' "$1"; }
secret() { node -e 'const f=require("fs");if(!f.existsSync(process.argv[1]))f.writeFileSync(process.argv[1],require("crypto").randomBytes(18).toString("base64url"))' "$1"; }
sites_setup() { # the sheet's own steps, all or (`half`) broken off after the permission
  docker run --rm --network container:kit1-site-desk -v "$KIT_QA:/k:ro" -v "$(hp "$here"):/h:ro" $NODE node /h/kit-sites-setup.mjs /k/svc/run/sites-setup.mjs http://127.0.0.1:$DP /k/svc/run/desk.pw "$(peer)" kit1-srv https://$NAME "$@"
}
own() { # the server's own https address, from another computer
  echo "the server's own address: $(docker run --rm --network $NET --add-host $NAME:$SRV_IP -v "$KIT_QA/pebble-root.pem:/ca.pem:ro" curlimages/curl:latest -s -m 15 --cacert /ca.pem -o /dev/null -w 'HTTP %{http_code}, certificate check %{ssl_verify_result}' https://$NAME/ || true)"
  docker exec kit1-srv docker ps -a --format '  {{.Names}} {{.Status}}'
}
peer() { docker run --rm -v kit1-home:/kh:ro debian:bookworm-slim cat /kh/d/peer-id; }

case "${1:-}" in
sources)
  docker network inspect $INNER >/dev/null 2>&1 || docker network create $INNER >/dev/null
  docker run -d --name kit1-reg --network $INNER -p 127.0.0.1:$REG:5000 --memory 256m registry:2 >/dev/null; sleep 2
  [ -f "$QA/keys/cosign.pub" ] || (cd "$QA/keys" && COSIGN_PASSWORD="" "$COSIGN" generate-key-pair >/dev/null 2>&1)
  [ -f "$QA/keys/send.pub" ] || "$SIGN" new-key "$QA/keys" send >/dev/null
  cp "$QA/lib/bos-website" "$QA/img/"; cd "$SERVICES"
  for f in starbase-0.3.0-dev.2 postgres-17.2.0 caddy-2.9.1; do
    cp "$SRC/manifests/$f.json" "$QA/catalog/manifests/$f.json"
    push "$(node -p 'JSON.parse(require("fs").readFileSync(process.argv[1],"utf8")).image.digest' "$QA/catalog/manifests/$f.json")" "${f%%-*}" 1
    manifest "$f.json" "${f%%-*}"
  done
  push "$(docker image inspect 127.0.0.1:18980/bos/backup:0.1.0 --format '{{.Id}}')" backup 1; echo "$dig" > "$QA/run/backup.digest"
  hosting 0.3.0 "LABEL v=1"; catalog 0.3.0
  echo "in the catalog: $(node -p 'JSON.parse(require("fs").readFileSync(process.argv[1],"utf8")).services.map(s=>s.id).join(", ")' "$QA/catalog/catalog.json")" ;;
apart) # after `up` and `sources`: the bridges of this Docker reach each other by address, so the server's own firewall closes that
  net=$(docker network inspect -f '{{(index .IPAM.Config 0).Subnet}}' $INNER) ip=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' kit1-reg)
  for chain in OUTPUT FORWARD; do docker exec kit1-srv sh -c "iptables -C $chain -d $net -j REJECT 2>/dev/null || iptables -I $chain -d $net -j REJECT"; done
  for at in kit1-reg:5000 127.0.0.1:$REG $ip:5000; do
    docker exec kit1-srv curl -s -m 5 -o /dev/null "http://$at/v2/" && die "the server reaches the registry at $at"
  done
  echo "the server reaches the registry by no name and no address" ;;
add)
  # The authority's root is new on each start of Pebble.
  docker run --rm --network $NET curlimages/curl:latest -sk https://$CA_IP:15000/roots/0 > "$KIT_QA/pebble-root.pem"
  docker volume create kit1-home >/dev/null
  docker run --rm --name kit1-desk --network $NET --add-host $NAME:$SRV_IP --memory 1g -v "$KIT_QA:/qa" -v kit1-home:/kh -e KIT_HOME=/kh/d -e KIT_PROOF=/qa -e BOS_TEST_EXTRA_ROOT=/qa/pebble-root.pem \
    debian:bookworm-slim /qa/desk-test --ignored --nocapture a_real_server 2>&1 | grep -v '^$' ;;
desk)
  secret "$QA/run/desk.pw"; secret "$QA/run/ks.pw"
  docker exec kit1-srv cat /etc/bos/owner-password > "$QA/run/srv.pw"
  docker run -d --name kit1-site-desk --hostname desk-1 -u 0 --memory 1g --network $NET --add-host $NAME:$SRV_IP -v kit1-home:/kh -v "$KIT_QA:/qa:ro" -v "$QA/lib:/opt/split:ro" -v "$QA/catalog:/catalog:ro" \
    -e BATTALION_HOME=/kh/d/os -e BOS_TEST_EXTRA_ROOT=/qa/pebble-root.pem -e BOS_OWNER_PASSWORD_FILE=/qa/svc/run/desk.pw --entrypoint /usr/bin/tini setup1-bos-server:dev -- \
    sh -c "mkdir -p /work; /opt/split/split-site-proof relay 127.0.0.1:$REG kit1-reg:5000 & exec /qa/bos-server-desk --listen 127.0.0.1:$DP --web-root /usr/share/bos/ui --first-run" >/dev/null
  docker network connect $INNER kit1-site-desk
  for _ in $(seq 1 60); do docker run --rm --network container:kit1-site-desk curlimages/curl:latest -fsS -m 2 http://127.0.0.1:$DP/v1/health >/dev/null 2>&1 && break; sleep 1; done
  call desk os_keystore_unlock '{"passphrase":"correct horse battery"}' >/dev/null; call desk os_keystore_settings '{"lockAfterMs":86400000}' >/dev/null
  root=$(call desk os_fs_info | field root); app=$(basename "$QA"/out/services-*-linux-x86_64.bosapp)
  docker exec kit1-site-desk mkdir -p "$root/kit"; for f in "$app" "$app.minisig" public.key; do docker cp "$QA/out/$f" "kit1-site-desk:$root/kit/$f" >/dev/null; done
  out=$(call desk os_install_from_folder "{\"path\":\"kit/$app\",\"file\":true}")
  printf '%s' "$out" | grep -q '"confirm"' && out=$(call desk os_install_from_folder "{\"path\":\"kit/$app\",\"file\":true,\"allowUnsigned\":true,\"replaceCatalog\":true}")
  echo "Services here: $(printf '%s' "$out" | head -c 120)"; call desk os_start_app '{"id":"services"}' | head -c 120; echo
  echo "the pairing: $(call desk os_peer_list | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{for(const p of JSON.parse(s).peers)console.log(p.name,p.url,p.status)})')"
  echo "== Set up for sites"
  # What the sheet asks for on the server's own desktop, opened from here: its keystore.
  call srv os_keystore_create "{\"passphrase\":\"$(cat "$QA/run/ks.pw")\"}" | head -c 120; echo
  (cd "$here/../../crates/battalion-desktop/ui" && node "$(ls -d node_modules/.pnpm/esbuild@*/node_modules/esbuild | head -1)/bin/esbuild" src/sitesSetup.ts --bundle --format=esm --log-level=error --outfile="$QA/run/sites-setup.mjs")
  sites_setup ${HALF:+half} ;;
finish) sites_setup ;;
gap|offline|site)
  token=$(docker exec kit1-site-desk sh -c 'find /kh -path "*run/services/token" 2>/dev/null | head -1'); [ -n "$token" ] || die "Services does not run on the desktop"
  base="--home /work/h --token-file $token --peer $(peer) --catalog file:///catalog/catalog.json"
  for c in $(docker exec kit1-site-desk sh -c 'grep -h " 0A " /proc/net/tcp | while read a b r; do echo $((0x${b##*:})); done' | sort -u); do
    timeout 40 docker exec kit1-site-desk /opt/split/split-site-proof caps $base --os-url "http://127.0.0.1:$c" >/dev/null 2>&1 && { caps=$c; break; }
  done
  [ -n "${caps:-}" ] || die "the desktop's capability port was not found"
  h() { docker exec kit1-site-desk /opt/split/split-site-proof "$@" $base --os-url "http://127.0.0.1:$caps"; }
  [ "$1" = gap ] && h sent-setup # the desktop's part, once
  new() { h sent-new --domain $SITE --ip-there $SRV_IP --acme https://$CA_IP:14000/dir --acme-root /qa/ca/ca.pem; }
  if [ "$1" != site ]; then
    # gap: the setup is not finished. offline: it is, but the edge gets no certificate (the authority does not answer).
    [ "$1" = gap ] && why=setup-unfinished || { why=os-address-offline; docker pause kit1-pebble >/dev/null; }
    own; out=$(new 2>&1) && { [ "$1" = gap ] || docker unpause kit1-pebble >/dev/null; die "a site was made: $out"; }
    [ "$1" = gap ] || docker unpause kit1-pebble >/dev/null
    printf '%s\n' "$out" | tail -3 | cut -c1-500; own
    printf '%s' "$out" | grep -q "$why" || die "not refused with $why"
    exit 0
  fi
  [ -n "${SETUP_DONE:-}" ] || h sent-setup
  new
  # QA is this script's own by now: the kit's folder is passed on.
  QA=$KIT_QA SVC_QA=$QA bash "$0" visit ;;
visit)
  see() { docker run --rm --network $NET --add-host $SITE:$SRV_IP --add-host $NAME:$SRV_IP -v "$KIT_QA/pebble-root.pem:/ca.pem:ro" curlimages/curl:latest -s -m 15 --cacert /ca.pem "$@"; }
  [ -f "$KIT_QA/pebble-root.pem" ] || die "no $KIT_QA/pebble-root.pem: the visitor could check no certificate"
  began=$(date +%s); until see -f -o /dev/null https://$SITE/; do [ $(($(date +%s) - began)) -lt 60 ] || die "no valid https at https://$SITE/ in 60 s"; sleep 1; done
  echo "valid https $(($(date +%s) - began)) s after the first try"
  echo "a visitor: https://$SITE/ $(see -o /dev/null -w 'HTTP %{http_code}, %{size_download} bytes, certificate check %{ssl_verify_result}' https://$SITE/)"
  echo "its title: $(see https://$SITE/ | grep -o '<title>[^<]*' | head -1)"
  echo "its content: $(see "https://$SITE/api/v1/c/site?limit=1" | head -c 200)"
  echo "the server itself: https://$NAME/ $(see -o /dev/null -w 'HTTP %{http_code}, certificate check %{ssl_verify_result}' https://$NAME/)"
  docker exec kit1-srv docker ps --format '  {{.Names}} {{.Status}}' ;;
down)
  for c in kit1-site-desk kit1-desk kit1-reg; do docker rm -f -v $c >/dev/null 2>&1 && echo "removed $c" || true; done
  docker volume rm kit1-home >/dev/null 2>&1 && echo "removed kit1-home" || true; docker network rm $INNER >/dev/null 2>&1 && echo "removed $INNER" || true
  for i in $(docker images --format '{{.Repository}}:{{.Tag}}' | grep -E "^(127.0.0.1:$REG/|send-website:)" | grep -v '<none>' || true); do docker rmi "$i" >/dev/null 2>&1 && echo "untagged $i" || true; done ;;
*) sed -n '3,14p' "$0" | sed 's/^# \{0,1\}//'; exit 2 ;;
esac
