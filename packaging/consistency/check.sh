#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# CONSIST-1: the consistency check (desktop, browser, phone). All options pass through to check.mjs; docs/consistency.md.
#   packaging/consistency/check.sh [--no-phone] [--no-desktop] [--no-browser] [--no-guards] [--no-windows] [--apk <file>] ...
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec node "$here/check.mjs" "$@"
