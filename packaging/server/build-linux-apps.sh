#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# WEB-APPS-1: build and pack the linux-x86_64 part of each app the browser version (bos-server) runs, inside Docker.
#
#   packaging/server/build-linux-apps.sh <out-dir> [--list <apps.json>] [--base-url <url>] [--image <node image>] [--name <prefix>]
#
# Per app of the list (default packaging/server/linux-apps.json): its commit is exported with `git archive` (the checkout is
# only read), then in a throwaway node container: pnpm install --frozen-lockfile, pnpm build, and the OS template packer
# (templates/page-app/scripts/package.mjs) writes <out-dir>/<id>/<id>-<version>-linux-x86_64.bosapp (+ .minisig, feed.json,
# catalog-entry.json, public.key). Every package is then checked against its key (packaging/verify-minisig.mjs) and
# <out-dir>/catalog.json (schema 2) lists them all, ready for armory.sources.
#
# Signing: the key comes from the ENVIRONMENT only (BOS_APP_SIGNING_KEY, + BOS_APP_SIGNING_KEY_PASSWORD), handed to the
# container by name, never on a command line. Without it each app is signed with a THROWAWAY key: a local test only.
# --base-url is where the packages will be served (default file:///apps/, the folder a test container mounts the out dir at);
# each app's feed and packages are at <base-url><id>/.
#
# An app that links to folders of another repo (pnpm `link:../../../BattalionOS/packages/crud`) names them in `with`:
#   "with": [{ "repo": "@os", "at": "BattalionOS", "paths": ["packages/crud", "packages/app-api"], "install": ["packages/crud"] }]
# Each is exported (git archive, ref default HEAD; "@os" = this repository) beside the app's source as /w/<at>, and every
# `install` folder gets its own pnpm install before the app builds.
#
# A failed app is reported and skipped; the script exits 1 when any app failed.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
out="${1:-}"; [ -n "$out" ] || { echo "usage: $0 <out-dir> [--list f] [--base-url u] [--image i] [--name prefix]" >&2; exit 2; }
shift
list="$here/linux-apps.json"; base="file:///apps/"; image="node:22-slim"; prefix="bos-linux-apps"
while [ $# -gt 0 ]; do
  case "$1" in
    --list) list="$2"; shift 2 ;;
    --base-url) base="$2"; shift 2 ;;
    --image) image="$2"; shift 2 ;;
    --name) prefix="$2"; shift 2 ;;
    *) echo "unknown option $1" >&2; exit 2 ;;
  esac
done
case "$base" in */) ;; *) base="$base/" ;; esac
platform="linux-x86_64"

mkdir -p "$out"; out="$(cd "$out" && pwd)"
work="$(mktemp -d "${TMPDIR:-/tmp}/bos-linux-apps.XXXXXX")"
trap 'rm -rf "$work"' EXIT

# Docker on Windows (Git Bash) needs a Windows path for a bind mount; elsewhere the path is as is.
hostpath() { if command -v cygpath >/dev/null 2>&1; then cygpath -m "$1"; else printf '%s' "$1"; fi; }
export MSYS_NO_PATHCONV=1

# The list, read with node (no jq needed): one line per app, tab separated: repo, ref, dir, dist, with (JSON).
apps="$(node -e '
  const l = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")).apps || [];
  for (const a of l) console.log([a.repo, a.ref || "HEAD", a.dir || ".", a.dist || "dist-app", JSON.stringify(a.with || [])].join("\t"));
' "$(hostpath "$list")")"
[ -n "$apps" ] || { echo "$list names no app" >&2; exit 1; }

key_env=()
if [ -n "${BOS_APP_SIGNING_KEY:-}" ]; then
  key_env=(-e BOS_APP_SIGNING_KEY -e BOS_APP_SIGNING_KEY_PASSWORD)
else
  echo "No BOS_APP_SIGNING_KEY: every app is signed with a THROWAWAY key (local test only, never publish these)."
fi

