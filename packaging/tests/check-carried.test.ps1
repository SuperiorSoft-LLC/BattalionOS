# SPDX-License-Identifier: MPL-2.0
# PHONE-ARMORY-1: check-carried.ps1 passes a folder holding every bundled app for the platform (with signatures) and fails one
# missing an app, a signature, or holding only another platform's packages.
#   pwsh packaging/tests/check-carried.test.ps1
$ErrorActionPreference = 'Stop'
$check = Join-Path $PSScriptRoot '../check-carried.ps1'
$script:fail = 0
function Assert($ok, $what) { if ($ok) { "PASS $what" } else { "FAIL $what"; $script:fail++ } }
$ids = (Get-Content (Join-Path $PSScriptRoot '../bundled-apps.json') -Raw | ConvertFrom-Json).apps.id
$tmp = Join-Path ([IO.Path]::GetTempPath()) "carried-test-$PID"
New-Item -ItemType Directory -Force $tmp | Out-Null
try {
    foreach ($id in $ids) { foreach ($f in "$id-1.2.0-android-aarch64.bosapp", "$id-1.2.0-android-aarch64.bosapp.minisig") { Set-Content (Join-Path $tmp $f) 'x' } }
    $o = & pwsh -NoProfile -File $check -Dir $tmp 2>&1
    Assert ($LASTEXITCODE -eq 0) "every bundled app with its signature passes ($o)"
    # PHONE-LOCAL-UPD-2: a pre-release package (armory-1.4.0-dev.1-android-aarch64.bosapp) is carried too.
    $pre = Join-Path ([IO.Path]::GetTempPath()) "carried-test-pre-$PID"
    New-Item -ItemType Directory -Force $pre | Out-Null
    foreach ($id in $ids) { foreach ($f in "$id-1.4.0-dev.1-android-aarch64.bosapp", "$id-1.4.0-dev.1-android-aarch64.bosapp.minisig") { Set-Content (Join-Path $pre $f) 'x' } }
    $o = & pwsh -NoProfile -File $check -Dir $pre 2>&1
    Assert ($LASTEXITCODE -eq 0) "a pre-release version passes ($o)"
    Remove-Item -Recurse -Force $pre
    $o = & pwsh -NoProfile -File $check -Dir $tmp -Platform windows-x86_64 2>&1
    Assert ($LASTEXITCODE -ne 0) 'android packages do not pass for windows-x86_64'
    Remove-Item (Join-Path $tmp "$($ids[0])-1.2.0-android-aarch64.bosapp.minisig")
    $o = & pwsh -NoProfile -File $check -Dir $tmp 2>&1
    Assert ($LASTEXITCODE -ne 0 -and "$o" -match "$($ids[0]) \(no .minisig\)") 'a package without its signature fails'
    Remove-Item (Join-Path $tmp "$($ids[0])-1.2.0-android-aarch64.bosapp")
    $o = & pwsh -NoProfile -File $check -Dir $tmp 2>&1
    Assert ($LASTEXITCODE -ne 0 -and "$o" -match $ids[0]) 'a missing app fails and is named'
} finally { Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue }
if ($script:fail) { exit 1 }
