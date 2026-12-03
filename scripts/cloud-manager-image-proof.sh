#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# CM-B2 proof: build the bos-cloud-manager image locally and check it on Docker's Linux engine (Docker Desktop's VM),
# in the production run shape (host networking; the manager binds 127.0.0.1:18995 itself, no port is published):
#   docker run -d --name battalion-cloud-manager --network host -v battalion-manager-state:/state \
#     -v /var/run/docker.sock:/var/run/docker.sock -v /etc/battalion/manager.json:/config/manager.json:ro \
#     <image> serve --config /config/manager.json
# On Docker Desktop "the host" is its Linux VM: host networking there is the VM's own network namespace, the same
# shape as a server's. No dind needed.
# Touches only objects named bos-test-b2-* (plus busybox:1.36 for inspection, removed if this script pulled it) and
# removes them on exit (the image too, unless KEEP_IMAGE=1). Run with Git Bash, not WSL 1.
#
#   scripts/cloud-manager-image-proof.sh            # build + check + clean up
#   SKIP_BUILD=1 KEEP_IMAGE=1 scripts/...           # reuse an image already built under the same tag
#
# Prints one PASS/FAIL line per check; exits with the number of failed checks.
set -u
command -v docker >/dev/null || { echo "FAIL docker CLI not found (run with Git Bash, not WSL 1)"; exit 1; }
export MSYS_NO_PATHCONV=1 # Git Bash: keep /paths in docker arguments as they are
cd "$(dirname "$0")/.."

P=bos-test-b2
IMAGE="${IMAGE:-$P-cloud-manager:local}"
PORT=18995                                # the production port (the image's health check probes it)
KEY="RWQBAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4fICEiIyQlJico" # a well-formed minisign public key, not a real device's
TOKEN="b2-proof-token-$RANDOM$RANDOM"
BB=busybox:1.36
FAILS=0

pass() { echo "PASS $*"; }
failc() { echo "FAIL $*"; FAILS=$((FAILS + 1)); }
# Names, not ids, filtered by the prefix: nothing outside bos-test-b2-* is ever removed.
ours() { if [ "$1" = volume ]; then docker volume ls --format '{{.Name}}'; else docker container ls -a --format '{{.Names}}'; fi 2>/dev/null | grep "^$P-"; }
HAD_BB=$(docker image inspect $BB >/dev/null 2>&1 && echo 1)
cleanup() {
  for c in $(ours container); do docker rm -f "$c" >/dev/null 2>&1; done
  for v in $(ours volume); do docker volume rm "$v" >/dev/null 2>&1; done
  [ "${KEEP_IMAGE:-0}" = 1 ] || docker rmi -f "$IMAGE" >/dev/null 2>&1
  [ -n "$HAD_BB" ] || docker rmi $BB >/dev/null 2>&1
  echo "cleanup: $(ours container | wc -l) containers, $(ours volume | wc -l) volumes named $P-* left"
}
trap cleanup EXIT

if [ "${SKIP_BUILD:-0}" != 1 ]; then
  echo "##infantry progress building $IMAGE"
  docker build --progress=plain --build-arg CARGO_JOBS="${CARGO_BUILD_JOBS:-1}" -f crates/bos-cloud-manager/Dockerfile -t "$IMAGE" . || { echo "FAIL build"; exit 1; }
fi
echo "image: $IMAGE $(docker image inspect -f '{{.Size}}' "$IMAGE" | awk '{printf "%.1f MB", $1/1048576}')"
docker pull -q $BB >/dev/null

SOCK=(-v /var/run/docker.sock:/var/run/docker.sock)
wait_hello() { for _ in $(seq 1 50); do docker exec "$1" /bos-cloud-manager hello >/dev/null 2>&1 && return 0; sleep 0.2; done; return 1; }
host_listeners() { docker run --rm --network host --name $P-netstat-$RANDOM $BB sh -c "netstat -ltn | grep ':$1 '" 2>&1; }
BUSY=$(host_listeners $PORT)
[ -z "$BUSY" ] || { echo "FAIL port $PORT is already in use on the engine host: $BUSY"; exit 1; }
field() { sed -n "s/.*\"$1\":\"\([^\"]*\)\".*/\1/p"; }

