# SPDX-License-Identifier: MPL-2.0
# SUITES-1: one signed MSI per installer suite (packaging/suites/*.json), each carrying that suite's first-run.json.
# Everything else in the MSIs is identical: each is packaging/release-os.ps1 run with -FirstRun <the suite's plan>.
#
# Out (in -OutDir):
#   BattalionOS_<ver>_<suite>_x64.msi and .sig      one per suite
#   BattalionOS_<ver>_x64_en-US.msi and .sig        the DEFAULT suite's MSI under today's name (same bytes)
#   latest.json                                      points at that default MSI, so the in-app updater path does not change
#
# The suites are validated first (packaging/check-suites.ps1 against the catalog): a bad suite fails the release before
# anything is built. Key handling, -Bundled and every other rule are release-os.ps1's; the parameters pass straight through.
param(
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+(-dev\.\d+)?$')][string]$Version,
    [Parameter(Mandatory)][string]$OutDir,
    [string]$Notes = '',
    [string]$Bundled,
    [string]$Catalog,
    [switch]$TestBuild,
    # OS-MODULES-1: the wasm module runtime (release-os.ps1 -Wasm); -Bundled may then carry the signed modules (build-modules.ps1).
    [switch]$Wasm,
    # UNIFY-8: the other OS builds' latest.json entries (release-os.ps1 -Platforms, latest-feed.ps1); every suite's MSI run gets the same file.
    [string]$Platforms
)
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$checkArgs = @()
if ($Catalog) { $checkArgs += @('-Catalog', $Catalog) }
& pwsh -NoProfile -File (Join-Path $here 'check-suites.ps1') @checkArgs
if ($LASTEXITCODE) { throw 'packaging/suites: a suite is invalid (see the suite errors above); nothing was built' }

New-Item -ItemType Directory -Force $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path
$suites = @(Get-ChildItem (Join-Path $here 'suites') -Filter '*.json' -File | Sort-Object Name | ForEach-Object { Get-Content $_.FullName -Raw | ConvertFrom-Json })
$default = ($suites | Where-Object { $_.default -eq $true }).id
$legacy = "BattalionOS_${Version}_x64_en-US.msi"

foreach ($s in $suites) {
    $work = Join-Path $OutDir ".suite-$($s.id)"
    New-Item -ItemType Directory -Force $work | Out-Null
    $plan = Join-Path $work 'first-run.json'
    & pwsh -NoProfile -File (Join-Path $here 'check-suites.ps1') @checkArgs -Emit $s.id -Out $plan | Out-Null
    if ($LASTEXITCODE) { throw "could not write the first-run plan of suite $($s.id)" }
    "== suite $($s.id): first-run.json =="; Get-Content $plan -Raw
    $relArgs = @{ Version = $Version; OutDir = $work; Notes = $Notes; FirstRun = $plan }
    if ($Bundled) { $relArgs.Bundled = $Bundled }
    if ($TestBuild) { $relArgs.TestBuild = $true }
    if ($Wasm) { $relArgs.Wasm = $true }
    if ($Platforms) { $relArgs.Platforms = $Platforms }
    & (Join-Path $here 'release-os.ps1') @relArgs
    $name = "BattalionOS_${Version}_$($s.id)_x64.msi"
    Copy-Item (Join-Path $work $legacy) (Join-Path $OutDir $name) -Force
    Copy-Item (Join-Path $work "$legacy.sig") (Join-Path $OutDir "$name.sig") -Force
    if ($s.id -eq $default) {
        Copy-Item (Join-Path $work $legacy), (Join-Path $work "$legacy.sig"), (Join-Path $work 'latest.json') $OutDir -Force
        # OS-MODULES-1: the module files latest.json names travel with it.
        Get-ChildItem $work -File | Where-Object { $_.Name -like '*.wasm' -or $_.Name -like '*.wasm.minisig' } | Copy-Item -Destination $OutDir -Force
    }
    # The outputs are already copied; a runner scanner can still hold the MSI for a moment, so retry, then warn (never fail the release for a temp folder).
    for ($try = 1; $try -le 6 -and (Test-Path $work); $try++) { try { Remove-Item -Recurse -Force $work -ErrorAction Stop } catch { Start-Sleep -Seconds (5 * $try) } }
    if (Test-Path $work) { Write-Warning "could not remove the temp folder $work (outputs are copied)" }
}
"suite MSIs in ${OutDir} (default suite: $default -> $legacy, latest.json):"
Get-ChildItem $OutDir -File | ForEach-Object { '{0,12:N0}  {1}' -f $_.Length, $_.Name }
