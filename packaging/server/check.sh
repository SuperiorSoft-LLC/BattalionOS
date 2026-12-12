#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# WEB-8: build the bos-server image, run it under --memory $BOS_CHECK_MEMORY --cpus $BOS_CHECK_CPUS on 127.0.0.1:$BOS_WEB_PORT,
# and check: non-root, HEALTHCHECK healthy, health, sign-in, one shell call, one app call, the Linux telemetry probe against the
# container limit, the home-version guard (newer home refused, same home restarts), then remove ONLY what this run made.
# WEB-FIX-10: also the owner's Files (upload, list, byte-equal download) and the plain `docker run` on a fresh volume (docs 4.3).
# Names, port, limits and the image tag are data (the BOS_* variables below). Needs Docker; exits 0 only when every check passed.
#   packaging/server/check.sh            (CHECK_LOAD=1 also builds the `load` target, image tag <tag>-load, and runs
#                                         `bos-server load` for BOS_CHECK_LOAD_DURATION, default 30s, inside a running server
#                                         container with its HEALTHCHECK on, probing /v1/health every second: p50/p95/max)
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
id="${BOS_CHECK_ID:-$$}"
port="${BOS_WEB_PORT:-18080}"
mem="${BOS_CHECK_MEMORY:-1g}"; cpus="${BOS_CHECK_CPUS:-1}"
image="${BOS_IMAGE_TAG:-bos-server:web-check-$id}"
name="${BOS_CHECK_NAME:-bos-web-check-$id}"; volume="$name-vol"; plainvol="$name-plain-vol"; deployvol="$name-deploy-vol"
tmp="$(mktemp -d)"
hostroot="$root"; command -v cygpath >/dev/null 2>&1 && hostroot="$(cygpath -m "$root")"
# Git Bash on Windows: Docker needs a Windows path for a bind mount and must not have its arguments rewritten.
docker() { MSYS_NO_PATHCONV=1 command docker "$@"; }; hosttmp="$tmp"; command -v cygpath >/dev/null 2>&1 && hosttmp="$(cygpath -m "$tmp")"
fails=0
ok()   { echo "PASS  $1"; }
bad()  { echo "FAIL  $1"; fails=$((fails + 1)); }
check(){ if eval "$2" >/dev/null 2>&1; then ok "$1"; else bad "$1"; fi; }
probe=""
cleanup() {
  [ -z "$probe" ] || kill "$probe" >/dev/null 2>&1 || true
  docker rm -f "$name" "$name-guard" "$name-plain" >/dev/null 2>&1 || true
  docker rm -f -v "$name-load" >/dev/null 2>&1 || true
  docker volume rm "$volume" "$plainvol" "$deployvol" >/dev/null 2>&1 || true
  [ -n "${BOS_KEEP_IMAGE:-}" ] || docker image rm "$image" "$image-load" >/dev/null 2>&1 || true
  rm -rf "$tmp"
}
trap cleanup EXIT

docker info >/dev/null 2>&1 || { echo "FAIL  Docker engine is not running"; exit 2; }

# Build. No bundled apps in the context = a dev image (the verify stage says so); with them, every package is signature-checked.
extra=(); [ -n "$(ls "$root/packaging/server/bundled"/*.bosapp 2>/dev/null)" ] || extra+=(--build-arg ALLOW_NO_BUNDLED=1)
docker build -q -f "$hostroot/packaging/server/Dockerfile" -t "$image" "${extra[@]}" "$hostroot" >/dev/null && ok "build" || { bad "build"; exit 1; }

# The owner's password goes in as a file (a Docker secret), never on a command line.
printf 'check-pw-%s\n' "$id" > "$tmp/pw"; chmod 644 "$tmp/pw"
run() { docker run -d --name "$1" -p "127.0.0.1:$port:8080" -v "$volume:/data" -v "$hosttmp/pw:/run/secrets/owner-pw:ro" \
  -e BOS_OWNER_PASSWORD_FILE=/run/secrets/owner-pw --memory "$mem" --cpus "$cpus" "$image" >/dev/null; }
base="http://127.0.0.1:$port"; org="Origin: $base"
if [ -z "${CHECK_FIRST_RUN_ONLY:-}" ]; then
run "$name"
for _ in $(seq 1 60); do curl -fsS "$base/v1/health" >/dev/null 2>&1 && break; sleep 1; done

