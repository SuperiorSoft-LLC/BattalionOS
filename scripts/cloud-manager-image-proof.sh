#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# CM-B2 proof: build the bos-cloud-manager image locally and check it on Docker's Linux engine (Docker Desktop's VM).
# Touches only objects named bos-test-b2-* and removes them on exit (the image too, unless KEEP_IMAGE=1).
#
#   scripts/cloud-manager-image-proof.sh            # build + check + clean up
#   SKIP_BUILD=1 KEEP_IMAGE=1 scripts/...           # reuse an image already built under the same tag
#
# Prints one PASS/FAIL line per check; exits non-zero when any check fails.
set -u
command -v docker >/dev/null || { echo "FAIL docker CLI not found (run with Git Bash, not WSL 1)"; exit 1; }
export MSYS_NO_PATHCONV=1 # Git Bash: keep /paths in docker arguments as they are
cd "$(dirname "$0")/.."

P=bos-test-b2
IMAGE="${IMAGE:-$P-cloud-manager:local}"
PORT=18995
HOSTPORT="${HOSTPORT:-$((20000 + RANDOM % 9000))}" # never 18990/8787/8788/8797/8798/9222
FAILS=0

pass() { echo "PASS $*"; }
failc() { echo "FAIL $*"; FAILS=$((FAILS + 1)); }
# Names, not ids, and checked against the prefix twice: nothing outside bos-test-b2-* is ever removed.
ours() { if [ "$1" = volume ]; then docker volume ls --format '{{.Name}}'; else docker container ls -a --format '{{.Names}}'; fi 2>/dev/null | grep "^$P-"; }
cleanup() {
  for c in $(ours container); do docker rm -f "$c" >/dev/null 2>&1; done
  for v in $(ours volume); do docker volume rm "$v" >/dev/null 2>&1; done
  [ "${KEEP_IMAGE:-0}" = 1 ] || docker rmi -f "$IMAGE" >/dev/null 2>&1
  echo "cleanup: $(ours container | wc -l) containers, $(ours volume | wc -l) volumes named $P-* left"
}
trap cleanup EXIT

if [ "${SKIP_BUILD:-0}" != 1 ]; then
  echo "##infantry progress building $IMAGE"
  docker build --progress=plain -f crates/bos-cloud-manager/Dockerfile -t "$IMAGE" . || { echo "FAIL build"; exit 1; }
fi
echo "image: $IMAGE $(docker image inspect -f '{{.Size}}' "$IMAGE" | awk '{printf "%.1f MB", $1/1048576}')"

run() { docker run "$@"; }
SOCK=(-v /var/run/docker.sock:/var/run/docker.sock)

# 1. Bridge network: serve on the container's loopback, state in a named volume.
run -d --name $P-bridge "${SOCK[@]}" -v $P-state:/state "$IMAGE" serve >/dev/null || { echo "FAIL start"; exit 1; }
for _ in $(seq 1 50); do docker exec $P-bridge /bos-cloud-manager hello >/dev/null 2>&1 && break; sleep 0.2; done
HELLO=$(docker exec $P-bridge /bos-cloud-manager hello 2>&1)
echo "$HELLO" | grep -q '"pairing":"unpaired"' && pass "hello answers on 127.0.0.1:$PORT inside the container: $HELLO" || failc "hello on loopback: $HELLO"

IP=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' $P-bridge)
OUT=$(docker exec $P-bridge /bos-cloud-manager hello --addr "$IP:$PORT" --timeout-ms 1500 2>&1) \
  && failc "hello answered on the container's own address $IP: $OUT" || pass "nothing listens on the container address $IP:$PORT ($OUT)"
OUT=$(run --rm --name $P-probe "$IMAGE" hello --addr "$IP:$PORT" --timeout-ms 1500 2>&1) \
  && failc "a sibling container reached $IP:$PORT: $OUT" || pass "a sibling container cannot reach $IP:$PORT ($OUT)"

