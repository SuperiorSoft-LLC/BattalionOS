#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# WEB-8: build the bos-server image, run it under --memory $BOS_CHECK_MEMORY --cpus $BOS_CHECK_CPUS on 127.0.0.1:$BOS_WEB_PORT,
# and check: non-root, HEALTHCHECK healthy, health, sign-in, one shell call, one app call, the Linux telemetry probe against the
# container limit, the home-version guard (newer home refused, same home restarts), then remove ONLY what this run made.
# WEB-FIX-10: also the owner's Files (upload, list, byte-equal download) and the plain `docker run` on a fresh volume (docs 4.3).
# Names, port, limits and the image tag are data (the BOS_* variables below). Needs Docker; exits 0 only when every check passed.
#   packaging/server/check.sh            (CHECK_LOAD=1 also runs `bos-server load` for BOS_CHECK_LOAD_DURATION, default 30s)
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
id="${BOS_CHECK_ID:-$$}"
port="${BOS_WEB_PORT:-18080}"
mem="${BOS_CHECK_MEMORY:-1g}"; cpus="${BOS_CHECK_CPUS:-1}"
image="${BOS_IMAGE_TAG:-bos-server:web-check-$id}"
name="${BOS_CHECK_NAME:-bos-web-check-$id}"; volume="$name-vol"; plainvol="$name-plain-vol"
tmp="$(mktemp -d)"
hostroot="$root"; command -v cygpath >/dev/null 2>&1 && hostroot="$(cygpath -m "$root")"
# Git Bash on Windows: Docker needs a Windows path for a bind mount and must not have its arguments rewritten.
docker() { MSYS_NO_PATHCONV=1 command docker "$@"; }; hosttmp="$tmp"; command -v cygpath >/dev/null 2>&1 && hosttmp="$(cygpath -m "$tmp")"
fails=0
ok()   { echo "PASS  $1"; }
bad()  { echo "FAIL  $1"; fails=$((fails + 1)); }
check(){ if eval "$2" >/dev/null 2>&1; then ok "$1"; else bad "$1"; fi; }
cleanup() {
  docker rm -f "$name" "$name-guard" "$name-load" "$name-plain" >/dev/null 2>&1 || true
  docker volume rm "$volume" "$plainvol" >/dev/null 2>&1 || true
  [ -n "${BOS_KEEP_IMAGE:-}" ] || docker image rm "$image" >/dev/null 2>&1 || true
  rm -rf "$tmp"
}
trap cleanup EXIT

docker info >/dev/null 2>&1 || { echo "FAIL  Docker engine is not running"; exit 2; }

# Build. No bundled apps in the context = a dev image (the verify stage says so); with them, every package is signature-checked.
extra=(); [ -n "$(ls "$root/packaging/server/bundled"/*.bosapp 2>/dev/null)" ] || extra+=(--build-arg ALLOW_NO_BUNDLED=1)
[ -z "${CHECK_LOAD:-}" ] || extra+=(--build-arg FEATURES=load)
docker build -q -f "$hostroot/packaging/server/Dockerfile" -t "$image" "${extra[@]}" "$hostroot" >/dev/null && ok "build" || { bad "build"; exit 1; }

# The owner's password goes in as a file (a Docker secret), never on a command line.
printf 'check-pw-%s\n' "$id" > "$tmp/pw"; chmod 644 "$tmp/pw"
run() { docker run -d --name "$1" -p "127.0.0.1:$port:8080" -v "$volume:/data" -v "$hosttmp/pw:/run/secrets/owner-pw:ro" \
  -e BOS_OWNER_PASSWORD_FILE=/run/secrets/owner-pw --memory "$mem" --cpus "$cpus" "$image" >/dev/null; }
run "$name"
base="http://127.0.0.1:$port"; org="Origin: $base"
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

# WEB-FIX-10: docs 4.3, a plain `docker run` (no password file) on a fresh volume: first-run mode, the setup token in the log,
# login on; the setup sets the owner's password; the same volume restarts normally with no new token.
plainrun() { docker run -d --name "$name-plain" -p "127.0.0.1:$port:8080" -v "$plainvol:/data" --memory "$mem" --cpus "$cpus" "$image" >/dev/null; }
waitup() { for _ in $(seq 1 60); do curl -fsS "$base/v1/health" >/dev/null 2>&1 && return 0; [ "$(docker inspect -f '{{.State.Running}}' "$name-plain")" = true ] || return 1; sleep 1; done; return 1; }
plainrun
check "plain docker run on a fresh volume serves" "waitup"
token="$(docker logs "$name-plain" 2>&1 | sed -n 's/.*Setup token (one use): //p' | head -1 | tr -d '\r')"
check "plain docker run prints the one-time setup token" "[ -n '$token' ]"
check "first run asks for the setup (login on)" "curl -fsS $base/v1/session | grep -q '\"setup\":true'"
check "a call before the setup is refused" "! curl -fsS -H '$org' -H 'Content-Type: application/json' -d '{\"cmd\":\"os_login_status\"}' $base/v1/call"
curl -fsS -H "$org" -H 'Content-Type: application/json' -d "{\"token\":\"$token\",\"password\":\"plain-pw-$id\"}" "$base/v1/setup" > "$tmp/setup" 2>&1 || true
check "the setup token sets the owner's password" "grep -q '\"ok\":true' '$tmp/setup'"
check "the owner signs in after the setup" "curl -fsS -H '$org' -H 'Content-Type: application/json' -d '{\"user\":\"owner\",\"password\":\"plain-pw-$id\"}' $base/v1/login | grep -q '\"csrf\"'"
docker rm -f "$name-plain" >/dev/null
plainrun
check "the same volume restarts normally" "waitup"
check "a restart prints no setup token" "! docker logs $name-plain 2>&1 | grep -q 'Setup token'"
check "a restart asks for a sign-in, not a setup" "curl -fsS $base/v1/session | grep -q '\"login\":true' && ! curl -fsS $base/v1/session | grep -q '\"setup\":true'"
docker rm -f "$name-plain" >/dev/null

if [ -n "${CHECK_LOAD:-}" ]; then
  dur="${BOS_CHECK_LOAD_DURATION:-30s}"
  docker run --name "$name-load" --no-healthcheck --entrypoint /usr/local/bin/bos-server --memory "$mem" --cpus "$cpus" "$image" load --users 5 --duration "$dur" --home /tmp/load > "$tmp/load.out" 2>&1 \
    && ok "load run $dur under $mem/$cpus: $(tail -n 1 "$tmp/load.out" | cut -c1-120)" || bad "load run $dur (see below)"
  [ "$(docker inspect -f '{{.State.OOMKilled}}' "$name-load")" = false ] || bad "load run was OOM-killed"
fi
echo "image: $image   checks failed: $fails"
[ "$fails" = 0 ]
