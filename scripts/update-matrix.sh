#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# UPDATE-CHANNELS-2 (Infantry ticket 0a90a84e): the update matrix. Runs every `matrix_` cell test (desktop OS, phone OS, apps x
# stable / prerelease / nightly / local) and prints PASS / FAIL per cell, then a summary; exits 1 when any cell fails.
# Results: target/update-matrix.json. CI runs it on every push (.github/workflows/update-matrix.yml); run it on every OS build.
#
# Isolation (the OS-TEST-ISOLATION-1 lesson): every cell runs in a throwaway home (TestDir, removed on drop) with file:// and
# loopback feeds. Nothing here runs an installer (no Windows Installer run, no MSI, no APK install), reads the owner's BattalionOS home or
# talks to a real feed; the guard cell `matrix_isolation_*` fails the run if that ever changes. BATTALION_*, INFANTRY_* and
# AGENTHQ_* are removed from the environment first, so a shell started inside a BattalionOS session cannot leak its home in.
#
# Usage: scripts/update-matrix.sh [--armory <battalionos-armory checkout>]   (the Armory's UI cells: pnpm vitest, optional)
set -uo pipefail
cd "$(dirname "$0")/.."
armory=""
[ "${1:-}" = --armory ] && armory="${2:-}"
for v in $(env | sed -n 's/^\(\(BATTALION\|INFANTRY\|AGENTHQ\)_[A-Za-z0-9_]*\)=.*/\1/p'); do unset "$v"; done
mkdir -p target
log=target/update-matrix.log
bash scripts/version-code.sh --test > "$log" 2>&1; vc=$?
cargo test -p battalion-host --test update_matrix --test armory --test pc_source -- matrix_ --test-threads 4 >> "$log" 2>&1
cargo test -p battalion-desktop --lib osupdate >> "$log" 2>&1
ui=-1
if [ -n "$armory" ]; then (cd "$armory" && pnpm vitest run test/updateChannels2.test.tsx) >> "$log" 2>&1; ui=$?; fi
pass=0; fail=0; json="["
while read -r name result; do
  case "$result" in ok) r=PASS; pass=$((pass+1)) ;; *) r=FAIL; fail=$((fail+1)) ;; esac
  printf '%-4s %s\n' "$r" "$name"
  json="$json{\"cell\":\"$name\",\"result\":\"$r\"},"
done < <(sed -n 's/^test \(matrix_[a-z0-9_]*\) \.\.\. \([A-Za-z]*\).*/\1 \2/p' "$log" | sort -u)
[ $vc -eq 0 ] && { echo "PASS version_code_rule"; pass=$((pass+1)); } || { echo "FAIL version_code_rule"; fail=$((fail+1)); }
if [ $ui -eq 0 ]; then echo "PASS armory_ui_check_now_last_checked_refused"; pass=$((pass+1)); elif [ $ui -gt 0 ]; then echo "FAIL armory_ui_check_now_last_checked_refused"; fail=$((fail+1)); fi
echo "${json%,}]" > target/update-matrix.json
cells=$(grep -c '^test matrix_' "$log" || true)
if [ "$cells" -eq 0 ]; then echo "FAIL no matrix cell ran (see $log)"; fail=$((fail+1)); fi
echo "update matrix: $pass PASS, $fail FAIL (log: $log)"
[ $fail -eq 0 ]
