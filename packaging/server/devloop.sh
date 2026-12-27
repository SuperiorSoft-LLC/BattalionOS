#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# DEV-LOOP-1: test a change by swapping ONLY the changed piece into ONE long-lived test server. Never rebuild the whole image.
#
#   packaging/server/devloop.sh up               start the shared test server once (container devloop-bos, http://127.0.0.1:8820)
#   packaging/server/devloop.sh ui               build the shell UI (dist-web) of THIS checkout and copy it into the server's web root
#   packaging/server/devloop.sh core             build bos-server of THIS checkout for linux (cached builder) and swap the binary;
#                                                only the process restarts, the container and its volume stay
#   packaging/server/devloop.sh module <id>      build modules/<id> (wasm), sign it with the dev key, drop it in; the running OS
#                                                swaps it in live (needs one `core` first: the image's binary loads no module)
#   packaging/server/devloop.sh app <file.bosapp> install one app package through the Armory (os_install_from_folder), live
#   packaging/server/devloop.sh status           what serves: container, binary, health, module versions
#   (an update)                                  PEER-UPDATE-1: a container made by this `up` also takes a signed BattalionOS update from a
#                                                paired desktop, as an install.sh server does; `core` goes back to your build
#   packaging/server/devloop.sh down             stop and remove the container (the volume and the caches stay)
#
# The server is the existing dev image (DEVLOOP_IMAGE, default setup1-bos-server:dev: OS + shell UI + the six apps, signed with
# the dev key) on its own volume (devloop-bos-data). Apps come from the cache (DEVLOOP_APPS, the packages build-linux-apps.sh
# wrote; never rebuilt here). The owner's password is a random one written once to $DEVLOOP_STATE/owner-password (never printed);
# sign in as `owner` with it. Every step prints how long it took. Foreground only.
#
# Environment (all optional):
#   DEVLOOP_NAME (devloop-bos)  DEVLOOP_PORT (8820)  DEVLOOP_IMAGE (setup1-bos-server:dev)
#   DEVLOOP_STATE (<checkout>/.qa-build/devloop: web root, packages, binary hand-off, module builds)
#   DEVLOOP_APPS  (<checkout>/.qa-build/linux-apps-cache)
#   DEVLOOP_KEY   (~/.bos-dev/weblive-dev.key: the dev signing key the image trusts; read from the file, never printed)
#   DEVLOOP_RUST_IMAGE (rust:1-bookworm: the builder; the same Debian as the image's runtime)
set -euo pipefail
export MSYS_NO_PATHCONV=1

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
hostpath() { if command -v cygpath >/dev/null 2>&1; then cygpath -m "$1"; else printf '%s' "$1"; fi; }

