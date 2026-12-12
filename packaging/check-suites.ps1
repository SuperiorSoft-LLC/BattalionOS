# SPDX-License-Identifier: MPL-2.0
# SUITES-1: validates packaging/suites/*.json (installer suites as data) and, with -Emit, writes one suite's first-run.json.
#
# A suite: {id, name, description, default?, sources?, apps:[{id, channel}]}. Adding a suite = adding one file in suites/.
#   - id equals the file name and is [a-z0-9-]+; name and description are not empty
#   - every app id is in the catalog (-Catalog: a path or url; default the first source of the default suite)
#   - channel is stable or prerelease (default stable); no app listed twice
#   - exactly one suite has "default": true (its MSI is the one latest.json and the in-app updater point at)
# Exits 1 listing every problem, so a release with a bad suite fails.
#
#   pwsh packaging/check-suites.ps1                                         # validate against the live catalog
#   pwsh packaging/check-suites.ps1 -Emit infantry -Out <path>\first-run.json
param(
    [string]$Dir = (Join-Path $PSScriptRoot 'suites'),
    [string]$Catalog,
    [string]$Emit,
    [string]$Out
)
$ErrorActionPreference = 'Stop'
$errs = [Collections.Generic.List[string]]::new()
$suites = @()
$files = @(Get-ChildItem -LiteralPath $Dir -Filter '*.json' -File | Sort-Object Name)
if (-not $files) { Write-Host "suite error: no suite files in $Dir"; exit 1 }
foreach ($f in $files) {
    $base = [IO.Path]::GetFileNameWithoutExtension($f.Name)
    try { $s = Get-Content -LiteralPath $f.FullName -Raw | ConvertFrom-Json } catch { $errs.Add("$($f.Name): not valid JSON ($($_.Exception.Message))"); continue }
    if ($s.id -ne $base) { $errs.Add("$($f.Name): id '$($s.id)' must equal the file name '$base'") }
    if ($s.id -notmatch '^[a-z0-9-]+$') { $errs.Add("$($f.Name): id must be [a-z0-9-]+") }
    foreach ($k in 'name', 'description') { if (-not ([string]$s.$k).Trim()) { $errs.Add("$($f.Name): '$k' is missing") } }
    if ($null -eq $s.apps) { $errs.Add("$($f.Name): 'apps' is missing (use [] for none)") }
    $seen = @{}
    foreach ($a in @($s.apps)) {
        if (-not $a.id) { $errs.Add("$($f.Name): an app has no id"); continue }
        if ($seen[$a.id]) { $errs.Add("$($f.Name): app '$($a.id)' is listed twice") }
        $seen[$a.id] = $true
        if ($a.channel -and $a.channel -notin 'stable', 'prerelease') { $errs.Add("$($f.Name): app '$($a.id)' channel '$($a.channel)' is not stable or prerelease") }
    }
    $suites += [pscustomobject]@{ File = $f.Name; Suite = $s }
}
$defaults = @($suites | Where-Object { $_.Suite.default -eq $true })
if ($defaults.Count -ne 1) { $errs.Add("exactly one suite must have ""default"": true (found $($defaults.Count))") }

if (-not $Catalog -and $defaults.Count -ge 1) { $Catalog = @($defaults[0].Suite.sources)[0] }
if (-not $Catalog) { $errs.Add('no catalog: pass -Catalog or give the default suite a source') }
else {
    try {
        $cat = if ($Catalog -match '^https?://') { Invoke-RestMethod -Uri $Catalog } else { Get-Content -LiteralPath $Catalog -Raw | ConvertFrom-Json }
        $ids = @($cat.apps.id)
    } catch { $ids = @(); $errs.Add("catalog ${Catalog}: could not be read ($($_.Exception.Message))") }
    if (-not $ids) { $errs.Add("catalog $Catalog lists no apps") }
    foreach ($x in $suites) { foreach ($a in @($x.Suite.apps)) { if ($a.id -and $a.id -notin $ids) { $errs.Add("$($x.File): app '$($a.id)' is not in the catalog $Catalog") } } }
}

if ($errs.Count) { $errs | ForEach-Object { Write-Host "suite error: $_" }; exit 1 }
if ($Emit) {
    $x = $suites | Where-Object { $_.Suite.id -eq $Emit }
    if (-not $x) { Write-Host "suite error: no suite '$Emit'"; exit 1 }
    if (-not $Out) { Write-Host 'suite error: -Emit needs -Out'; exit 1 }
    # The shape crates/battalion-host/src/firstrun.rs reads: {sources?, apps:[{id, channel}]}.
    $plan = [ordered]@{}
    if ($x.Suite.sources) { $plan.sources = @($x.Suite.sources) }
    $plan.apps = @(@($x.Suite.apps) | ForEach-Object { [ordered]@{ id = $_.id; channel = $(if ($_.channel) { $_.channel } else { 'stable' }) } })
    ConvertTo-Json -InputObject $plan -Depth 5 | Set-Content -LiteralPath $Out -Encoding utf8
}
"suites ok: $(($suites.Suite.id) -join ', ') (default $($defaults[0].Suite.id))"
exit 0
