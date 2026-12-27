# SPDX-License-Identifier: MPL-2.0
# OS-UPDATE-0222: a TEST build of the OS is never signed as a release nor published where an installed BattalionOS reads updates
# (packaging/test-doors.ps1, used by release-os.ps1 and scripts/local-os-repo.ps1). Windows; no OS build, no key, temp folders only.
#   pwsh scripts/local-repo/test-doors.test.ps1
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
. (Join-Path $repo 'packaging\test-doors.ps1')
$script:fail = 0
function Assert($ok, $what) { if ($ok) { "PASS $what" } else { "FAIL $what"; $script:fail++ } }
function Why([scriptblock]$b) { try { & $b | Out-Null; '' } catch { "$_" } }
$t = Join-Path ([IO.Path]::GetTempPath()) "bos-doors-test-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory $t | Out-Null

# A tiny MSI shaped like the real one: battalion-desktop.exe in an embedded cabinet, under a short|long file name.
function New-Msi([string]$Path, [string]$Program) {
    $d = Join-Path $t ([guid]::NewGuid().ToString('N')); New-Item -ItemType Directory $d | Out-Null
    [IO.File]::WriteAllText((Join-Path $d 'Path'), $Program)
    & makecab.exe (Join-Path $d 'Path') (Join-Path $d 'app.cab') | Out-Null
    New-Item -ItemType Directory -Force (Split-Path $Path) | Out-Null
    $wi = New-Object -ComObject WindowsInstaller.Installer; $db = $wi.OpenDatabase($Path, 3)
    foreach ($q in 'CREATE TABLE `File` (`File` CHAR(72) NOT NULL, `FileName` CHAR(255) NOT NULL PRIMARY KEY `File`)',
        'CREATE TABLE `Media` (`DiskId` SHORT NOT NULL, `Cabinet` CHAR(255) PRIMARY KEY `DiskId`)',
        "INSERT INTO ``File`` (``File``, ``FileName``) VALUES ('Path', '1-00ur9e.exe|battalion-desktop.exe')",
        "INSERT INTO ``Media`` (``DiskId``, ``Cabinet``) VALUES (1, '#app.cab')") { $v = $db.OpenView($q); [void]$v.Execute(); [void]$v.Close() }
    $v = $db.OpenView('INSERT INTO `_Streams` (`Name`, `Data`) VALUES (?, ?)'); $r = $wi.CreateRecord(2); $r.StringData(1) = 'app.cab'; [void]$r.SetStream(2, (Join-Path $d 'app.cab'))
    [void]$v.Execute($r); [void]$v.Close(); [void]$db.Commit()
    foreach ($o in $r, $v, $db, $wi) { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($o) }
    $r = $v = $db = $wi = $null; [GC]::Collect(); [GC]::WaitForPendingFinalizers()   # else the file stays open for the process that reads it
}
function New-KeyLine([byte]$n) { [Convert]::ToBase64String([byte[]]((0x45, 0x64) + @($n) * 8 + @(0) * 32)) }
function New-Sig([byte]$n) { [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes("untrusted comment: t`n$(New-KeyLine $n)`ntrusted comment: t`nAAAA`n")) }

