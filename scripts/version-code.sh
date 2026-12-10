#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# UPDATE-CHANNELS-2: the Android versionCode of a BattalionOS version (docs/versions.md), the same rule as
# battalion-host osupdate.rs `version_code`:  major*1000000 + minor*10000 + patch*100 + N,  N = 1..98 for X.Y.Z-dev.N, 99 for X.Y.Z.
# Usage: scripts/version-code.sh 0.1.27-dev.1   -> 12701
#        scripts/version-code.sh --test          -> checks the rule
set -euo pipefail
code() {
  local v="$1"
  [[ "$v" =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)(-dev\.([0-9]+))?$ ]] || { echo "version '$v' is not X.Y.Z or X.Y.Z-dev.N" >&2; return 1; }
  local ma=$((10#${BASH_REMATCH[1]})) mi=$((10#${BASH_REMATCH[2]})) pa=$((10#${BASH_REMATCH[3]})) n=99
  if [ -n "${BASH_REMATCH[5]}" ]; then n=$((10#${BASH_REMATCH[5]})); fi
  (( mi < 100 && pa < 100 )) || { echo "minor and patch must be below 100" >&2; return 1; }
  (( n >= 1 && n <= 99 )) && { [ -z "${BASH_REMATCH[5]}" ] || (( n <= 98 )); } || { echo "dev.N must be 1..98" >&2; return 1; }
  echo $(( ma*1000000 + mi*10000 + pa*100 + n ))
}
if [ "${1:-}" = --test ]; then
  for c in "0.1.27-dev.1 12701" "0.1.27-dev.2 12702" "0.1.27 12799" "0.1.28-dev.1 12801" "1.2.3 1020399"; do
    set -- $c; got=$(code "$1"); [ "$got" = "$2" ] || { echo "FAIL $1 -> $got (want $2)"; exit 1; }
  done
  ! code 0.1.27-dev.99 2>/dev/null && ! code 0.100.0 2>/dev/null && ! code 0.1.27-rc 2>/dev/null || { echo "FAIL a bad version was accepted"; exit 1; }
  echo "version-code: PASS"; exit 0
fi
code "${1:?usage: version-code.sh <version>}"