# The config file as cloud-init writes it (mode 0600 on the host). The manager's own helper writes it into a volume
# (mode 0400), which stands in for /etc/battalion/manager.json.
CONFIG="{\"schema\":1,\"adminKey\":\"$KEY\",\"adminName\":\"B2 File PC\",\"apiUrl\":\"https://api.example.com\",\"serverId\":\"srv-b2\",\"bootstrapToken\":\"$TOKEN\",\"future\":1}"
echo "$CONFIG" | docker run -i --rm --name $P-cfg -v $P-config:/config "$IMAGE" helper write-secret --dir /config --name manager.json \
  && pass "config written with the image's own helper (write-secret)" || failc "config write"

# 1. The production run shape: host network, no -p.
docker run -d --name $P-mgr --network host "${SOCK[@]}" -v $P-state:/state -v $P-config:/config:ro   "$IMAGE" serve --config /config/manager.json >/dev/null || { echo "FAIL start"; exit 1; }
wait_hello $P-mgr
HELLO=$(docker run --rm --network host --name $P-hostprobe "$IMAGE" hello --addr 127.0.0.1:$PORT 2>&1)
echo "$HELLO" | grep -q '"pairing":"paired"' && pass "(1) answers on the engine host's 127.0.0.1:$PORT, paired from the config's adminKey: $HELLO" || failc "(1) hello on host loopback: $HELLO"

GW=$(docker network inspect bridge -f '{{range .IPAM.Config}}{{.Gateway}}{{end}}')
HOSTIP=$(docker run --rm --network host --name $P-ip $BB sh -c "ip -4 -o addr show eth0 | awk '{print \$4}' | cut -d/ -f1" 2>/dev/null | tr -d '\r')
for a in $GW $HOSTIP; do
  OUT=$(docker run --rm --name $P-probe-$RANDOM "$IMAGE" hello --addr "$a:$PORT" --timeout-ms 1500 2>&1)     && failc "(2) a default-bridge container reached $a:$PORT: $OUT" || pass "(2) a default-bridge container cannot reach the engine host at $a:$PORT ($OUT)"
done
LISTEN=$(host_listeners $PORT)
echo "$LISTEN" | grep -q "127.0.0.1:$PORT" && ! echo "$LISTEN" | grep -qvE "127\.0\.0\.1:$PORT"   && pass "the engine host's only listener on $PORT is 127.0.0.1: $(echo $LISTEN)" || failc "engine host listeners: $LISTEN"
[ -z "$(docker port $P-mgr)" ] && pass "no published ports" || failc "published: $(docker port $P-mgr)"

LOGS=$(docker logs $P-mgr 2>&1)
echo "$LOGS" | grep -q "admin device .*(B2 File PC) pinned" && pass "log: $(echo "$LOGS" | grep pinned)" || failc "pin log: $LOGS"
echo "$LOGS" | grep -q "Docker is not reachable" && failc "Docker socket not reachable from the container" || pass "Docker socket reached over the unix socket"
LEAK=$( (docker logs $P-mgr 2>&1; docker inspect $P-mgr; docker run --rm --name $P-grep -v $P-state:/s:ro $BB sh -c 'cat /s/* 2>/dev/null') | grep -c "$TOKEN")
[ "$LEAK" = 0 ] && pass "bootstrap token absent from logs, argv/env (inspect) and /state" || failc "bootstrap token found $LEAK times"
DH=$(docker run --rm --name $P-cat -v $P-state:/s:ro $BB cat /s/manager.json | tr -d ' \n\r')
echo "$DH" | grep -q '"dialHome":{"apiUrl":"https://api.example.com","serverId":"srv-b2"}' && pass "apiUrl/serverId kept in manager.json settings.dialHome" || failc "dialHome: $DH"

OUT=$(docker run --rm --name $P-second -v $P-state:/state "$IMAGE" serve 2>&1); RC=$?
[ $RC -eq 3 ] && pass "a second manager on the same /state volume exits 3" || failc "second manager (exit $RC): $OUT"

