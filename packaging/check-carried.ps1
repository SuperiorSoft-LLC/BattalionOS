# SPDX-License-Identifier: MPL-2.0
# PHONE-ARMORY-1: does a folder of gathered packages (fetch-bundled.ps1 -OutDir) hold exactly one package of each app in
# packaging/bundled-apps.json for -Platform, each with its .minisig? A pre-release version (1.4.0-dev.1) counts (PHONE-LOCAL-UPD-2). android-release.yml runs it before the APK build compiles the
# folder in (BOS_BUNDLED_DIR), so no APK ships without its preinstalled apps. Exit 1 with the missing app named.
#   pwsh packaging/check-carried.ps1 -Dir <folder> [-Platform android-aarch64] [-Apps <bundled-apps.json>]
param(
    [Parameter(Mandatory)][string]$Dir,
    [string]$Platform = 'android-aarch64',
    [string]$Apps = (Join-Path $PSScriptRoot 'bundled-apps.json')
)
$ErrorActionPreference = 'Stop'
$ids = (Get-Content $Apps -Raw | ConvertFrom-Json).apps.id
if (-not $ids) { Write-Error "$Apps names no app"; exit 1 }
$files = @(Get-ChildItem -LiteralPath $Dir -File -ErrorAction SilentlyContinue)
$bad = @()
foreach ($id in $ids) {
    $hit = @($files | Where-Object { $_.Name -match "^$([regex]::Escape($id))-\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?-$([regex]::Escape($Platform))\.bosapp$" })
    if ($hit.Count -ne 1) { $bad += "$id ($($hit.Count) $Platform packages)"; continue }
    if (-not (Test-Path -LiteralPath "$($hit[0].FullName).minisig")) { $bad += "$id (no .minisig)"; continue }
    "carried: $($hit[0].Name)"
}
if ($bad) { Write-Host "the build would not carry: $($bad -join ', ')"; exit 1 }
