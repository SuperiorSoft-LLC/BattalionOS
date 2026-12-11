# SPDX-License-Identifier: MPL-2.0
# UNIFY-2 (docs/unify.md 3.3): build the shell page once (crates/battalion-desktop/ui/dist). `tauri::generate_context!` reads that
# folder at COMPILE time, so a plain `cargo check -p battalion-desktop` / `-p battalion-android` (or `cargo clippy --workspace`)
# fails on a clean checkout without it. `cargo tauri build` runs the same two commands itself (tauri.conf.json beforeBuildCommand);
# run this before a cargo call that does not go through the Tauri CLI. A placeholder dist is never written (it could ship).
# Usage: scripts/ui-dist.ps1 [-IfMissing]   (-IfMissing: do nothing when dist/index.html exists)
param([switch]$IfMissing)
$ErrorActionPreference = "Stop"
$ui = Join-Path (Split-Path -Parent $PSScriptRoot) "crates/battalion-desktop/ui"
if ($IfMissing -and (Test-Path (Join-Path $ui "dist/index.html"))) {
    Write-Output "ui-dist: $ui/dist is there"
    exit 0
}
pnpm --dir $ui install --frozen-lockfile
if ($LASTEXITCODE -ne 0) { throw "ui-dist: pnpm install failed ($LASTEXITCODE)" }
pnpm --dir $ui build
if ($LASTEXITCODE -ne 0) { throw "ui-dist: pnpm build failed ($LASTEXITCODE)" }
if (-not (Test-Path (Join-Path $ui "dist/index.html"))) { throw "ui-dist: the build wrote no dist/index.html" }
Write-Output "ui-dist: built $ui/dist"