try {
    $release = 'MZ .. BATTALION_HOME .. os-update.log'; $test = "$release .. BOS_QA_CDP_PORT"
    $rel = Join-Path $t 'in\BattalionOS_9.9.8_x64_en-US.msi'; $tst = Join-Path $t 'in\BattalionOS_9.9.9_x64_en-US.msi'
    New-Msi $rel $release; New-Msi $tst $test

    Assert (@(Get-OsTestDoors $rel).Count -eq 0) 'a release MSI has no test door'
    foreach ($d in $OsTestDoors) { $x = Join-Path $t "$d.exe"; [IO.File]::WriteAllText($x, "$release $d"); Assert ((Get-OsTestDoors $x) -contains $d) "$d is found in a program" }
    Assert ((Why { Assert-NoTestDoors $tst }) -match 'TEST build.*BOS_QA_CDP_PORT') 'a test MSI is refused, naming the door'
    $other = Join-Path $t 'other.exe'; [IO.File]::WriteAllText($other, 'MZ something else')
    Assert ((Why { Assert-NoTestDoors $other }) -match 'not a BattalionOS program') 'a file that is not the OS is refused, not passed'

    # The names the detector looks for are the ones the source reads only in a test build.
    $src = (Get-ChildItem (Join-Path $repo 'crates\battalion-desktop\src') -Filter *.rs | ForEach-Object { Get-Content $_.FullName -Raw }) -join "`n"
    foreach ($d in $OsTestDoors + $OsProgramMark) { Assert ($src.Contains("`"$d`"")) "the OS source still names $d" }

    $pinned = (Get-Content (Join-Path $repo 'crates\battalion-desktop\tauri.conf.json') -Raw | ConvertFrom-Json).plugins.updater.pubkey
    Assert ((Get-MinisignKeyId $pinned) -eq '6F8ADF0B3874237E') 'the release key id is read from tauri.conf.json'
    Assert ((Why { Assert-NotReleaseKey (New-Sig 7) $pinned }) -eq '') 'a test build under a throwaway key is signed'
    Assert ((Why { Assert-NotReleaseKey $pinned $pinned }) -match 'signed with the release key') 'a test build under the release key is refused'
    Assert ((Why { Assert-NotReleaseKey 'rubbish' $pinned }) -match 'cannot read') 'an unreadable signature is refused'

    # release-os.ps1 -SkipBuild on an MSI an earlier -TestBuild left behind: refused before the signer runs.
    $target = Join-Path $t 'target'; New-Msi (Join-Path $target 'release\bundle\msi\BattalionOS_9.9.9_x64_en-US.msi') $test
    $key = Join-Path $t 'not-a-key'; [IO.File]::WriteAllText($key, 'x'); $out = Join-Path $t 'out'
    $old = $env:CARGO_TARGET_DIR; $env:CARGO_TARGET_DIR = $target
    try { $o = & pwsh -NoProfile -File (Join-Path $repo 'packaging\release-os.ps1') -Version 9.9.9 -OutDir $out -KeyFile $key -SkipBuild 2>&1 | Out-String; $code = $LASTEXITCODE } finally { $env:CARGO_TARGET_DIR = $old }
    Assert ($code -ne 0 -and ($o -replace '\s+', ' ') -match 'TEST build') 'release-os.ps1 refuses to sign a test build as a release'
    Assert (-not (Test-Path "$out\*.sig") -and -not (Test-Path "$out\latest.json")) 'and wrote no signature and no feed'

    # scripts/local-os-repo.ps1, on temp folders.
    $tool = Join-Path $repo 'scripts\local-os-repo.ps1'; $root = Join-Path $t 'root'; $rr = Join-Path $t 'rr'
    New-Item -ItemType Directory (Join-Path $root 'keys') | Out-Null
    [IO.File]::WriteAllText((Join-Path $root 'keys\local-test.key.pub'), "untrusted comment: t`n$(New-KeyLine 1)`n")
    foreach ($m in $rel, $tst) { [IO.File]::WriteAllText("$m.sig", (New-Sig 7)) }
    $o = & pwsh -NoProfile -File $tool publish-release -Msi $tst -Version 9.9.9 -Root $root -ReleaseRoot $rr 2>&1 | Out-String
    Assert ($LASTEXITCODE -ne 0 -and $o -match 'TEST build' -and -not (Test-Path $rr)) 'publish-release refuses a test build and writes nothing'
    & pwsh -NoProfile -File $tool publish-release -Msi $rel -Version 9.9.8 -Root $root -ReleaseRoot $rr 2>&1 | Out-Null
    Assert ($LASTEXITCODE -eq 0 -and (Get-Content "$rr\os\latest.json" -Raw | ConvertFrom-Json).version -eq '9.9.8') 'publish-release takes a release build'

    function Stage([string]$v, [string]$name, [string]$program, [byte]$k) {
        New-Msi (Join-Path $root "os\$v\$name") $program
        [ordered]@{ version = $v; platforms = @{ 'windows-x86_64' = @{ signature = (New-Sig $k); url = "$v/$name" } } } | ConvertTo-Json -Depth 5 | Set-Content (Join-Path $root "os\$v\latest.json")
        $script:o = & pwsh -NoProfile -File $tool publish -Version $v -Root $root 2>&1 | Out-String; $script:code = $LASTEXITCODE
    }
    $feed = Join-Path $root 'os\latest.json'
    Stage '9.9.1' 'BattalionOS_9.9.1_x64_en-US.msi' $test 7
    Assert ($code -ne 0 -and $o -match 'TEST build' -and -not (Test-Path $feed)) 'publish refuses a test build that carries the real name'
    Stage '9.9.2' 'BattalionOS-LocalTest_9.9.2_x64_en-US.msi' $test 7
    Assert ($code -ne 0 -and $o -match 'TEST build' -and -not (Test-Path $feed)) 'publish refuses the test identity under another key'
    Stage '9.9.3' 'BattalionOS_9.9.3_x64_en-US.msi' $test 1
    Assert ($code -ne 0 -and $o -match 'TEST build' -and -not (Test-Path $feed)) 'publish refuses the real name under the local test key'
    Stage '9.9.4' 'BattalionOS-LocalTest_9.9.4_x64_en-US.msi' $test 1
    Assert ($code -eq 0 -and (Test-Path $feed)) "publish takes the tool's own test build (the demo still works)"
    Stage '9.9.5' 'BattalionOS_9.9.5_x64_en-US.msi' $release 7
    Assert ($code -eq 0 -and (Get-Content $feed -Raw | ConvertFrom-Json).version -eq '9.9.5') 'publish takes a release build'
} finally { Remove-Item -LiteralPath $t -Recurse -Force -ErrorAction SilentlyContinue }
if ($script:fail) { "$($script:fail) failed"; exit 1 }
'all passed'
