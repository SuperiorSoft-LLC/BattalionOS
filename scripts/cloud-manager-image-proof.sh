#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# CM-B2 proof: build the bos-cloud-manager image locally and check it on Docker's Linux engine (Docker Desktop's VM),
# in the run shape agreed with WebServices:
#   docker run -d --name battalion-cloud-manager -v battalion-manager-state:/state \
#     -v /var/run/docker.sock:/var/run/docker.sock -v /etc/battalion/manager.json:/config/manager.json:ro \
#     -p 127.0.0.1:18995:18995 <image> serve --config /config/manager.json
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
PORT=18995                                # inside the container
HP=$((20000 + RANDOM % 9000))             # host side; never 18990/8787/8788/8797/8798/9222
HP2=$((HP + 1))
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
  docker build --progress=plain -f crates/bos-cloud-manager/Dockerfile -t "$IMAGE" . || { echo "FAIL build"; exit 1; }
fi
echo "image: $IMAGE $(docker image inspect -f '{{.Size}}' "$IMAGE" | awk '{printf "%.1f MB", $1/1048576}')"
docker pull -q $BB >/dev/null

SOCK=(-v /var/run/docker.sock:/var/run/docker.sock)
wait_hello() { for _ in $(seq 1 50); do docker exec "$1" /bos-cloud-manager hello >/dev/null 2>&1 && return 0; sleep 0.2; done; return 1; }
field() { sed -n "s/.*\"$1\":\"\([^\"]*\)\".*/\1/p"; }

# The config file as cloud-init writes it (mode 0600 on the host). The manager's own helper writes it into a volume
# (mode 0400), which stands in for /etc/battalion/manager.json.
CONFIG="{\"schema\":1,\"adminKey\":\"$KEY\",\"adminName\":\"B2 File PC\",\"apiUrl\":\"https://api.example.com\",\"serverId\":\"srv-b2\",\"bootstrapToken\":\"$TOKEN\",\"future\":1}"
echo "$CONFIG" | docker run -i --rm --name $P-cfg -v $P-config:/config "$IMAGE" helper write-secret --dir /config --name manager.json \
  && pass "config written with the image's own helper (write-secret)" || failc "config write"

# 1. The agreed run shape.
docker run -d --name $P-mgr "${SOCK[@]}" -v $P-state:/state -v $P-config:/config:ro -p 127.0.0.1:$HP:$PORT \
  "$IMAGE" serve --config /config/manager.json >/dev/null || { echo "FAIL start"; exit 1; }
wait_hello $P-mgr
HELLO=$(docker exec $P-mgr /bos-cloud-manager hello 2>&1)
echo "$HELLO" | grep -q '"pairing":"paired"' && pass "hello on 127.0.0.1:$PORT inside the container, paired from the config's adminKey: $HELLO" || failc "hello inside: $HELLO"

OUT=$(curl -s --max-time 5 "http://127.0.0.1:$HP/v1/hello")
echo "$OUT" | grep -q '"ok":true' && pass "hello through the publish 127.0.0.1:$HP -> $PORT" || failc "hello through the publish: $OUT"

PORTS=$(docker port $P-mgr | tr '\n' ' ')
[ "$PORTS" = "$PORT/tcp -> 127.0.0.1:$HP " ] && pass "published to the host's loopback only: $PORTS" || failc "published: $PORTS"

GW=$(docker network inspect bridge -f '{{range .IPAM.Config}}{{.Gateway}}{{end}}')
OUT=$(docker run --rm --name $P-probe "$IMAGE" hello --addr "$GW:$HP" --timeout-ms 1500 2>&1) \
  && failc "reached the engine host's bridge address $GW:$HP: $OUT" || pass "not reachable on the engine host's bridge address $GW:$HP ($OUT)"
LISTEN=$(docker run --rm --network host --name $P-netstat $BB sh -c "netstat -ltn | grep ':$HP '" 2>&1)
echo "$LISTEN" | grep -q "127.0.0.1:$HP" && ! echo "$LISTEN" | grep -qE "0\.0\.0\.0:$HP|:::$HP" \
  && pass "engine host listens on 127.0.0.1:$HP only: $(echo $LISTEN)" || failc "engine host listeners: $LISTEN"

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

# 5. --network host: the manager sees the host's docker0 and keeps to loopback.
docker run -d --name $P-host --network host -v $P-state-host:/state "$IMAGE" serve --no-docker --port $HP2 >/dev/null
sleep 2
docker logs $P-host 2>&1 | grep -q "on http://127.0.0.1:$HP2 (LoopbackOnly" && pass "--network host falls back to 127.0.0.1:$HP2" || failc "host network: $(docker logs $P-host 2>&1)"
OUT=$(docker exec $P-host /bos-cloud-manager serve --no-docker --state /tmp/x --addr 0.0.0.0 --port $((HP2 + 1)) 2>&1); RC=$?
[ $RC -ne 0 ] && echo "$OUT" | grep -q "not a loopback address" && pass "on the host network, --addr 0.0.0.0 is refused" || failc "0.0.0.0 on host network (exit $RC): $OUT"

# 6. Helper modes from the same image.
OUT=$(docker run --rm --name $P-helper -v $P-state:/data:ro -v $P-backups:/backups "$IMAGE" helper snapshot --out /backups/t1 --volume state=/data --meta '{"version":"test"}' 2>&1)
echo "$OUT" | grep -q '"state.tar.zst"' && pass "helper snapshot: $OUT" || failc "helper snapshot: $OUT"
OUT=$(docker run --rm --name $P-restore -v $P-backups:/backups -v $P-restored:/restored "$IMAGE" helper restore --from /backups/t1 --volume state=/restored 2>&1) \
  && pass "helper restore into a fresh volume" || failc "helper restore: $OUT"

echo "checks failed: $FAILS"
exit $FAILS
