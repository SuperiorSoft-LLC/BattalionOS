# SPDX-License-Identifier: MPL-2.0
# SERVER-KIT-2: what packaging/server/release-kit.ps1 refuses, before Docker or the key is touched for anything real. A scratch
# repository and a throwaway key; nothing is built or signed.
#   pwsh packaging/tests/release-kit.test.ps1
$ErrorActionPreference = 'Stop'
$script:fail = 0
function Assert($ok, $what) { if ($ok) { "PASS $what" } else { "FAIL $what"; $script:fail++ } }
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$tmp = Join-Path ([IO.Path]::GetTempPath()) ('bos-release-kit-' + [guid]::NewGuid().ToString('N'))
$src = Join-Path $tmp 'src'
foreach ($f in 'packaging\server', 'packaging\tests', 'crates\battalion-desktop', 'templates\page-app\scripts') { New-Item -ItemType Directory (Join-Path $src $f) | Out-Null }
foreach ($f in 'packaging\server\release-kit.ps1', 'packaging\server\os-key.mjs', 'packaging\verify-minisig.mjs', 'packaging\tests\throwaway-key.mjs', 'crates\battalion-desktop\tauri.conf.json', 'templates\page-app\scripts\minisign.mjs') {
    Copy-Item (Join-Path $repo $f) (Join-Path $src $f)
}
$secret = [guid]::NewGuid().ToString('N')
$env:BATTALION_UPDATER_KEY_PASSWORD = $secret
$key = Join-Path $tmp 'os.key'
& node (Join-Path $src 'packaging\tests\throwaway-key.mjs') $key (Join-Path $src 'crates\battalion-desktop\tauri.conf.json') | Out-Null
$foreign = Join-Path $tmp 'foreign.key'
& node (Join-Path $src 'packaging\tests\throwaway-key.mjs') $foreign | Out-Null
$git = { & git -C $src -c core.autocrlf=false -c user.name=t -c user.email=t@example.com @args }
& $git init -q; & $git add -A; & $git commit -q -m t
$sha = & $git rev-parse HEAD
$apps = Join-Path $tmp 'apps'; New-Item -ItemType Directory $apps | Out-Null
'package' | Set-Content (Join-Path $apps 'services-1.0.0-linux-x86_64.bosapp')
$list = Join-Path $apps 'apps.json'
@{ apps = @(@{ file = 'services-1.0.0-linux-x86_64.bosapp'; sha256 = (Get-FileHash (Join-Path $apps 'services-1.0.0-linux-x86_64.bosapp')).Hash }) } | ConvertTo-Json -Depth 5 | Set-Content $list
$pin = (Get-FileHash $list).Hash
$out = Join-Path $tmp 'out'

# -MinFreeMemoryMb far over what any computer has: a run that passes every check stops there, before Docker.
function Run([hashtable]$with = @{}, [string]$password = $secret) {
    $a = @{ Version = '0.3.0-dev.1'; Commit = $sha; Apps = $apps; AppsSha256 = $pin; OutDir = $out; KeyFile = $key; MinFreeMemoryMb = 100000000 }
    foreach ($k in $with.Keys) { $a[$k] = $with[$k] }
    $env:BATTALION_UPDATER_KEY_PASSWORD = $password
    if (-not $password) { Remove-Item Env:BATTALION_UPDATER_KEY_PASSWORD -ErrorAction SilentlyContinue }
    $list = foreach ($k in $a.Keys) { "-$k"; "$($a[$k])" }
    $t = (& pwsh -NoProfile -File (Join-Path $src 'packaging\server\release-kit.ps1') @list 2>&1 | Out-String)
    if ($LASTEXITCODE -eq 0) { $t += ' NOT REFUSED' }
    if ($t.Contains($secret)) { $t += ' PASSWORD PRINTED'; $script:fail++ }
    $t
}
$t = Run
if ($t -notmatch 'MB of memory is free') { $t }
Assert ($t -match 'the key opens and is the one' -and $t -match 'MB of memory is free') 'everything right: it stops only at the memory check'
Assert ((Run @{} '') -match 'BATTALION_UPDATER_KEY_PASSWORD is not set') 'no password'
Assert ((Run @{} 'wrong') -match 'does not open') 'a wrong password'
Assert ((Run @{ KeyFile = $foreign }) -match 'not the key this BattalionOS trusts') 'a key this BattalionOS does not trust'
Assert ((Run @{ KeyFile = (Join-Path $src 'packaging\server\os-key.mjs') }) -match 'outside the repository') 'a key inside the repository'
Assert ((Run @{ Commit = '0' * 40 }) -match 'is not at 0000') 'another commit'
Assert ((Run @{ AppsSha256 = '0' * 64 }) -match 'not the pinned one') 'another list of apps'
Assert ((Run @{ OutDir = $apps }) -match 'is there already') 'a folder that is there'
'changed' | Set-Content (Join-Path $apps 'services-1.0.0-linux-x86_64.bosapp')
Assert ((Run) -match 'is not the pinned package') 'a changed app package'
'x' | Set-Content (Join-Path $src 'new.txt')
Assert ((Run) -match 'uncommitted changes') 'an added file'
Assert (-not (Test-Path $out)) 'nothing was written'
Remove-Item Env:BATTALION_UPDATER_KEY_PASSWORD -ErrorAction SilentlyContinue
Remove-Item -LiteralPath $tmp -Recurse -Force
if ($script:fail) { "$script:fail failed"; exit 1 }
'all passed'
