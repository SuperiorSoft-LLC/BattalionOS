# SPDX-License-Identifier: MPL-2.0
# LOCAL-REPO-GUARD (Infantry ticket 1ff886bf): publishing one app never drops or downgrades another (scripts/local-os-repo.ps1
# `catalog` and `publish-app`). Runs the real tool and the real bos-pack on temp folders with throwaway keys. Windows.
#   pwsh scripts/local-repo/catalog-guard.test.ps1        (builds bos-pack with cargo first; CARGO_TARGET_DIR is respected)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$tool = Join-Path $repo 'scripts\local-os-repo.ps1'
$script:fail = 0
function Assert($ok, $what) { if ($ok) { "PASS $what" } else { "FAIL $what`n$($script:o)"; $script:fail++ } }

Push-Location $repo
try { & cargo build -q -p battalion-host --bin bos-pack; if ($LASTEXITCODE) { throw 'bos-pack did not build' } } finally { Pop-Location }
$built = Join-Path $(if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repo 'target' }) 'debug\bos-pack.exe'

$t = Join-Path ([IO.Path]::GetTempPath()) "bos-catalog-test-$([guid]::NewGuid().ToString('N'))"
$root = Join-Path $t 'root'; $src = Join-Path $t 'src'; $bin = Join-Path $t 'bin'
New-Item -ItemType Directory $root, $src, $bin | Out-Null
# The tool builds bos-pack into <root>\work\target. Here its `cargo` hands over the one built above, so no run compiles anything.
[IO.File]::WriteAllText("$bin\cargo.cmd", "@if not exist `"%CARGO_TARGET_DIR%\debug`" mkdir `"%CARGO_TARGET_DIR%\debug`"`r`n@copy /y `"$built`" `"%CARGO_TARGET_DIR%\debug\bos-pack.exe`" >nul`r`n")

function Tool { $p = $env:PATH; $env:PATH = "$bin;$p"; try { $script:o = & pwsh -NoProfile -File $tool @args -Root $root -MinFreeGb 0 2>&1 | Out-String; $script:code = $LASTEXITCODE } finally { $env:PATH = $p } }
# A built app folder: src\<folder>\app.json and its page.
function New-App([string]$folder, [string]$id, [string]$version) {
    $d = Join-Path $src $folder; New-Item -ItemType Directory -Force (Join-Path $d 'ui') | Out-Null
    [IO.File]::WriteAllText("$d\ui\index.html", "<!doctype html><title>$id $version</title>")
    [ordered]@{ manifest = 1; id = $id; name = $id; version = $version; publisher = 'Test'; license = 'MIT'; contract = @{ min = 1; max = 1 }; ui = @{ entry = 'ui/index.html' } } | ConvertTo-Json -Depth 5 | Set-Content "$d\app.json"
    $d
}
function Set-Apps([string[]]$folders) { @{ apps = @($folders | ForEach-Object { @{ repo = $src; dist = $_; platforms = @('windows-x86_64') } }) } | ConvertTo-Json -Depth 5 | Set-Content "$root\apps.json" }
function Catalog { (Get-Content "$root\catalog.json" -Raw | ConvertFrom-Json).apps }
function Ids { (Catalog).id -join ',' }
function Ver([string]$id) { (Get-Content "$root\apps\$id\feed.json" -Raw | ConvertFrom-Json).version }
function Entry([string]$id) { Catalog | Where-Object id -EQ $id | ConvertTo-Json -Depth 10 -Compress }
# Every published file with its hash and time: what "nothing was written" and "untouched" mean here.
function Snap([string]$under = '') { (@(Get-Item "$root\catalog.json*") + @(Get-ChildItem "$root\apps" -Recurse -File) | Where-Object { $_.FullName -like "$root\$under*" } | ForEach-Object { "$($_.FullName) $($_.LastWriteTimeUtc.Ticks) $((Get-FileHash $_.FullName).Hash)" }) -join "`n" }

try {
    # The owner's case: three apps published, then apps.json is out of date.
    New-App 'one' 'app-one' '1.0.0' | Out-Null; New-App 'two' 'app-two' '0.1.7' | Out-Null; New-App 'two-old' 'app-two' '0.1.5' | Out-Null; New-App 'three' 'app-three' '0.4.0-dev.10' | Out-Null
    Set-Apps 'one', 'two', 'three'
    Tool catalog -Linkable
    Assert ($code -eq 0 -and (Ids) -eq 'app-one,app-two,app-three') 'catalog makes a new catalog'
    $s = Snap
    Tool catalog -Linkable
    Assert ($code -eq 0 -and (Ids) -eq 'app-one,app-two,app-three') 'catalog packs the same versions again'

    $s = Snap; Set-Apps 'one', 'two-old', 'gone'
    Tool catalog -Linkable
    Assert ($code -ne 0 -and (Snap) -ceq $s) 'a stale apps.json is refused and nothing is written'
    Assert ($o -match 'app-two would go from 0\.1\.7 to 0\.1\.5' -and $o -match 'app-three 0\.4\.0-dev\.10 would disappear' -and $o -notmatch 'app-one') 'the refusal names each app, and only those'
    Tool catalog -Linkable -Remove app-three
    Assert ($code -ne 0 -and $o -match 'app-two' -and (Snap) -ceq $s) 'naming one app does not let the other through'
    Tool catalog -Linkable -Remove 'app-three,app-two'
    Assert ($code -ne 0 -and $o -match '-Remove app-two does not apply' -and (Snap) -ceq $s) '-Remove is no leave to downgrade'
    Tool catalog -Linkable -Remove 'app-*' -Downgrade app-two
    Assert ($code -ne 0 -and $o -match 'app-three 0\.4\.0-dev\.10 would disappear' -and (Snap) -ceq $s) 'a pattern names no app'
    Tool catalog -Linkable -Remove 'app-three,app-one' -Downgrade app-two
    Assert ($code -ne 0 -and $o -match '-Remove app-one does not apply' -and (Snap) -ceq $s) 'a name that does not apply is refused'
    Tool catalog -Linkable -Remove app-three -Downgrade app-two
    Assert ($code -eq 0 -and (Ids) -eq 'app-one,app-two' -and (Ver 'app-two') -eq '0.1.5') 'exactly the named apps are removed and downgraded'

    # publish-app: one app, nothing else. apps.json still lists other things and is not read.
    $one = Snap 'apps\app-one'; $e1 = Entry 'app-one'
    Tool publish-app -App (Join-Path $src 'two') -Platforms windows-x86_64
    Assert ($code -eq 0 -and (Ver 'app-two') -eq '0.1.7' -and (Ids) -eq 'app-one,app-two') 'publish-app updates its app, in its place'
    Assert ((Snap 'apps\app-one') -ceq $one -and (Entry 'app-one') -ceq $e1) 'the other app is untouched: files, times and catalog entry'
    Assert ((Catalog | Where-Object id -EQ 'app-two').channels.stable -eq 'apps/app-two/feed.json') 'the entry has the shape the catalog has (relative)'
    Tool publish-app -App (Join-Path $src 'three')
    Assert ($code -eq 0 -and (Ids) -eq 'app-one,app-two,app-three' -and (Snap 'apps\app-one') -ceq $one) 'publish-app adds a new app'
    $s = Snap
    New-App 'three-9' 'app-three' '0.4.0-dev.9' | Out-Null
    Tool publish-app -App (Join-Path $src 'three-9')
    Assert ($code -ne 0 -and $o -match 'app-three would go from 0\.4\.0-dev\.10 to 0\.4\.0-dev\.9' -and (Snap) -ceq $s) 'publish-app refuses a lower version of its own app (dev.9 under dev.10)'
    Tool publish-app -App (Join-Path $src 'three-9') -Downgrade app-two
    Assert ($code -ne 0 -and (Snap) -ceq $s) 'and naming another app does not help'
    New-App 'three-new' 'app-three' '0.4.0' | Out-Null
    Tool publish-app -App (Join-Path $src 'three-new') -Platforms 'windows-x86_64,amiga-68k'
    Assert ($code -ne 0 -and $o -match 'FAILED to pack app-three' -and (Snap) -ceq $s) 'a failed pack leaves everything as it was'
    Tool publish-app -App (Join-Path $src 'three-new') -Platforms 'windows-x86_64,android-aarch64'
    Assert ($code -eq 0 -and (Ver 'app-three') -eq '0.4.0') 'the release goes over its dev build'
    $s = Snap; New-App 'three-next' 'app-three' '0.4.1' | Out-Null
    Tool publish-app -App (Join-Path $src 'three-next')
    Assert ($code -ne 0 -and $o -match 'would lose android-aarch64' -and (Snap) -ceq $s) 'a platform is not lost by forgetting to name it'
    @{ apps = @(@{ repo = $src; dist = 'one' }, @{ repo = $src; dist = 'two' }, @{ repo = $src; dist = 'three-next' }) } | ConvertTo-Json -Depth 5 | Set-Content "$root\apps.json"
    Tool catalog -Linkable
    Assert ($code -ne 0 -and $o -match 'app-three 0\.4\.0 is there for .* would lose android-aarch64' -and (Snap) -ceq $s) 'nor by catalog, when apps.json does not name the platforms'
    Tool publish-app -App (Join-Path $src 'nothing')
    Assert ($code -ne 0 -and $o -match 'no built app' -and (Snap) -ceq $s) 'a folder with no app is refused'

    # `catalog` with one app that does not pack: that one keeps its published version, the others go on.
    New-App 'one-new' 'app-one' '1.1.0' | Out-Null; Set-Apps 'one-new', 'two', 'three-next'
    $l = Get-Content "$root\apps.json" -Raw | ConvertFrom-Json; $l.apps[2].platforms = @('amiga-68k'); $l | ConvertTo-Json -Depth 5 | Set-Content "$root\apps.json"
    $e3 = Entry 'app-three'
    Tool catalog -Linkable
    Assert ($code -ne 0 -and (Ids) -eq 'app-one,app-two,app-three' -and (Ver 'app-one') -eq '1.1.0' -and (Ver 'app-three') -eq '0.4.0' -and (Entry 'app-three') -ceq $e3) 'catalog keeps an app that does not pack, and packs the others'

    # What is published but cannot be read is never overwritten by guess.
    Set-Apps 'one', 'two', 'three-next'; [IO.File]::WriteAllText("$root\apps\app-one\feed.json", 'not json'); $s = Snap
    Tool catalog -Linkable
    Assert ($code -ne 0 -and $o -match 'app-one would go from \(unknown version\)' -and (Snap) -ceq $s) 'an app whose published version cannot be read has to be named'
    [IO.File]::WriteAllText("$root\catalog.json", '{ broken'); $s = Snap
    Tool publish-app -App (Join-Path $src 'two')
    Assert ($code -ne 0 -and $o -match 'cannot read' -and (Snap) -ceq $s) 'an unreadable catalog is refused, not replaced'
} finally { Remove-Item -LiteralPath $t -Recurse -Force -ErrorAction SilentlyContinue }
if ($script:fail) { "$($script:fail) failed"; exit 1 }
'all passed'
