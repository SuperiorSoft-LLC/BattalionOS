# SPDX-License-Identifier: MPL-2.0
# UNIFY-7: latest.json keeps every key an old client reads (packaging/latest-feed.ps1). The old client's rule is written out here
# as 0.2.21-dev.9 has it (BOS-30): `platforms.<key>-msi`, else `platforms.<key>`, and every entry needs a string url and signature.
#   pwsh packaging/tests/latest-feed.test.ps1
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot '..\latest-feed.ps1')
$script:fail = 0
function Assert($ok, $what) { if ($ok) { "PASS $what" } else { "FAIL $what"; $script:fail++ } }
function Throws([scriptblock]$b) { try { & $b | Out-Null; $false } catch { $true } }
function Dev9Url($json, $key) {
    $l = $json | ConvertFrom-Json
    foreach ($k in $l.platforms.PSObject.Properties.Name) { $e = $l.platforms.$k; if (-not ($e.url -is [string]) -or -not ($e.signature -is [string])) { throw "dev.9 refuses the whole feed: $k" } }
    $e = $l.platforms."$key-msi"; if (-not $e) { $e = $l.platforms.$key }; if (-not $e) { throw "no $key" }; $e.url
}

$tmp = Join-Path ([IO.Path]::GetTempPath()) ("bos-latest-feed-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory $tmp | Out-Null
try {
    # Without -Platforms: the Windows entry as before, plus its -msi twin.
    $l = New-LatestFeed -Version '0.2.22' -Notes 'n' -Signature 'SIG' -Url 'https://x/BattalionOS_0.2.22_x64_en-US.msi'
    $json = $l | ConvertTo-Json -Depth 6
    Assert ($l.platforms['windows-x86_64'].url -eq 'https://x/BattalionOS_0.2.22_x64_en-US.msi') 'windows-x86_64 kept as before'
    Assert ($l.platforms['windows-x86_64-msi'].signature -eq 'SIG') 'windows-x86_64-msi carries the same entry'
    Assert ((Dev9Url $json 'windows-x86_64') -eq 'https://x/BattalionOS_0.2.22_x64_en-US.msi') 'a dev.9 client reads the new feed and finds the MSI'

    # With -Platforms: added beside it.
    $pf = Join-Path $tmp 'platforms.json'
    '{"linux-x86_64":{"url":"https://x/a.AppImage","signature":"L"},"android-aarch64":{"url":"https://x/a.apk","signature":"A"}}' | Set-Content $pf
    $l = New-LatestFeed -Version '0.2.22' -Signature 'SIG' -Url 'https://x/w.msi' -Platforms $pf
    $json = $l | ConvertTo-Json -Depth 6
    Assert ($l.platforms['linux-x86_64'].url -eq 'https://x/a.AppImage') 'linux-x86_64 added'
    Assert ((Dev9Url $json 'windows-x86_64') -eq 'https://x/w.msi') 'a dev.9 client still reads the MSI with the other keys present'
    Assert (@(Test-LatestFeed ($json | ConvertFrom-Json)).Count -eq 0) 'the written feed passes the compat check'

    # Refusals: an entry an old client cannot parse, a Windows key from a file, an unknown key.
    '{"android-aarch64":{"url":"https://x/a.apk","sha256":"00"}}' | Set-Content $pf
    Assert (Throws { New-LatestFeed -Version '0.2.22' -Signature 'S' -Url 'u' -Platforms $pf }) 'an entry without a signature is refused (it would break every old client)'
    '{"windows-x86_64":{"url":"https://evil/x.msi","signature":"S"}}' | Set-Content $pf
    Assert (Throws { New-LatestFeed -Version '0.2.22' -Signature 'S' -Url 'u' -Platforms $pf }) 'the Windows entry cannot be replaced from a file'
    '{"linux-x86-64":{"url":"u","signature":"S"}}' | Set-Content $pf
    Assert (Throws { New-LatestFeed -Version '0.2.22' -Signature 'S' -Url 'u' -Platforms $pf }) 'an unknown platform key is refused'
    # The previous feed (rollback = publish it again) still passes.
    Assert (@(Test-LatestFeed ('{"version":"0.2.21","platforms":{"windows-x86_64":{"url":"u","signature":"s"}}}' | ConvertFrom-Json)).Count -eq 0) 'the old feed shape still passes (rollback)'
} finally { Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue }

if ($script:fail) { "$($script:fail) failed"; exit 1 } else { 'all passed'; exit 0 }