LOGS=$(docker logs $P-bridge 2>&1)
echo "$LOGS" | grep -q "serving .* on http://127.0.0.1:$PORT" && pass "log: $(echo "$LOGS" | grep serving | head -1)" || failc "serve log: $LOGS"
echo "$LOGS" | grep -q "Docker is not reachable" && failc "Docker socket not reachable from the container" || pass "Docker socket reached over the unix socket (no ping error logged)"

OUT=$(run --rm --name $P-wide -v $P-wide:/state "$IMAGE" serve --addr 0.0.0.0 2>&1); RC=$?
[ $RC -ne 0 ] && echo "$OUT" | grep -q "not a loopback address" && pass "serve --addr 0.0.0.0 refused (exit $RC)" || failc "0.0.0.0 not refused (exit $RC): $OUT"

OUT=$(run --rm --name $P-second -v $P-state:/state "$IMAGE" serve --port $((PORT + 1)) 2>&1); RC=$?
[ $RC -eq 3 ] && pass "a second manager on the same /state volume exits 3" || failc "second manager (exit $RC): $OUT"

ID1=$(echo "$HELLO" | sed -n 's/.*"instanceId":"\([^"]*\)".*/\1/p')
docker restart $P-bridge >/dev/null
for _ in $(seq 1 50); do docker exec $P-bridge /bos-cloud-manager hello >/dev/null 2>&1 && break; sleep 0.2; done
ID2=$(docker exec $P-bridge /bos-cloud-manager hello 2>&1 | sed -n 's/.*"instanceId":"\([^"]*\)".*/\1/p')
[ -n "$ID1" ] && [ "$ID1" = "$ID2" ] && pass "instanceId kept across a restart ($ID1)" || failc "instanceId changed: $ID1 -> $ID2"

for _ in $(seq 1 30); do H=$(docker inspect -f '{{.State.Health.Status}}' $P-bridge); [ "$H" = healthy ] && break; sleep 1; done
[ "$H" = healthy ] && pass "image HEALTHCHECK (hello) reports healthy" || failc "health: $H"

# 2. Host network (the production shape): loopback is the VM's own loopback.
run -d --name $P-host --network host -v $P-state2:/state "$IMAGE" serve --port "$HOSTPORT" >/dev/null
for _ in $(seq 1 50); do run --rm --network host --name $P-hprobe "$IMAGE" hello --addr "127.0.0.1:$HOSTPORT" >/dev/null 2>&1 && break; sleep 0.3; done
OUT=$(run --rm --network host --name $P-hprobe "$IMAGE" hello --addr "127.0.0.1:$HOSTPORT" 2>&1) \
  && pass "host network: hello on the engine host's 127.0.0.1:$HOSTPORT" || failc "host network hello: $OUT"
HAD_BUSYBOX=$(docker image inspect busybox:1.36 >/dev/null 2>&1 && echo 1)
LISTEN=$(run --rm --network host --name $P-hprobe2 busybox:1.36 sh -c "netstat -ltn 2>/dev/null | grep ':$HOSTPORT '" 2>&1)
echo "$LISTEN" | grep -q "127.0.0.1:$HOSTPORT" && ! echo "$LISTEN" | grep -qE "(0\.0\.0\.0|:::)$HOSTPORT|\[::\]:$HOSTPORT" \
  && pass "host network: the only listener is 127.0.0.1:$HOSTPORT ($(echo $LISTEN))" || failc "host listeners: $LISTEN"
[ -n "$HAD_BUSYBOX" ] || docker rmi busybox:1.36 >/dev/null 2>&1 # only when this script pulled it

# 3. Helper mode from the same image.
OUT=$(run --rm --name $P-helper -v $P-state:/data:ro -v $P-backups:/backups "$IMAGE" helper snapshot --out /backups/t1 --volume state=/data --meta '{"version":"test"}' 2>&1)
echo "$OUT" | grep -q '"state.tar.zst"' && pass "helper snapshot: $OUT" || failc "helper snapshot: $OUT"
OUT=$(run --rm --name $P-restore -v $P-backups:/backups -v $P-restored:/restored "$IMAGE" helper restore --from /backups/t1 --volume state=/restored 2>&1) \
  && pass "helper restore into a fresh volume" || failc "helper restore: $OUT"

echo "checks failed: $FAILS"
exit $FAILS
