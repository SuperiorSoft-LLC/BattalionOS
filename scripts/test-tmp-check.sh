#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# TEST-HYGIENE-1: prove a test run leaves nothing behind in its temp dir.
#
# Runs `cargo test` (default: the whole workspace; pass other cargo test arguments to narrow it) with TMP, TEMP and
# TMPDIR pointed at a fresh empty folder, then lists what the run left there. Exit 0: nothing left (the folder is
# removed). Exit 1: the leftovers are listed and kept for inspection; nothing is ever deleted but that empty folder.
# Exit 2: cargo test itself failed (leftovers are still listed).
#
#   scripts/test-tmp-check.sh                          # whole workspace
#   scripts/test-tmp-check.sh -p battalion-host        # one crate
#   TEST_TMP_BASE=D:/bos-tmp scripts/test-tmp-check.sh # where the fresh folder is made (default: the current TMP)
#
# The base folder should be on a disk with room (the DISK RULE: D: on the owner's PC).
set -u

base="${TEST_TMP_BASE:-${TMPDIR:-${TMP:-/tmp}}}"
mkdir -p "$base" || { echo "test-tmp-check: cannot make $base" >&2; exit 2; }
run_tmp="$(mktemp -d "$base/test-tmp-check-XXXXXX")" || { echo "test-tmp-check: cannot make a folder in $base" >&2; exit 2; }
# Windows programs want a Windows path; Git Bash's cygpath gives one, elsewhere the path is used as it is.
if command -v cygpath >/dev/null 2>&1; then tmp_native="$(cygpath -w "$run_tmp")"; else tmp_native="$run_tmp"; fi
echo "test-tmp-check: TMP=TEMP=TMPDIR=$tmp_native"

if [ "$#" -eq 0 ]; then set -- --workspace; fi
TMP="$tmp_native" TEMP="$tmp_native" TMPDIR="$tmp_native" cargo test "$@"
cargo_status=$?
status=0

# What the run left: every entry with its size, and how many are bos-* (the incident's name).
left="$(find "$run_tmp" -mindepth 1 -maxdepth 1 2>/dev/null | sort)"
bos="$(printf '%s\n' "$left" | grep -E '/bos-[^/]*$' || true)"
if [ -z "$left" ]; then
  rmdir "$run_tmp"
  echo "test-tmp-check: PASS: the run left nothing in its temp dir"
else
  echo "test-tmp-check: FAIL: the run left $(printf '%s\n' "$left" | wc -l | tr -d ' ') entries ($(printf '%s' "$bos" | grep -c . || true) bos-*) in $tmp_native:"
  printf '%s\n' "$left" | head -50 | while read -r p; do echo "  $(du -sh "$p" 2>/dev/null | cut -f1)  ${p##*/}"; done
  status=1
fi
if [ "$cargo_status" -ne 0 ]; then echo "test-tmp-check: cargo test exited $cargo_status"; status=2; fi
exit "$status"
