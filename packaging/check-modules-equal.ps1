# SPDX-License-Identifier: MPL-2.0
# OS-MODULES-1: the desktop MSI and the Android APK must carry the SAME module bytes. Each job's packaging/build-modules.ps1
# writes <OutDir>\modules.sha256 ("<id> <version> <sha256>" per line); this compares two of them and fails on any difference.
# Also run on the folder an artifact holds against the folder a build carries.
#
#   pwsh packaging/check-modules-equal.ps1 -A <desktop modules.sha256> -B <android modules.sha256>
#   pwsh packaging/check-modules-equal.ps1 -A <shared modules.sha256> -Dir <the modules\ folder a build embeds>
#     (-Dir hashes every <id>\<version>\module.wasm under the folder, so the check reads the bytes a build really carries)
param([Parameter(Mandatory)][string]$A, [string]$B, [string]$Dir)
$ErrorActionPreference = 'Stop'
function Read-Sums($p) {
    if (-not (Test-Path -LiteralPath $p -PathType Leaf)) { throw "no such file: $p" }
    $h = @{}
    foreach ($l in (Get-Content -LiteralPath $p | Where-Object { $_.Trim() })) {
        $f = $l.Trim() -split '\s+'
        if ($f.Count -ne 3) { throw "$p`: bad line '$l'" }
        $h["$($f[0]) $($f[1])"] = $f[2]
    }
    $h
}
if ($Dir) {
    if (-not (Test-Path -LiteralPath $Dir -PathType Container)) { throw "no such folder: $Dir" }
    $B = Join-Path ([IO.Path]::GetTempPath()) ("modules-dir-" + [guid]::NewGuid().ToString('N') + '.sha256')
    $lines = foreach ($w in Get-ChildItem -LiteralPath $Dir -Recurse -Filter 'module.wasm' -File) {
        $ver = $w.Directory; $id = $ver.Parent
        "$($id.Name) $($ver.Name) $((Get-FileHash $w.FullName -Algorithm SHA256).Hash.ToLower())"
    }
    $lines | Set-Content $B -Encoding ascii
}
if (-not $B) { throw 'give -B <file> or -Dir <folder>' }
# NB: PowerShell variables are case-insensitive: the sums must not be called $a / $b (they would overwrite the typed -A / -B).
$sumsA = Read-Sums $A; $sumsB = Read-Sums $B
$bad = @()
foreach ($k in (@($sumsA.Keys) + @($sumsB.Keys) | Sort-Object -Unique)) {
    if (-not $sumsA.ContainsKey($k)) { $bad += "$k only in $B" }
    elseif (-not $sumsB.ContainsKey($k)) { $bad += "$k only in $A" }
    elseif ($sumsA[$k] -ne $sumsB[$k]) { $bad += "$k differs: $($sumsA[$k]) vs $($sumsB[$k])" }
    else { "same: $k $($sumsA[$k])" }
}
if (-not $sumsA.Count -and -not $sumsB.Count) { throw 'both hash files are empty: nothing was compared' }
if ($bad) { $bad | ForEach-Object { "MISMATCH: $_" }; throw 'the desktop and the phone do not carry the same module bytes' }