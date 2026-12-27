#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# SERVER-SETUP-1: the OS bundle install.sh puts on a server: bos-server, the web shell and the bundled apps.
#
#   packaging/server/make-bundle.sh <out-dir> --image <bos-server image> [--bundled <folder>] [--version <v>]
#   packaging/server/make-bundle.sh <out-dir> --bin <linux bos-server> --ui <dist-web folder> [--bundled <folder>] [--version <v>]
#   ... --kit     a server kit: refused unless bundled/ holds every app of kit-apps.json, each with its signature (SERVER-KIT-1)
#
# --image takes them out of the bos-server image (packaging/server/Dockerfile), so the bundle and the image hold the same bytes.
# --bin/--ui take a build's outputs (cargo build --release -p battalion-server on linux-x86_64; vite build --mode web).
# Writes <out-dir>/bos-server-<version>-linux-x86_64.tar.gz and its .sha256 (the value install.sh --sha256 takes). <version>
# defaults to the workspace version (Cargo.toml). The tarball holds: VERSION, PLATFORM, bin/bos-server, ui/ (index.html at its root),
# install.sh, bundled/ (the signed .bosapp packages; empty without them). Nothing secret is in it.
# PEER-UPDATE-1: feed-entry.mjs then signs it and puts it in a latest.json, so a desktop offers it to its paired servers.
set -euo pipefail
export MSYS_NO_PATHCONV=1
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
usage() { sed -n '3,15p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2; }
out="${1:-}"; [ -n "$out" ] || usage; shift
image="" bin="" ui="" bundled="" version="" kit=0
while [ $# -gt 0 ]; do
  case "$1" in
    --image) image="$2"; shift 2 ;;
    --bin) bin="$2"; shift 2 ;;
    --ui) ui="$2"; shift 2 ;;
    --bundled) bundled="$2"; shift 2 ;;
    --version) version="$2"; shift 2 ;;
    --kit) kit=1; shift ;;
    *) usage ;;
  esac
done
{ [ -n "$image" ] && [ -z "$bin$ui" ]; } || { [ -z "$image" ] && [ -n "$bin" ] && [ -n "$ui" ]; } || usage
version="${version:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$repo/Cargo.toml" | head -n 1)}"
[ -n "$version" ] || { echo "no version" >&2; exit 2; }
mkdir -p "$out"; out="$(cd "$out" && pwd)"
work="$(mktemp -d "${TMPDIR:-/tmp}/bos-bundle.XXXXXX")"
cid=""
trap '[ -n "$cid" ] && docker rm -f "$cid" >/dev/null 2>&1; rm -rf "$work"' EXIT
hostpath() { if command -v cygpath >/dev/null 2>&1; then cygpath -m "$1"; else printf '%s' "$1"; fi; }

mkdir -p "$work/b/bin" "$work/b/bundled"
if [ -n "$image" ]; then
  cid="$(docker create "$image")"
  docker cp "$cid:/usr/local/bin/bos-server" "$(hostpath "$work/b/bin")/bos-server"
  docker cp "$cid:/usr/share/bos/ui" "$(hostpath "$work/b")/ui"
  docker cp "$cid:/usr/share/bos/bundled/." "$(hostpath "$work/b/bundled")/"
else
  cp "$bin" "$work/b/bin/bos-server"
  cp -r "$ui" "$work/b/ui"
fi
# With --image these come on top of the image's own.
if [ -n "$bundled" ]; then cp -r "$bundled/." "$work/b/bundled/"; fi
# SERVER-KIT-1: the installer of this version travels in the package, so a desktop can set up a new server with one signed file.
cp "$here/install.sh" "$work/b/install.sh"
if [ "$kit" = 1 ]; then
  for id in $(node -p 'JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")).apps.join(" ")' "$(hostpath "$here/kit-apps.json")"); do
    n=0
    for f in "$work/b/bundled/$id"-[0-9]*-linux-x86_64.bosapp; do
      [ -f "$f" ] || continue
      [ -f "$f.minisig" ] || { echo "kit: $(basename "$f") has no .minisig" >&2; exit 1; }
      n=$((n + 1))
    done
    [ "$n" = 1 ] || { echo "kit: expected one linux-x86_64 package of $id in bundled/, found $n" >&2; exit 1; }
  done
fi
rm -f "$work/b/bundled/.gitkeep"
printf '%s\n' "$version" > "$work/b/VERSION"
# PEER-UPDATE-1: what this package is for, inside what gets signed (the server checks it before it applies an update).
printf 'linux-x86_64-server\n' > "$work/b/PLATFORM"
[ -f "$work/b/ui/index.html" ] || { echo "no ui/index.html in the bundle" >&2; exit 1; }
name="bos-server-$version-linux-x86_64.tar.gz"
# Packed in a container so the modes and owners are the same on every build host (root, 0755 / 0644).
docker run --rm -v "$(hostpath "$work"):/w" debian:bookworm-slim sh -c \
  "chmod -R u=rwX,go=rX /w/b && chmod 0755 /w/b/bin/bos-server && tar --owner=0 --group=0 --numeric-owner --sort=name -czf /w/$name -C /w/b ."
cp "$work/$name" "$out/$name"
( cd "$out" && sha256sum "$name" > "$name.sha256" )
echo "bundle: $out/$name"
cat "$out/$name.sha256"
