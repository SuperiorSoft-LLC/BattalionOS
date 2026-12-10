# SPDX-License-Identifier: MPL-2.0
# OS-MODULES-1: the desktop MSI and the Android APK must carry the SAME module bytes. Each job's packaging/build-modules.ps1
# writes <OutDir>\modules.sha256 ("<id> <version> <sha256>" per line); this compares two of them and fails on any difference.
# Also run on the folder an artifact holds against the folder a build carries.
#
#   pwsh packaging/check-modules-equal.ps1 -A <desktop modules.sha256> -B <android modules.sha256>
param([Parameter(Mandatory)][string]$A, [Parameter(Mandatory)][string]$B)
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
$a = Read-Sums $A; $b = Read-Sums $B
$bad = @()
foreach ($k in ($a.Keys + $b.Keys | Sort-Object -Unique)) {
    if (-not $a.ContainsKey($k)) { $bad += "$k only in $B" }
    elseif (-not $b.ContainsKey($k)) { $bad += "$k only in $A" }
    elseif ($a[$k] -ne $b[$k]) { $bad += "$k differs: $($a[$k]) vs $($b[$k])" }
    else { "same: $k $($a[$k])" }
}
if ($bad) { $bad | ForEach-Object { "MISMATCH: $_" }; throw 'the desktop and the phone do not carry the same module bytes' }
