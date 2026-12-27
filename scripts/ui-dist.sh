#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# UNIFY-2 (docs/unify.md 3.3): build the shell page once (crates/battalion-desktop/ui/dist). `tauri::generate_context!` reads that
# folder at COMPILE time, so a plain `cargo check -p battalion-desktop` / `-p battalion-android` (or `cargo clippy --workspace`)
# fails on a clean checkout without it. `cargo tauri build` runs the same two commands itself (tauri.conf.json beforeBuildCommand);
# run this before a cargo call that does not go through the Tauri CLI. A placeholder dist is never written (it could ship).
# UNIFY-WEB-2: and the browser shell (ui/dist-web, `vite build --mode web`): the desktop's Settings > Browser access serves it (a
# dev run finds it there; the MSI carries it as web\ beside the program).
# Usage: scripts/ui-dist.sh [--if-missing]   (--if-missing: do nothing when dist/index.html and dist-web/index.html exist)
set -euo pipefail
ui="$(cd "$(dirname "$0")/.." && pwd)/crates/battalion-desktop/ui"
if [ "${1:-}" = "--if-missing" ] && [ -f "$ui/dist/index.html" ] && [ -f "$ui/dist-web/index.html" ]; then
  echo "ui-dist: $ui/dist and $ui/dist-web are there"
  exit 0
fi
pnpm --dir "$ui" install --frozen-lockfile
pnpm --dir "$ui" build
[ -f "$ui/dist/index.html" ] || { echo "ui-dist: the build wrote no dist/index.html" >&2; exit 1; }
pnpm --dir "$ui" build:web
[ -f "$ui/dist-web/index.html" ] || { echo "ui-dist: the web build wrote no dist-web/index.html" >&2; exit 1; }
echo "ui-dist: built $ui/dist and $ui/dist-web"