failed=()
n=0
while IFS=$'\t' read -r r ref dir dist with; do
  n=$((n + 1))
  r="$(hostpath "${r/#\~/$HOME}")"
  name="$(basename "$r")${dir:+-$(basename "$dir")}"
  [ "$dir" = "." ] && name="$(basename "$r")"
  if ! git -C "$r" rev-parse --verify -q "$ref^{commit}" >/dev/null; then
    echo "FAIL $name: $r has no commit $ref"; failed+=("$name"); continue
  fi
  sha="$(git -C "$r" rev-parse --short "$ref")"
  src="$work/$n/src"; pk="$work/$n/out"; mkdir -p "$src" "$pk"
  git -C "$r" archive "$ref" | tar -x -C "$src"
  # `with`: the sibling folders, as lines of: repo, ref, at, paths (space separated), install (space separated)
  pre=""; bad=""
  while IFS=$'\t' read -r wr wref wat wpaths winst; do
    [ -n "$wr" ] || continue
    [ "$wr" = "@os" ] && wr="$repo"; wr="$(hostpath "${wr/#\~/$HOME}")"
    mkdir -p "$work/$n/$wat"
    # shellcheck disable=SC2086
    git -C "$wr" archive "$wref" $wpaths | tar -x -C "$work/$n/$wat" || { bad="$wr $wref $wpaths"; break; }
    for d in $winst; do pre="$pre cd /w/$wat/$d && npx --yes pnpm@11 install --frozen-lockfile && "; done
  done < <(node -e '
    for (const w of JSON.parse(process.argv[1])) console.log([w.repo, w.ref || "HEAD", w.at, (w.paths || []).join(" "), (w.install || []).join(" ")].join("\t"));
  ' "$with")
  [ -z "$bad" ] || { echo "FAIL $name: cannot export $bad"; failed+=("$name"); continue; }
  log="$work/$n/build.log"
  if ! docker run --rm --name "$prefix-$n-$$" "${key_env[@]}" \
      -v "$(hostpath "$work/$n"):/w" \
      -v "$(hostpath "$repo/templates/page-app/scripts"):/pack:ro" \
      -w "/w/src/$dir" "$image" \
      sh -c "set -e; ${pre} cd /w/src/$dir && npx --yes pnpm@11 install --frozen-lockfile; npx --yes pnpm@11 build; \
             node /pack/package.mjs --app '$dist' --out /w/out --platforms $platform" >"$log" 2>&1; then
    echo "FAIL $name ($sha): build or pack failed; last lines:"; tail -n 15 "$log"; failed+=("$name"); continue
  fi
  id="$(node -e 'console.log(JSON.parse(require("fs").readFileSync(process.argv[1],"utf8")).id)' "$(hostpath "$pk/catalog-entry.json")")"
  # The packer wrote container paths into the feed; point them at where the packages will be served.
  node -e '
    const fs = require("fs"), [dir, base] = process.argv.slice(1);
    const f = JSON.parse(fs.readFileSync(dir + "/feed.json", "utf8"));
    for (const p of Object.values(f.platforms)) p.url = base + p.url.split("/").pop();
    fs.writeFileSync(dir + "/feed.json", JSON.stringify(f, null, 2) + "\n");
    const e = JSON.parse(fs.readFileSync(dir + "/catalog-entry.json", "utf8"));
    e.channels = Object.fromEntries(Object.keys(e.channels).map((c) => [c, base + "feed.json"]));
    fs.writeFileSync(dir + "/catalog-entry.json", JSON.stringify(e, null, 2) + "\n");
  ' "$(hostpath "$pk")" "$base$id/"
  pkg="$(ls "$pk"/*-"$platform".bosapp)"
  if ! node "$(hostpath "$repo/packaging/verify-minisig.mjs")" "$(hostpath "$pkg")" "$(cat "$pk/public.key")" >/dev/null; then
    echo "FAIL $name: $(basename "$pkg") does not verify against its key"; failed+=("$name"); continue
  fi
  rm -rf "${out:?}/$id"; mkdir -p "$out/$id"; cp "$pk"/* "$out/$id/"
  echo "ok   $id ($name @ $sha): $(basename "$pkg"), signature verified"
done <<<"$apps"

# catalog.json: every app packed so far in the out dir (an app that failed this run keeps its last good package out).
node -e '
  const fs = require("fs"), path = require("path"), out = process.argv[1];
  const apps = fs.readdirSync(out).filter((d) => fs.existsSync(path.join(out, d, "catalog-entry.json"))).sort()
    .map((d) => JSON.parse(fs.readFileSync(path.join(out, d, "catalog-entry.json"), "utf8")));
  fs.writeFileSync(path.join(out, "catalog.json"), JSON.stringify({ schema: 2, apps }, null, 2) + "\n");
  console.log("catalog.json: " + apps.map((a) => a.id).join(", "));
' "$(hostpath "$out")"

if [ ${#failed[@]} -gt 0 ]; then echo "failed: ${failed[*]}"; exit 1; fi