ID1=$(echo "$HELLO" | field instanceId)
docker restart $P-mgr >/dev/null; wait_hello $P-mgr
ID2=$(docker exec $P-mgr /bos-cloud-manager hello 2>&1 | field instanceId)
docker logs $P-mgr 2>&1 | grep -c "pinned" | grep -q 2 && PIN2=ok || PIN2=no
[ -n "$ID1" ] && [ "$ID1" = "$ID2" ] && [ $PIN2 = ok ] && pass "instanceId kept across a restart ($ID1); the pin is idempotent" || failc "restart: $ID1 -> $ID2, pin $PIN2"
for _ in $(seq 1 30); do H=$(docker inspect -f '{{.State.Health.Status}}' $P-mgr); [ "$H" = healthy ] && break; sleep 1; done
[ "$H" = healthy ] && pass "image HEALTHCHECK (hello) reports healthy" || failc "health: $H"

# 2. A flag overrides the file.
docker run -d --name $P-flag -v $P-state-flag:/state -v $P-config:/config:ro "$IMAGE" serve --no-docker --config /config/manager.json --admin-name "B2 Flag PC" >/dev/null
wait_hello $P-flag
docker logs $P-flag 2>&1 | grep -q "(B2 Flag PC) pinned" && pass "--admin-name overrides the file's adminName" || failc "flag override: $(docker logs $P-flag 2>&1)"

# 3. A config readable by group/others is refused (it may hold the token).
docker run --rm --name $P-loose -v $P-config-loose:/c $BB sh -c "echo '$CONFIG' > /c/manager.json && chmod 644 /c/manager.json"
OUT=$(docker run --rm --name $P-loose2 -v $P-state-loose:/state -v $P-config-loose:/config:ro "$IMAGE" serve --no-docker --config /config/manager.json 2>&1); RC=$?
[ $RC -ne 0 ] && echo "$OUT" | grep -q "must be 0600" && pass "a 0644 config is refused (exit $RC)" || failc "loose config (exit $RC): $OUT"

# 4. Manual install: no config, no key -> a pairing code in the log; recover makes a new one.
docker run -d --name $P-code -v $P-state-code:/state "$IMAGE" serve --no-docker >/dev/null
wait_hello $P-code
docker logs $P-code 2>&1 | grep -qE "pairing code .*: [0-9A-Z]{4}-[0-9A-Z]{4}-[0-9A-Z]{4}-[0-9A-Z]{4}" && pass "unpaired start prints a pairing code once" || failc "pair code: $(docker logs $P-code 2>&1)"
docker exec $P-code /bos-cloud-manager recover --new-pair-code 2>&1 | grep -q "device set cleared; pairing code" && pass "recover --new-pair-code from the host shell" || failc "recover"

# 5. A non-loopback listen address is refused, before any socket opens.
for a in 0.0.0.0:18996 "[::]:18996"; do
  OUT=$(docker run --rm --name $P-wide-$RANDOM -v $P-state-wide:/state "$IMAGE" serve --no-docker --listen "$a" 2>&1); RC=$?
  [ $RC -ne 0 ] && echo "$OUT" | grep -q "not a loopback address" && pass "--listen $a refused (exit $RC)" || failc "--listen $a (exit $RC): $OUT"
done

# 6. Helper modes from the same image.
OUT=$(docker run --rm --name $P-helper -v $P-state:/data:ro -v $P-backups:/backups "$IMAGE" helper snapshot --out /backups/t1 --volume state=/data --meta '{"version":"test"}' 2>&1)
echo "$OUT" | grep -q '"state.tar.zst"' && pass "helper snapshot: $OUT" || failc "helper snapshot: $OUT"
OUT=$(docker run --rm --name $P-restore -v $P-backups:/backups -v $P-restored:/restored "$IMAGE" helper restore --from /backups/t1 --volume state=/restored 2>&1) \
  && pass "helper restore into a fresh volume" || failc "helper restore: $OUT"

echo "checks failed: $FAILS"
exit $FAILS
