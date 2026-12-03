#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# CM-C5 crash test: the manager's self-update takeover (design CLOUD-MANAGER.md section 7.6) on Docker Desktop, with
# locally built images only (no registry, no push). Every case starts a fresh manager (v1) on a fresh state volume in
# the production run shape (host network, the Docker socket, /state), sends a signed `manager.update`, kills one side
# at one step (crash-points build: BATTALION_KILL_AT, once), then checks the end state:
#   exactly one manager container (named $P-mgr, running, Docker-healthy), answering hello on 127.0.0.1:18995 with
#   the same instanceId, the device set unchanged, the audit chain intact, the takeover record settled, no leftovers.
# Touches only objects named bos-test-c5-* and removes them on exit (images too, unless KEEP_IMAGES=1).
#
#   scripts/cloud-manager-takeover-crash-test.sh                 # build + every case + clean up
#   SKIP_BUILD=1 KEEP_IMAGES=1 scripts/...                       # reuse bos-test-c5-v1
#   CASES="happy old.renamed" scripts/...                        # a subset
#
# Prints one row per case and exits with the number of failed cases.
set -u
command -v docker >/dev/null || { echo "FAIL docker CLI not found (run with Git Bash)"; exit 1; }
export MSYS_NO_PATHCONV=1
cd "$(dirname "$0")/.."

P=bos-test-c5
V1=$P-v1
V2=$P-v2
N=$P-mgr
VOL=$P-state
KEYS=$P-keys
PORT=18995
WINDOW_MS=${WINDOW_MS:-15000}
SETTLE_S=$(( WINDOW_MS / 1000 + 45 ))
FAILS=0
ROWS=()

ours_c() { docker container ls -a --format '{{.Names}}' | grep "^$P-" || true; }
ours_i() { docker image ls --format '{{.Repository}}:{{.Tag}}' | grep "^$P-" || true; }
rm_case() {
  for c in $(ours_c); do docker rm -f "$c" >/dev/null 2>&1; done
  docker volume rm -f $VOL >/dev/null 2>&1
}
cleanup() {
  rm_case
  docker volume rm -f $KEYS >/dev/null 2>&1
  if [ "${KEEP_IMAGES:-0}" != 1 ]; then for i in $(ours_i); do docker rmi -f "$i" >/dev/null 2>&1; done; fi
  echo "cleanup: $(ours_c | wc -l) containers, $(docker volume ls -q | grep -c "^$P-") volumes named $P-* left"
}
trap cleanup EXIT

if [ "${SKIP_BUILD:-0}" != 1 ]; then
  echo "##infantry progress building $V1 (crash-points, test-client)"
  docker build --progress=plain --build-arg CARGO_JOBS="${CARGO_BUILD_JOBS:-1}" --build-arg FEATURES="crash-points test-client" \
    -f crates/bos-cloud-manager/Dockerfile -t $V1 . || { echo "FAIL build"; exit 1; }
fi
derive() { printf '%b' "$2" | docker build -q -t "$1" - >/dev/null || { echo "FAIL derive $1"; exit 1; }; }
# v2: another image (another digest) of the same binary; the broken releases; one image per new-side kill point.
derive $V2 "FROM $V1\nLABEL org.battalionos.test.release=c5-v2\n"
derive $P-broken-exit "FROM $V2\nENTRYPOINT [\"/bos-cloud-manager\", \"no-such-command\"]\n"
derive $P-broken-hang "FROM $V2\nENV BATTALION_HANG_AT=new.bound\n"
NEW_POINTS="new.start new.locked new.bound new.checked new.renamed new.restart-on new.committed new.cleaned"
for pt in $NEW_POINTS; do derive "$P-kill-${pt//./-}" "FROM $V2\nENV BATTALION_KILL_AT=$pt\n"; done
id_of() { docker image inspect -f '{{.Id}}' "$1"; }
PLATFORM="linux/$(docker info -f '{{.Architecture}}' | sed 's/x86_64/amd64/;s/aarch64/arm64/')"

[ -z "$(docker container ls -a --format '{{.Names}}' | grep "^$P-")" ] || rm_case
docker volume create $KEYS >/dev/null
client() { docker run --rm --network host -v $KEYS:/keys --name "$P-client-$RANDOM" $V1 client "$@"; }
DEVPUB=$(client keygen --out /keys/device.key | tr -d '\r')
RELPUB=$(client keygen --out /keys/release.key | tr -d '\r')
[ -n "$DEVPUB" ] && [ -n "$RELPUB" ] || { echo "FAIL keygen"; exit 1; }
hex() { printf '%04x' $RANDOM; }

