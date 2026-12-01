# SPDX-License-Identifier: MPL-2.0
# SUITES-1: the committed suites pass; a suite naming an app the catalog lacks fails (so a release carrying it fails).
#   pwsh packaging/tests/check-suites.test.ps1
$ErrorActionPreference = 'Stop'
$check = Join-Path $PSScriptRoot '..\check-suites.ps1'
$cat = Join-Path $PSScriptRoot 'catalog.fixture.json'
$script:fail = 0
function Assert($ok, $what) { if ($ok) { "PASS $what" } else { "FAIL $what"; $script:fail++ } }

$o = & pwsh -NoProfile -File $check -Catalog $cat 2>&1
Assert ($LASTEXITCODE -eq 0) "committed suites validate ($o)"

$tmp = Join-Path ([IO.Path]::GetTempPath()) "suites-test-$PID"
New-Item -ItemType Directory -Force $tmp | Out-Null
try {
    Copy-Item (Join-Path $PSScriptRoot '..\suites\*.json') $tmp
    Copy-Item (Join-Path $PSScriptRoot 'bad-suites\unknown-app.json') $tmp
    $o = & pwsh -NoProfile -File $check -Dir $tmp -Catalog $cat 2>&1
    Assert ($LASTEXITCODE -ne 0 -and "$o" -match 'no-such-app') 'a suite with an app not in the catalog fails'
    Remove-Item (Join-Path $tmp 'unknown-app.json')

    (Get-Content (Join-Path $tmp 'core.json') -Raw) -replace '"id": "core"', '"id": "other"' | Set-Content (Join-Path $tmp 'core.json')
    $o = & pwsh -NoProfile -File $check -Dir $tmp -Catalog $cat 2>&1
    Assert ($LASTEXITCODE -ne 0) 'an id that does not match its file name fails'
    Copy-Item (Join-Path $PSScriptRoot '..\suites\core.json') $tmp -Force

    (Get-Content (Join-Path $tmp 'infantry.json') -Raw) -replace '"default": true,', '' | Set-Content (Join-Path $tmp 'infantry.json')
    $o = & pwsh -NoProfile -File $check -Dir $tmp -Catalog $cat 2>&1
    Assert ($LASTEXITCODE -ne 0) 'no default suite fails'

    $fr = Join-Path $tmp 'first-run.json'
    & pwsh -NoProfile -File $check -Catalog $cat -Emit infantry -Out $fr | Out-Null
    $p = Get-Content $fr -Raw | ConvertFrom-Json
    Assert ($p.apps[0].id -eq 'infantry-ai' -and $p.apps[0].channel -eq 'stable' -and @($p.sources).Count -eq 1) 'infantry emits a first-run plan with infantry-ai'
    & pwsh -NoProfile -File $check -Catalog $cat -Emit core -Out $fr | Out-Null
    $p = Get-Content $fr -Raw | ConvertFrom-Json
    Assert (@($p.apps).Count -eq 0) 'core emits an empty plan'
} finally { Remove-Item -Recurse -Force $tmp }
if ($script:fail) { exit 1 }
exit 0