NAME="${DEVLOOP_NAME:-devloop-bos}"
PORT="${DEVLOOP_PORT:-8820}"
IMAGE="${DEVLOOP_IMAGE:-setup1-bos-server:dev}"
STATE="${DEVLOOP_STATE:-$(hostpath "$repo")/.qa-build/devloop}"
APPS="${DEVLOOP_APPS:-$(hostpath "$repo")/.qa-build/linux-apps-cache}"
KEY="${DEVLOOP_KEY:-$HOME/.bos-dev/weblive-dev.key}"
RUST_IMAGE="${DEVLOOP_RUST_IMAGE:-rust:1-bookworm}"
BUILDER="$NAME-builder"
VOLUME="$NAME-data"
URL="http://127.0.0.1:$PORT"
case "$STATE" in [Dd]:*|/d/*) echo "refusing DEVLOOP_STATE on the D: drive" >&2; exit 2 ;; esac

t0=0
step() { t0=$(date +%s); echo "== $*"; }
took() { echo "== $1: $(( $(date +%s) - t0 ))s"; }
die() { echo "devloop: $*" >&2; exit 1; }
running() { [ "$(docker inspect -f '{{.State.Running}}' "$NAME" 2>/dev/null || true)" = "true" ]; }
need_running() { running || die "$NAME is not running: run '$0 up' first"; }

# Wait until /v1/health answers (bounded).
wait_health() {
  local i
  for i in $(seq 1 "${1:-90}"); do
    if curl -fsS -m 3 "$URL/v1/health" >/dev/null 2>&1; then return 0; fi
    sleep 1
  done
  docker logs --tail 20 "$NAME" >&2 || true
  die "$URL/v1/health did not answer"
}

# The dev key's public key as tauri.conf.json holds it (base64 of the .pub text). Only the public half is printed.
dev_pubkey() {
  [ -f "$KEY" ] || die "no dev key at $KEY (set DEVLOOP_KEY)"
  node -e '
    const fs = require("fs");
    const line = fs.readFileSync(process.argv[1], "utf8").split(/\r?\n/).map((l) => l.trim()).filter((l) => l && !l.startsWith("untrusted comment:"))[0];
    const b = Buffer.from(line, "base64");
    if (b.length !== 158 || b.subarray(0, 4).toString("latin1") !== "Ed\0\0") throw new Error("not a minisign key without a password");
    const id = b.subarray(54, 62), pk = b.subarray(94, 126);
    const pub = "untrusted comment: minisign public key: " + Buffer.from(id).reverse().toString("hex").toUpperCase() + "\n" + Buffer.concat([Buffer.from("Ed"), id, pk]).toString("base64") + "\n";
    process.stdout.write(Buffer.from(pub).toString("base64"));
  ' "$(hostpath "$KEY")"
}

cmd_up() {
  step "up"
  if running; then echo "$NAME already runs at $URL"; took up; return; fi
  if docker inspect "$NAME" >/dev/null 2>&1; then docker start "$NAME" >/dev/null; wait_health; echo "$NAME started again at $URL"; took up; return; fi
  docker image inspect "$IMAGE" >/dev/null 2>&1 || die "no image $IMAGE (DEVLOOP_IMAGE): build one once with build-dev-image.sh --apps $APPS"
  ls "$APPS"/*.bosapp >/dev/null 2>&1 || die "no packages in $APPS"
  mkdir -p "$STATE/web" "$STATE/bundled" "$STATE/run"
  # The web root starts as the image's own UI; `ui` replaces it.
  if [ -z "$(ls -A "$STATE/web")" ]; then
    local c; c="$(docker create "$IMAGE")"
    docker cp "$c:/usr/share/bos/ui/." "$(hostpath "$STATE/web")" >/dev/null
    docker rm "$c" >/dev/null
  fi
  cp "$APPS"/*.bosapp "$APPS"/*.bosapp.minisig "$STATE/bundled/"
  # The owner's password: random, once, never printed.
  if [ ! -s "$STATE/run/owner-password" ]; then
    node -e 'require("fs").writeFileSync(process.argv[1], require("crypto").randomBytes(18).toString("base64url") + "\n", { mode: 0o600 })' "$(hostpath "$STATE/run/owner-password")"
  fi
  # What the server runs: the image's entrypoint arguments, under a loop so `core` can restart the process alone.
  # The loop: the process `core` swapped in (/tmp/devloop/bos-server) wins over the image's; `kill <pid>` restarts only it.
  # PEER-UPDATE-1: /tmp/devloop/os is laid out as install.sh lays out /opt/bos (<version>/, current), seeded from what serves; a second
  # loop runs the apply step when a paired computer sent an update (and once at start, to undo one that was cut short). `hold` keeps
  # the server stopped meanwhile. A server without the step (an older binary) says it cannot be updated this way.
  local loop='D=/tmp/devloop; P=$D/os; mkdir -p $P/update; rm -f $D/hold
trap '"'"'kill $(cat $D/pid) 2>/dev/null; exit 0'"'"' TERM INT
own() { b=/usr/local/bin/bos-server; [ -x $D/bos-server ] && b=$D/bos-server; echo $b; }
can() { "$1" --help 2>/dev/null | grep -q update-apply; }
seed() { [ -e $P/current ] && return; mkdir -p $P/0.0.0/bin && ln -sf "$(own)" $P/0.0.0/bin/bos-server && ln -sfn /usr/share/bos/ui $P/0.0.0/ui && ln -sfn /usr/share/bos/bundled $P/0.0.0/bundled && echo 0.0.0 > $P/0.0.0/VERSION && ln -sfn 0.0.0 $P/current; }
( while :; do
    if can $P/current/bin/bos-server && { [ -f $BATTALION_HOME/staging/peer-update/request.json ] || [ -f $P/update/journal.json ]; }; then
      # Your own build has no VERSION file: the mark it left on its data says what it is.
      grep -hoE -m1 "[0-9]+\.[0-9]+\.[0-9]+[-A-Za-z0-9.]*" $BATTALION_HOME/state/home-version > $P/0.0.0/VERSION.new 2>/dev/null && mv $P/0.0.0/VERSION.new $P/0.0.0/VERSION
      $P/current/bin/bos-server update-apply --home $BATTALION_HOME --prefix $P --health http://127.0.0.1:8080/v1/health --stop "touch $D/hold; kill \$(cat $D/pid) 2>/dev/null; while kill -0 \$(cat $D/pid) 2>/dev/null; do sleep 0.2; done" --start "rm -f $D/hold"
    fi; sleep 1
  done ) &
while :; do
  while [ -e $D/hold ]; do sleep 0.2; done
  seed; b=$P/current/bin/bos-server; unset BOS_UPDATE_DIR; can $b && export BOS_UPDATE_DIR=$P/update
  $b --listen 0.0.0.0:8080 --web-root $P/current/ui --bundled $P/current/bundled --first-run & echo $! > $D/pid
  wait $!; echo "devloop: bos-server ended ($?); starting it again"; sleep 1
done'
  docker run -d --name "$NAME" --restart unless-stopped \
    -p "127.0.0.1:$PORT:8080" \
    -v "$VOLUME:/data" \
    -v "$(hostpath "$STATE/web"):/usr/share/bos/ui:ro" \
    -v "$(hostpath "$STATE/bundled"):/usr/share/bos/bundled:ro" \
    -v "$(hostpath "$STATE/run/owner-password"):/run/devloop/owner-password:ro" \
    -e BOS_OWNER_PASSWORD_FILE=/run/devloop/owner-password \
    --entrypoint /usr/bin/tini "$IMAGE" -- sh -c "$loop" >/dev/null
  wait_health 120
  echo "$NAME serves $URL (sign in as owner; password in $STATE/run/owner-password)"
  took up
}

cmd_ui() {
  need_running
  step "ui: build dist-web"
  local ui="$repo/crates/battalion-desktop/ui"
  ( cd "$ui" && { [ -d node_modules ] || pnpm install --frozen-lockfile --reporter=silent; } && pnpm exec vite build --mode web --logLevel warn )
  took "ui build"
  step "ui: copy into the web root"
  [ -f "$ui/dist-web/index.html" ] || die "no dist-web/index.html"
  mkdir -p "$STATE/web"
  # Same folder (the bind mount), contents replaced: reload the page to see it.
  find "$STATE/web" -mindepth 1 -delete
  cp -r "$ui/dist-web/." "$STATE/web/"
  took "ui copy"
}

ensure_builder() {
  if [ "$(docker inspect -f '{{.State.Running}}' "$BUILDER" 2>/dev/null || true)" != "true" ]; then
    docker rm -f "$BUILDER" >/dev/null 2>&1 || true
    docker run -d --name "$BUILDER" \
      -v "$NAME-cargo-registry:/usr/local/cargo/registry" -v "$NAME-cargo-git:/usr/local/cargo/git" -v "$NAME-target:/work/target" \
      "$RUST_IMAGE" sleep infinity >/dev/null
  fi
}

cmd_core() {
  need_running
  local pub; pub="$(dev_pubkey)"
  step "core: send the sources to the builder"
  ensure_builder
  # Tracked and new files of this checkout (not ignored), modification times kept, so cargo rebuilds only what changed.
  ( cd "$repo" && git ls-files -co --exclude-standard -z | tar --null --ignore-failed-read -T - -cf - 2>/dev/null ) |
    docker exec -i "$BUILDER" sh -c 'rm -rf /work/src && mkdir -p /work/src && tar -xf - -C /work/src'
  # The image trusts the dev key as the OS key: the binary must too (the same edit build-dev-image.sh makes), mtime kept.
  docker exec -e PUB="$pub" "$BUILDER" sh -c 'f=/work/src/crates/battalion-desktop/tauri.conf.json; m=$(stat -c %Y $f); sed -i -E "s|(\"pubkey\": *\")[^\"]*\"|\1$PUB\"|" $f; touch -d @$m $f; grep -q "$PUB" $f'
  took "core sources"
  step "core: cargo build (linux, release, feature wasm)"
  docker exec -w /work/src -e CARGO_TARGET_DIR=/work/target "$BUILDER" cargo build --release -p battalion-server --locked --features wasm --quiet
  took "core build"
  step "core: swap the binary and restart the process"
  mkdir -p "$STATE/run"
  docker cp "$BUILDER:/work/target/release/bos-server" "$(hostpath "$STATE/run/bos-server")" >/dev/null
  docker cp "$(hostpath "$STATE/run/bos-server")" "$NAME:/tmp/devloop/bos-server.new" >/dev/null
  docker exec -u 0 "$NAME" sh -c 'chmod 755 /tmp/devloop/bos-server.new && mv -f /tmp/devloop/bos-server.new /tmp/devloop/bos-server && rm -f /tmp/devloop/os/current && kill $(cat /tmp/devloop/pid)'
  sleep 1
  wait_health 60
  took "core swap"
}

cmd_module() {
  local id="${1:-}"; [ -n "$id" ] || die "usage: $0 module <id> (one of: $(ls "$repo/modules" | tr '\n' ' '))"
  local src="$repo/modules/$id"; [ -f "$src/module.json" ] || die "no module $src"
  need_running
  step "module $id: build (wasm32)"
  local target="$STATE/modules-target/$id"
  ( cd "$src" && CARGO_TARGET_DIR="$(hostpath "$target")" cargo build --release --target wasm32-unknown-unknown --quiet )
  local wasm; wasm="$(ls "$target"/wasm32-unknown-unknown/release/*.wasm | head -1)"
  [ -f "$wasm" ] || die "no .wasm built"
  took "module build"
  step "module $id: sign and drop in"
  # A new version each time: the watcher swaps in only a version newer than the one serving.
  local have; have="$(docker exec "$NAME" sh -c "ls /data/modules/$id 2>/dev/null | grep -E '^[0-9]+\.[0-9]+\.[0-9]+\$'" || true)"
  local version; version="$(node -e '
    const base = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")).version;
    const all = [base, ...process.argv.slice(2)].map((v) => v.split(".").map(Number));
    all.sort((a, b) => a[0] - b[0] || a[1] - b[1] || a[2] - b[2]);
    const m = all[all.length - 1]; console.log(`${m[0]}.${m[1]}.${m[2] + 1}`);
  ' "$(hostpath "$src/module.json")" $have)"
  local stage="$STATE/run/module-$id"
  rm -rf "$stage"; mkdir -p "$stage"
  cp "$wasm" "$stage/module.wasm"
  node -e '
    const fs = require("fs"); const m = JSON.parse(fs.readFileSync(process.argv[1], "utf8")); m.version = process.argv[2];
    fs.writeFileSync(process.argv[3], JSON.stringify(m));
  ' "$(hostpath "$src/module.json")" "$version" "$(hostpath "$stage/module.json")"
  node "$(hostpath "$repo/scripts/local-repo/sign-file.mjs")" "$(hostpath "$stage/module.wasm")" "$(hostpath "$KEY")" >/dev/null
  # Staged in a dot-folder (never read as a version), then ONE rename: the watcher sees the folder only when it is complete.
  local tmp=".stage-$(date +%s)" since; since="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  docker exec "$NAME" mkdir -p "/data/modules/$id"
  docker cp "$(hostpath "$stage")" "$NAME:/data/modules/$id/$tmp" >/dev/null
  docker exec -u 0 "$NAME" sh -c "chown -R bos:bos /data/modules/$id/$tmp && mv /data/modules/$id/$tmp /data/modules/$id/$version"
  took "module drop-in"
  step "module $id: wait for the live swap to $version"
  local i line=""
  for i in $(seq 1 60); do
    line="$(docker logs --since "$since" "$NAME" 2>&1 | grep -F "modules: $id $version:" | tail -1 || true)"
    [ -n "$line" ] && break
    sleep 1
  done
  [ -n "$line" ] || die "no swap line for $id $version in the server log after 60s (is the binary from '$0 core'? modules.watchMs 0?)"
  echo "$line"
  case "$line" in *serving*) ;; *) die "$id $version was not loaded" ;; esac
  took "module swap"
}

cmd_app() {
  local pkg="${1:-}"; [ -f "$pkg" ] || die "usage: $0 app <file.bosapp> (its .minisig beside it)"
  need_running
  step "app: install $(basename "$pkg")"
  local name; name="$(basename "$pkg")"
  # Into the owner's Files (the only paths a network caller may name), then the Armory installs it from there.
  local call=(node "$(hostpath "$here/devloop-call.mjs")" "$URL" "$(hostpath "$STATE/run/owner-password")")
  local files; files="$("${call[@]}" os_fs_info | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>process.stdout.write(JSON.parse(s).root||""))')"
  [ -n "$files" ] || die "the server did not name the owner's Files root (os_fs_info)"
  # One folder per package: the package, its .minisig, and the key it is signed with (public.key: the package's own beside it,
  # else the dev key's, the one the image trusts as the OS publisher).
  local sub="devloop/${name%.bosapp}" stage="$STATE/run/app"
  rm -rf "$stage"; mkdir -p "$stage"
  cp "$pkg" "$stage/"; [ -f "$pkg.minisig" ] && cp "$pkg.minisig" "$stage/"
  if [ -f "$(dirname "$pkg")/public.key" ]; then cp "$(dirname "$pkg")/public.key" "$stage/"; else dev_pubkey | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>process.stdout.write(Buffer.from(s,"base64").toString()))' > "$stage/public.key"; fi
  docker exec "$NAME" mkdir -p "$files/devloop"
  docker exec -u 0 "$NAME" rm -rf "$files/$sub"
  docker cp "$(hostpath "$stage")" "$NAME:$files/$sub" >/dev/null
  docker exec -u 0 "$NAME" chown -R bos:bos "$files/devloop"
  local out; out="$("${call[@]}" os_install_from_folder "{\"path\":\"$sub/$name\",\"file\":true}")" || die "$out"
  # A confirm the UI would show ("signed with a key this OS does not know", "replaces the catalog version") is answered yes once:
  # on this dev server the worker built the package. The message is printed.
  if printf '%s' "$out" | grep -q '"confirm"'; then
    echo "confirmed: $(printf '%s' "$out" | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>process.stdout.write(JSON.parse(s).message||""))')"
    out="$("${call[@]}" os_install_from_folder "{\"path\":\"$sub/$name\",\"file\":true,\"allowUnsigned\":true,\"replaceCatalog\":true}")" || die "$out"
  fi
  echo "$out"
  printf '%s' "$out" | grep -q '"ok":true' || die "not installed"
  took "app"
}

cmd_status() {
  running || { echo "$NAME is not running"; return; }
  echo "container: $NAME ($IMAGE) at $URL, volume $VOLUME"
  docker exec "$NAME" sh -c '[ -x /tmp/devloop/bos-server ] && echo "binary: swapped by core ($(stat -c %y /tmp/devloop/bos-server | cut -d. -f1))" || echo "binary: the image'"'"'s"'
  curl -fsS "$URL/v1/health" && echo
  docker exec "$NAME" sh -c 'for d in /data/modules/*/; do [ -d "$d" ] && echo "module $(basename $d): $(ls $d | grep -v "^\." | tr "\n" " ")"; done' 2>/dev/null || true
}

cmd_down() {
  step "down"
  docker rm -f "$NAME" >/dev/null 2>&1 || true
  docker rm -f "$BUILDER" >/dev/null 2>&1 || true
  echo "removed $NAME and $BUILDER (volume $VOLUME and the cargo caches stay)"
  took down
}

sub="${1:-}"; shift || true
case "$sub" in
  up) cmd_up ;;
  ui) cmd_ui ;;
  core) cmd_core ;;
  module) cmd_module "$@" ;;
  app) cmd_app "$@" ;;
  status) cmd_status ;;
  down) cmd_down ;;
  *) sed -n '3,14p' "$0" | sed 's/^# \{0,1\}//'; exit 2 ;;
esac