# One case: start v1 fresh, update to $2 (an image tag), with $3 extra env on the old manager; expect $4 (committed,
# rolled-back, aborted, any, or refused:<code>). $5: sign with which key (release by default).
run_case() {
  local name=$1 image=$2 oldenv=$3 expect=$4 signer=${5:-release}
  echo "##infantry progress case $name"
  rm_case
  docker volume create $VOL >/dev/null
  local inst="$(hex)$(hex)-$(hex)-4$(hex | cut -c2-)-a$(hex | cut -c2-)-$(hex)$(hex)$(hex)"
  echo "{\"schema\":1,\"instanceId\":\"$inst\",\"settings\":{\"managerReleaseKey\":\"$RELPUB\",\"limits\":{\"takeoverWindowMs\":$WINDOW_MS,\"pollMs\":100}}}" \
    | docker run -i --rm -v $VOL:/state --name $P-seed $V1 helper write-secret --dir /state --name manager.json >/dev/null
  docker run -d --name $N --network host --restart unless-stopped $oldenv \
    --health-interval 2s --health-start-period 2s --health-retries 3 \
    -v /var/run/docker.sock:/var/run/docker.sock -v $VOL:/state $V1 serve --admin-key "$DEVPUB" --name $N >/dev/null
  local ok=0
  for _ in $(seq 1 50); do docker exec $N /bos-cloud-manager hello >/dev/null 2>&1 && { ok=1; break; }; sleep 0.2; done
  [ $ok = 1 ] || { ROWS+=("$name|-|v1 never answered|FAIL"); FAILS=$((FAILS + 1)); docker logs $N 2>&1 | tail -5; return; }
  local dev; dev=$(docker logs $N 2>&1 | sed -n 's/.*admin device \([^ ]*\) (.*/\1/p' | head -1)
  local before; before=$(docker run --rm -v $VOL:/state --name $P-chk-$RANDOM $V1 check-state | tr -d '\r')
  local devsha; devsha=$(echo "$before" | sed -n 's/.*"devicesSha256":"\([^"]*\)".*/\1/p')
  # A missing image prints "[]" before failing: use a well-formed digest that no image has.
  local digest; digest=$(id_of "$image" 2>/dev/null) || digest="sha256:$(printf '0%.0s' $(seq 1 64))"
  client manifest --version 0.2.0 --ref "$image" --digest "$digest" --platform "$PLATFORM" --out /keys/rel.json
  client sign --key /keys/$signer.key --in /keys/rel.json --out /keys/rel.minisig
  local ans; ans=$(client update --key /keys/device.key --device "$dev" --manifest /keys/rel.json --sig /keys/rel.minisig 2>&1 | tr -d '\r')
  if [[ $expect == refused:* ]]; then
    local code=${expect#refused:} res=FAIL
    sleep 1
    local after; after=$(docker run --rm -v $VOL:/state --name $P-chk-$RANDOM $V1 check-state | tr -d '\r')
    if echo "$ans" | grep -q "\"code\":\"$code\"" && [ "$(ours_c | grep -c "^$N")" = 1 ] && docker exec $N /bos-cloud-manager hello >/dev/null 2>&1 \
       && echo "$after" | grep -q '"takeover":null' && [ "$(id_of "$(docker inspect -f '{{.Image}}' $N)")" = "$(id_of $V1)" ]; then res=PASS; fi
    ROWS+=("$name|-|refused $code; v1 still serves, no takeover record|$res")
    [ $res = PASS ] || { FAILS=$((FAILS + 1)); echo "  answer: $ans"; }
    return
  fi
  # Settle: one manager container left, the record settled, audited and cleaned.
  local st="" phase="" t0=$SECONDS
  while [ $((SECONDS - t0)) -lt $SETTLE_S ]; do
    st=$(docker run --rm -v $VOL:/state --name $P-chk-$RANDOM $V1 check-state 2>/dev/null | tr -d '\r')
    phase=$(echo "$st" | sed -n 's/.*"phase":"\([^"]*\)".*/\1/p')
    if echo "$st" | grep -q '"audited":true,"cleaned":true' && [ "$(ours_c | grep -c "^$N")" = 1 ]; then break; fi
    sleep 1
  done
  local secs=$((SECONDS - t0))
  # Health: Docker's own health check, then hello from the host network.
  local health=""
  for _ in $(seq 1 30); do health=$(docker inspect -f '{{.State.Health.Status}}' $N 2>/dev/null); [ "$health" = healthy ] && break; sleep 1; done
  local hello; hello=$(docker run --rm --network host --name $P-probe-$RANDOM $V1 hello --addr 127.0.0.1:$PORT 2>&1 | tr -d '\r')
  local winner; winner=$(docker inspect -f '{{.Image}}' $N 2>/dev/null)
  local who=other
  [ "$winner" = "$(id_of $V1)" ] && who=v1
  [ "$winner" = "$(id_of "$image" 2>/dev/null)" ] && who=new
  local left; left=$(ours_c | grep "^$N" | tr '\n' ' ')
  local fails=()
  [ "$left" = "$N " ] || fails+=("containers: $left")
  [ "$(docker inspect -f '{{.State.Running}}' $N 2>/dev/null)" = true ] || fails+=("not running")
  [ "$health" = healthy ] || fails+=("health $health")
  echo "$hello" | grep -q "\"instanceId\":\"$inst\"" || fails+=("hello: $hello")
  echo "$st" | grep -q "\"instanceId\":\"$inst\"" || fails+=("instanceId changed")
  echo "$st" | grep -q "\"devicesSha256\":\"$devsha\"" || fails+=("device set changed")
  echo "$st" | grep -q '"audit":{"lines":[0-9]*,"ok":true}\|"audit":{"ok":true' || fails+=("audit chain: $st")
  echo "$st" | grep -q '"audited":true,"cleaned":true' || fails+=("record not settled: $st")
  case $expect in
    committed) [ "$phase" = committed ] && [ $who = new ] || fails+=("expected committed/new, got $phase/$who") ;;
    rolled-back) [ "$phase" = rolled-back ] && [ $who = v1 ] || fails+=("expected rolled-back/v1, got $phase/$who") ;;
    aborted) [ "$phase" = aborted ] && [ $who = v1 ] || fails+=("expected aborted/v1, got $phase/$who") ;;
    rollback) { [ "$phase" = aborted ] || [ "$phase" = rolled-back ]; } && [ $who = v1 ] || fails+=("expected a rollback to v1, got $phase/$who") ;;
    any) { { [ "$phase" = committed ] && [ $who = new ]; } || { [ "$phase" = rolled-back ] && [ $who = v1 ]; }; } || fails+=("inconsistent: $phase/$who") ;;
  esac
  local res=PASS
  [ ${#fails[@]} = 0 ] || { res=FAIL; FAILS=$((FAILS + 1)); }
  ROWS+=("$name|${oldenv:+${oldenv#-e }}|$phase, $who serves (${secs}s)|$res")
  if [ $res = FAIL ]; then
    printf '  %s\n' "${fails[@]}"
    for c in $(ours_c | grep "^$N"); do echo "  --- $c"; docker logs "$c" 2>&1 | tail -8 | sed 's/^/    /'; done
  fi
}

ALL="happy refused-signature refused-digest broken-exit broken-hang
old.prepared old.watchdog-started old.next-started old.releasing old.restart-off old.renamed old.released
$NEW_POINTS wd.start wd.rolling-back wd.next-removed wd.prev-started"
for c in ${CASES:-$ALL}; do
  case $c in
    happy) run_case "$c" $V2 "" committed ;;
    refused-signature) run_case "$c" $V2 "" refused:manifest-signature device ;;
    refused-digest) run_case "$c" 127.0.0.1:1/$P-none "" refused:digest-mismatch ;;
    broken-exit) run_case "$c" $P-broken-exit "" rollback ;;
    broken-hang) run_case "$c" $P-broken-hang "" rolled-back ;;
    old.prepared|old.watchdog-started|old.next-started) run_case "$c" $V2 "-e BATTALION_KILL_AT=$c" aborted ;;
    old.releasing|old.restart-off|old.renamed) run_case "$c" $V2 "-e BATTALION_KILL_AT=$c" rolled-back ;;
    old.released) run_case "$c" $V2 "-e BATTALION_KILL_AT=$c" committed ;;
    # new.start: the new manager may die before the old one releases (then no handover at all: aborted).
    new.start) run_case "$c" "$P-kill-${c//./-}" "" rollback ;;
    new.locked|new.bound|new.checked|new.renamed) run_case "$c" "$P-kill-${c//./-}" "" rolled-back ;;
    new.restart-on) run_case "$c" "$P-kill-${c//./-}" "" any ;;
    new.committed|new.cleaned) run_case "$c" "$P-kill-${c//./-}" "" committed ;;
    wd.start) run_case "$c" $V2 "-e BATTALION_KILL_AT=$c" committed ;;
    wd.rolling-back|wd.next-removed|wd.prev-started) run_case "$c" $P-broken-hang "-e BATTALION_KILL_AT=$c" rolled-back ;;
    *) echo "unknown case $c"; FAILS=$((FAILS + 1)) ;;
  esac
done

echo
echo "| case (kill point) | old-side env | end state | result |"
echo "|---|---|---|---|"
for r in "${ROWS[@]}"; do IFS='|' read -r a b c d <<<"$r"; echo "| $a | ${b:--} | $c | $d |"; done
echo
echo "failed cases: $FAILS"
exit $FAILS