check "health answers ok" "curl -fsS $base/v1/health | grep -q '\"ok\":true'"
check "runs as non-root" "[ \"\$(docker exec $name id -u)\" != 0 ]"
for _ in $(seq 1 30); do [ "$(docker inspect -f '{{.State.Health.Status}}' "$name")" = healthy ] && break; sleep 2; done
check "HEALTHCHECK reports healthy" "[ \"\$(docker inspect -f '{{.State.Health.Status}}' $name)\" = healthy ]"

curl -fsS -D "$tmp/h" -H "$org" -H 'Content-Type: application/json' -d "{\"user\":\"owner\",\"password\":\"$(tr -d '\n' < "$tmp/pw")\"}" "$base/v1/login" > "$tmp/login" || true
sid="$(grep -io 'bos_sid=[^;]*' "$tmp/h" | head -1)"; csrf="$(grep -o '"csrf":"[^"]*"' "$tmp/login" | cut -d'"' -f4)"
check "owner signs in (cookie + csrf)" "[ -n '$sid' ] && [ -n '$csrf' ]"
call() { curl -fsS -H "$org" -H "Cookie: $sid" -H "X-BOS-CSRF: $csrf" -H 'Content-Type: application/json' -d "{\"cmd\":\"$1\"}" "$base/v1/call"; }
check "shell call os_login_status" "call os_login_status | grep -q '\"ok\":true'"
check "app call os_list_apps" "call os_list_apps | grep -q '\"ok\":true'"
# WEB-FIX-10: the owner's Files on the image's layout (root /data/BattalionOS Files, inside the OS home /data): upload, list,
# download byte-equal.
head -c 70000 /dev/urandom > "$tmp/blob"
curl -fsS -H "$org" -H "Cookie: $sid" -H "X-BOS-CSRF: $csrf" -H 'Content-Type: application/octet-stream' --data-binary "@$tmp/blob" "$base/v1/upload?path=check.bin" > "$tmp/up" 2>&1 || true
check "owner uploads to their Files" "grep -q '\"ok\":true' '$tmp/up'"
check "owner lists their Files" "curl -fsS -H 'Cookie: $sid' $base/v1/files/ | grep -q 'check.bin'"
curl -fsS -H "Cookie: $sid" -o "$tmp/down" "$base/v1/files/check.bin" || true
check "owner download is byte-equal" "cmp -s '$tmp/blob' '$tmp/down'"
check "call without a session is refused" "! curl -fsS -H '$org' -H 'Content-Type: application/json' -d '{\"cmd\":\"os_login_status\"}' $base/v1/call"
sleep 3
tele="$(call os_telemetry_get || true)"
want_mem=$(( $(echo "$mem" | sed 's/[gG]$/ * 1073741824/; s/[mM]$/ * 1048576/') ))
check "telemetry reports the container memory limit ($want_mem)" "echo '$tele' | grep -q '\"mem_limit\":$want_mem'"
check "telemetry reports the cpu limit ($cpus)" "echo '$tele' | grep -Eq '\"cpu_limit\":$cpus(\\.0)?[,}]'"

ver="$(docker exec "$name" cat /data/state/home-version 2>/dev/null | tr -d '\n' || true)"
check "state/home-version written ($ver)" "[ -n '$ver' ]"
docker stop "$name" >/dev/null; docker rm "$name" >/dev/null
run "$name"; for _ in $(seq 1 60); do curl -fsS "$base/v1/health" >/dev/null 2>&1 && break; sleep 1; done
check "same home restarts" "curl -fsS $base/v1/health"
docker stop "$name" >/dev/null
# A newer home: an older image refuses it with a clear message and does not serve.
docker run --rm --entrypoint sh -v "$volume:/data" "$image" -c 'echo 999.0.0 > /data/state/home-version' >/dev/null
docker run --name "$name-guard" -v "$volume:/data" -e BOS_OWNER_PASSWORD_FILE=/run/secrets/none "$image" >/dev/null 2>&1 || true
check "newer home is refused with a message" "docker logs $name-guard 2>&1 | grep -q 'newer than this server'"
check "refused home exits non-zero" "[ \"\$(docker inspect -f '{{.State.ExitCode}}' $name-guard)\" != 0 ]"
fi  # CHECK_FIRST_RUN_ONLY

# WEB-FIX-10: docs 4.3, a plain `docker run` (no password file) on a fresh volume: first-run mode, login on.
# SETUP-2: no setup link or token. The log says to open the server's address; the setup takes only the person's OWN user name
# ($BOS_CHECK_SETUP_USER) and password and signs them straight in; the first account made wins (a second setup is refused);
# they sign in again by that name, and `owner` is not a way in. The same volume restarts normally with no first-run line.
# Then a deploy: BOS_OWNER_USER + BOS_OWNER_PASSWORD_FILE on a fresh volume make the account by name, no create screen.
# CHECK_FIRST_RUN_ONLY=1 runs only this part.
plainrun() { docker run -d --name "$name-plain" -p "127.0.0.1:$port:8080" -v "$plainvol:/data" --memory "$mem" --cpus "$cpus" "$image" >/dev/null; }
waitup() { for _ in $(seq 1 60); do curl -fsS "$base/v1/health" >/dev/null 2>&1 && return 0; [ "$(docker inspect -f '{{.State.Running}}' "$name-plain")" = true ] || return 1; sleep 1; done; return 1; }
plainrun
check "plain docker run on a fresh volume serves" "waitup"
check "the log says to open the address to create the account" "docker logs $name-plain 2>&1 | grep -q 'first run: open http://[^ ]*/ to create your account'"
check "the log carries no setup link or token" "! docker logs $name-plain 2>&1 | grep -qi 'setup=\\|setup link\\|setup token'"
check "the log never names a predefined user" "! docker logs $name-plain 2>&1 | grep -qi \"owner's password\""
check "first run asks for the setup (login on)" "curl -fsS $base/v1/session | grep -q '\"setup\":true'"
check "a call before the setup is refused" "! curl -fsS -H '$org' -H 'Content-Type: application/json' -d '{\"cmd\":\"os_login_status\"}' $base/v1/call"
check "the plain address serves the page" "curl -fsS '$base/' | grep -qi '<html'"
suser="${BOS_CHECK_SETUP_USER:-anthony-test}"
curl -fsS -D "$tmp/sh" -H "$org" -H 'Content-Type: application/json' -d "{\"user\":\"$suser\",\"password\":\"plain-pw-$id\"}" "$base/v1/setup" > "$tmp/setup" 2>&1 || true
ssid="$(grep -io 'bos_sid=[^;]*' "$tmp/sh" | head -1)"; scsrf="$(grep -o '"csrf":"[^"]*"' "$tmp/setup" | cut -d'"' -f4)"
check "the setup creates '$suser' and signs them straight in (cookie + csrf)" "grep -q '\"ok\":true' '$tmp/setup' && [ -n '$ssid' ] && [ -n '$scsrf' ]"
check "a second setup is refused (the first account wins)" "! curl -fsS -H '$org' -H 'Content-Type: application/json' -d '{\"user\":\"intruder\",\"password\":\"intruder-pw-1\"}' $base/v1/setup"
check "the signed-in setup session makes a call" "curl -fsS -H '$org' -H 'Cookie: $ssid' -H 'X-BOS-CSRF: $scsrf' -H 'Content-Type: application/json' -d '{\"cmd\":\"os_login_status\"}' $base/v1/call | grep -q '\"ok\":true'"
check "sign out after the setup" "curl -fsS -H '$org' -H 'Cookie: $ssid' -H 'X-BOS-CSRF: $scsrf' -H 'Content-Type: application/json' -d '{}' $base/v1/logout | grep -q '\"ok\":true'"
check "'$suser' signs in with the name they chose" "curl -fsS -H '$org' -H 'Content-Type: application/json' -d '{\"user\":\"$suser\",\"password\":\"plain-pw-$id\"}' $base/v1/login | grep -q '\"csrf\"'"
check "'owner' is not required (not a way in)" "! curl -fsS -H '$org' -H 'Content-Type: application/json' -d '{\"user\":\"owner\",\"password\":\"plain-pw-$id\"}' $base/v1/login"
docker rm -f "$name-plain" >/dev/null
plainrun
check "the same volume restarts normally" "waitup"
check "a restart prints no first-run line" "! docker logs $name-plain 2>&1 | grep -q 'first run'"
check "a restart asks for a sign-in, not a setup" "curl -fsS $base/v1/session | grep -q '\"login\":true' && ! curl -fsS $base/v1/session | grep -q '\"setup\":true'"
docker rm -f "$name-plain" >/dev/null
# SETUP-2: a deploy (desktop client / Services, or `docker run`) sets the account by name: no create screen ever appears.
printf 'deploy-pw-%s\n' "$id" > "$tmp/dpw"; chmod 644 "$tmp/dpw"
docker run -d --name "$name-plain" -p "127.0.0.1:$port:8080" -v "$deployvol:/data" -v "$hosttmp/dpw:/run/secrets/owner-pw:ro" \
  -e BOS_OWNER_PASSWORD_FILE=/run/secrets/owner-pw -e BOS_OWNER_USER=deploy-owner --memory "$mem" --cpus "$cpus" "$image" >/dev/null
check "a deploy with BOS_OWNER_USER serves" "waitup"
check "a deployed server shows no create screen" "curl -fsS $base/v1/session | grep -q '\"login\":true' && ! curl -fsS $base/v1/session | grep -q '\"setup\":true'"
check "a deployed server refuses a setup" "! curl -fsS -H '$org' -H 'Content-Type: application/json' -d '{\"user\":\"intruder\",\"password\":\"intruder-pw-1\"}' $base/v1/setup"
check "the deployed owner signs in by BOS_OWNER_USER" "curl -fsS -H '$org' -H 'Content-Type: application/json' -d '{\"user\":\"deploy-owner\",\"password\":\"deploy-pw-$id\"}' $base/v1/login | grep -q '\"csrf\"'"
check "the deploy never logs the password" "! docker logs $name-plain 2>&1 | grep -q 'deploy-pw-$id'"
docker rm -f "$name-plain" >/dev/null

# WEB-FIX-11: the load run. The default image has no load driver; the `load` target is the same image plus it. The driver runs
# INSIDE a normally started server container (same --memory/--cpus cgroup, HEALTHCHECK on), while this script times
# GET /v1/health of that server once a second for the whole run.
if [ -n "${CHECK_LOAD:-}" ]; then
  dur="${BOS_CHECK_LOAD_DURATION:-30s}"; users="${BOS_CHECK_LOAD_USERS:-5}"; limage="$image-load"
  check "default image has no load driver" "{ docker run --rm --entrypoint /usr/local/bin/bos-server $image load --users 1 --duration 1s 2>&1 || true; } | grep -q 'no load driver'"
  docker build -q -f "$hostroot/packaging/server/Dockerfile" --target load -t "$limage" "${extra[@]}" "$hostroot" >/dev/null && ok "build --target load" || { bad "build --target load"; exit 1; }
  docker run -d --name "$name-load" -p "127.0.0.1:$port:8080" --memory "$mem" --cpus "$cpus" "$limage" >/dev/null
  for _ in $(seq 1 60); do [ "$(docker inspect -f '{{.State.Health.Status}}' "$name-load")" = healthy ] && break; sleep 2; done
  check "load image HEALTHCHECK healthy before the run" "[ \"\$(docker inspect -f '{{.State.Health.Status}}' $name-load)\" = healthy ]"
  : > "$tmp/health.txt"
  ( while :; do curl -s -o /dev/null -w '%{http_code} %{time_total}\n' --max-time 5 "$base/v1/health" >> "$tmp/health.txt" || true; sleep 1; done ) &
  probe=$!
  docker exec "$name-load" /usr/local/bin/bos-server load --users "$users" --duration "$dur" --home /tmp/load > "$tmp/load.out" 2>&1 \
    && ok "load run $dur, $users users under $mem/$cpus" || bad "load run $dur (see below)"
  kill "$probe" >/dev/null 2>&1 || true; wait "$probe" 2>/dev/null || true; probe=""
  n=$(wc -l < "$tmp/health.txt"); non200=$(awk '$1 != 200' "$tmp/health.txt" | wc -l)
  stats=$(awk '{print $2 * 1000}' "$tmp/health.txt" | sort -n | awk '{v[NR]=$1} END {if (NR == 0) {print "none"; exit} i=int(NR*0.95+0.999); if (i>NR) i=NR; j=int(NR*0.5+0.999); printf "p50 %.1f ms, p95 %.1f ms, max %.1f ms", v[j], v[i], v[NR]}')
  echo "INFO  /v1/health during the load: $n probes, $non200 not 200, $stats"
  check "/v1/health answered 200 to every probe during the load" "[ '$n' -gt 0 ] && [ '$non200' = 0 ]"
  check "HEALTHCHECK still healthy after the load (failing streak 0)" "[ \"\$(docker inspect -f '{{.State.Health.Status}} {{.State.Health.FailingStreak}}' $name-load)\" = 'healthy 0' ]"
  check "load container was not OOM-killed" "[ \"\$(docker inspect -f '{{.State.OOMKilled}}' $name-load)\" = false ]"
  echo "---- load report (tail)"; tail -n 20 "$tmp/load.out" | cut -c1-160
fi
echo "image: $image   checks failed: $fails"
[ "$fails" = 0 ]
