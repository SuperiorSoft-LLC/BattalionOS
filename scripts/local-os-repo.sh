#!/bin/sh
# SPDX-License-Identifier: MPL-2.0
# BOS-LOCALREPO-1: the local OS repo (feed + catalog). Builds are Windows only (an MSI), so this hands over to the
# PowerShell script with the same arguments. See docs/local-repo.md.
exec pwsh -NoProfile -File "$(dirname "$0")/local-os-repo.ps1" "$@"
