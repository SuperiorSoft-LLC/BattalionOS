#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# WEB-LIVE-1: a DEV bos-server image that carries every app of linux-apps.json, installed at its first start.
#
#   packaging/server/build-dev-image.sh --new-key <file>                     write a new dev signing key (no password), then stop
#   packaging/server/build-dev-image.sh <tag> [--list <apps.json>] [--image <node image>]
#   packaging/server/build-dev-image.sh <tag> --apps <dir>                    the packages build-linux-apps.sh already wrote to <dir>
#
# The real OS key is CI only, so a dev image trusts a LOCAL dev key instead: the key comes from the environment only
# (BOS_APP_SIGNING_KEY: the text of the key file; pass it by name, never on a command line). Then:
#   1. a throwaway build context: `git archive HEAD` of this repository (the checkout is only read);
#   2. build-linux-apps.sh builds and signs every app of the list with that key, and its packages go in the context's
#      packaging/server/bundled/ (bos-server --bundled installs every package there at each start, not only the two of
#      packaging/bundled-apps.json);
#   3. the context's crates/battalion-desktop/tauri.conf.json names the dev key's public key, so the server trusts it as the
#      OS publisher key (the Armory holds armory.manage) and the image's verify stage checks the packages against it;
#   4. docker build of packaging/server/Dockerfile in that context.
# Never publish such an image or its packages: they are signed with a key no one else trusts. The repository is not changed.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
hostpath() { if command -v cygpath >/dev/null 2>&1; then cygpath -m "$1"; else printf '%s' "$1"; fi; }
export MSYS_NO_PATHCONV=1

if [ "${1:-}" = "--new-key" ]; then
  f="${2:-}"; [ -n "$f" ] || { echo "usage: $0 --new-key <file>" >&2; exit 2; }
  [ ! -e "$f" ] || { echo "$f exists; not overwritten" >&2; exit 1; }
  # A minisign Ed25519 secret key without a password ("Ed", kdf none, "B2", salt, ops, mem, keynum, sk, checksum). Only the
  # public line is printed. The checksum is left zero: the OS packer (minisign.mjs) does not read it.
  node -e '
    const c = require("crypto"), fs = require("fs");
    const { privateKey, publicKey } = c.generateKeyPairSync("ed25519");
    const seed = privateKey.export({ format: "der", type: "pkcs8" }).subarray(-32);
    const pk = publicKey.export({ format: "der", type: "spki" }).subarray(-32);
    const id = c.randomBytes(8), n = Buffer.alloc(8);
    const b = Buffer.concat([Buffer.from("Ed"), Buffer.alloc(2), Buffer.from("B2"), Buffer.alloc(32), n, n, id, seed, pk, Buffer.alloc(32)]);
    fs.writeFileSync(process.argv[1], "untrusted comment: BattalionOS DEV key (never publish with it)\n" + b.toString("base64") + "\n", { mode: 0o600 });
    console.log("new dev key; public: " + Buffer.concat([Buffer.from("Ed"), id, pk]).toString("base64"));
  ' "$(hostpath "$f")"
  exit 0
fi

tag="${1:-}"; [ -n "$tag" ] || { echo "usage: $0 <tag> [--list f] [--image i] | --new-key <file>" >&2; exit 2; }
shift
extra=(); apps=""
while [ $# -gt 0 ]; do
  case "$1" in
    --list|--image) extra+=("$1" "$2"); shift 2 ;;
    --apps) apps="$2"; shift 2 ;;
    *) echo "unknown option $1" >&2; exit 2 ;;
  esac
done
[ -n "${BOS_APP_SIGNING_KEY:-}" ] || { echo "set BOS_APP_SIGNING_KEY to the dev key's text (make one with --new-key)" >&2; exit 2; }

ctx="$(mktemp -d "${TMPDIR:-/tmp}/bos-dev-image.XXXXXX")"
trap 'rm -rf "$ctx"' EXIT
git -C "$(hostpath "$repo")" archive HEAD | tar -x -C "$ctx"

# --apps: packages built before (a long list may not fit one run); they must be signed with the same key (the image's verify stage checks each against it).
if [ -z "$apps" ]; then
  apps="$ctx/apps-out"
  "$here/build-linux-apps.sh" "$apps" --base-url "file:///usr/share/bos/bundled/" --name bos-dev-image "${extra[@]}"
fi
mkdir -p "$ctx/packaging/server/bundled"
cp "$apps"/*/*-linux-x86_64.bosapp "$apps"/*/*-linux-x86_64.bosapp.minisig "$ctx/packaging/server/bundled/"
rm -rf "$ctx/apps-out"

# The dev key's public key as tauri.conf.json holds it: the base64 of the .pub text.
node -e '
  const fs = require("fs"), c = require("crypto");
  const line = process.env.BOS_APP_SIGNING_KEY.split(/\r?\n/).map((l) => l.trim()).filter((l) => l && !l.startsWith("untrusted comment:"))[0];
  const b = Buffer.from(line, "base64");
  if (b.length !== 158 || b.subarray(0, 4).toString("latin1") !== "Ed\0\0") throw new Error("BOS_APP_SIGNING_KEY: not a minisign key without a password");
  const id = b.subarray(54, 62), pk = b.subarray(94, 126);
  const pub = "untrusted comment: minisign public key: " + Buffer.from(id).reverse().toString("hex").toUpperCase() + "\n" + Buffer.concat([Buffer.from("Ed"), id, pk]).toString("base64") + "\n";
  const f = process.argv[1], conf = JSON.parse(fs.readFileSync(f, "utf8"));
  conf.plugins.updater.pubkey = Buffer.from(pub).toString("base64");
  fs.writeFileSync(f, JSON.stringify(conf, null, 2) + "\n");
' "$(hostpath "$ctx/crates/battalion-desktop/tauri.conf.json")"

echo "bundled: $(cd "$ctx/packaging/server/bundled" && ls *.bosapp | tr '\n' ' ')"
docker build -f "$(hostpath "$ctx/packaging/server/Dockerfile")" -t "$tag" "$(hostpath "$ctx")"
echo "built $tag (DEV: trusts a local key; never publish it)"
