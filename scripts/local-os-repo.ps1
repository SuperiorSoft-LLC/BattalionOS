# SPDX-License-Identifier: MPL-2.0
#Requires -Version 7
# BOS-LOCALREPO-1: a LOCAL repo for BattalionOS itself: an OS update feed and an app catalog served from this PC, so an OS
# update and an app install can be tested end to end with no GitHub release. See docs/local-repo.md.
#
#   scripts/local-os-repo.ps1 keys                                   make the LOCAL TEST key (once; never a real signing key)
#   scripts/local-os-repo.ps1 build -Version 0.90.1 [-Ref <branch|commit>] [-NoPublish] [-Notes '...']
#                                                                    build the OS MSI from a ref, sign it, write os\<v>\latest.json
#   scripts/local-os-repo.ps1 publish -Version 0.90.1                os\latest.json now offers that build
#   scripts/local-os-repo.ps1 catalog [-BuildApps]                   pack the apps of apps.json, sign them, write catalog.json
#   scripts/local-os-repo.ps1 serve [-Foreground] | stop             the loopback server on 127.0.0.1:18981
#   scripts/local-os-repo.ps1 install -Version 0.90.0 [-Instance t]  install that build into a SANDBOXED test instance
#   scripts/local-os-repo.ps1 start | update | check [-Instance t]   start it; ask it to update now; print its update state
#   scripts/local-os-repo.ps1 demo [-From 0.90.0] [-To 0.90.1] [-Cleanup]
#                                                                    the scenario: install N, publish N+1, the instance updates
#   scripts/local-os-repo.ps1 status | clean [-Instance t] [-Build] [-Everything]
#
# Layout (<Root>, default %USERPROFILE%\BattalionOS Files\Dev\local-repo):
#   keys\        local-test.key (+ .pub): the local test key (minisign, no password). It signs the OS MSI and every app. NEVER served.
#   os\          latest.json (what the feed offers now) and <version>\ (MSI, .sig, latest.json, build.json)
#   apps\<id>\   each app's .bosapp, .minisig and feed.json;   catalog.json (+ .minisig) at the root
#   work\        src (a throwaway worktree of the ref being built) and target (its cargo target). instances\: test instances.
#
# Safety: the test MSI has its OWN identity (scripts/local-repo/identity.json: product name, identifier, upgrade code), so it
# never upgrades, replaces or shares a shortcut with an installed BattalionOS. The test instance runs with HOME, USERPROFILE,
# APPDATA, LOCALAPPDATA and BATTALION_HOME in its own folder and INFANTRY_*, AGENTHQ_* and BATTALION_* removed. Only a test
# build (cargo feature `test-update`) reads the local feed and trusts the local key; a release build has no such door
# (crates/battalion-desktop/tests/local_repo_guard.rs). Loopback only. Processes are stopped by pid, never by image name.
param(
    [Parameter(Position = 0, Mandatory)][ValidateSet('keys', 'build', 'publish', 'catalog', 'serve', 'stop', 'install', 'start', 'update', 'check', 'demo', 'status', 'clean')][string]$Command,
    [string]$Root = (Join-Path $env:USERPROFILE 'BattalionOS Files\Dev\local-repo'),
    [int]$Port = 18981,
    [int]$CdpPort = 18982,
    [string]$Version,
    [string]$Ref = 'HEAD',
    [string]$Notes = 'local repo test build',
    [switch]$NoPublish,
    [switch]$BuildApps,
    [switch]$Foreground,
    [string]$Instance = 'test',
    [string]$From = '0.90.0',
    [string]$To = '0.90.1',
    [switch]$SkipCatalog,
    [switch]$Cleanup,
    [switch]$Build,
    [switch]$Everything,
    [int]$MinFreeGb = 10,
    [int]$WaitSec = 240
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$here = Join-Path $PSScriptRoot 'local-repo'
function Fail([string]$why) { Write-Host "local-os-repo: $why" -ForegroundColor Red; exit 1 }
function Say([string]$m) { Write-Host "local-os-repo: $m" }
foreach ($bad in 'battalionos-signing', '.infantry-keys') { if ($Root -like "*$bad*") { Fail "refused: $Root is inside $bad (the real signing keys are the owner's; this repo uses its own test key)" } }
if ($Port -eq 18990 -or $CdpPort -eq 18990) { Fail 'refused: port 18990 belongs to the owner''s BattalionOS' }
New-Item -ItemType Directory -Force $Root | Out-Null
$Root = (Resolve-Path $Root).Path
$keys = Join-Path $Root 'keys'; $osDir = Join-Path $Root 'os'; $appsDir = Join-Path $Root 'apps'
$work = Join-Path $Root 'work'; $target = Join-Path $work 'target'; $src = Join-Path $work 'src'; $logs = Join-Path $Root 'logs'
$key = Join-Path $keys 'local-test.key'; $pub = "$key.pub"
$base = "http://127.0.0.1:$Port"
$identity = Get-Content (Join-Path $here 'identity.json') -Raw | ConvertFrom-Json
$product = $identity.productName
$inst = Join-Path $Root "instances\$Instance"
if ($Instance -notmatch '^[A-Za-z0-9_-]{1,32}$') { Fail "-Instance '$Instance': letters, digits, - and _ only" }

# REF-SH-1 (as scripts/bos-dev.ps1): a pid is ours only with the start time we recorded.
function Mark($p) { [pscustomobject]@{ id = $p.Id; start = (Get-Process -Id $p.Id).StartTime.Ticks } }
function Test-Ours($m) { if (-not $m) { return $false }; $x = Get-Process -Id $m.id -ErrorAction SilentlyContinue; [bool]($x -and $x.StartTime.Ticks -eq [int64]$m.start) }
function Stop-Tree($id) { $ErrorActionPreference = 'Continue'; & taskkill.exe /PID $id /T /F 2>&1 | Out-Null }
function Invoke-Native([string]$exe) { $ErrorActionPreference = 'Continue'; & $exe @args; if ($LASTEXITCODE) { throw "$exe exited $LASTEXITCODE" } }
function Write-Json($obj, [string]$path) { $t = "$path.tmp"; $obj | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $t -Encoding utf8NoBOM; Move-Item -LiteralPath $t $path -Force }
function Test-Port([int]$p) { try { $c = [Net.Sockets.TcpClient]::new('127.0.0.1', $p); $c.Close(); $true } catch { $false } }
function Pub-B64 { if (-not (Test-Path $pub)) { Fail "no local test key yet: run 'scripts/local-os-repo.ps1 keys' first" }; [Convert]::ToBase64String([IO.File]::ReadAllBytes($pub)) }
function Check-Disk { $free = [math]::Floor((Get-Item $Root).PSDrive.Free / 1GB); if ($free -lt $MinFreeGb) { Fail "only $free GB free; this needs $MinFreeGb GB (clean with: scripts/local-os-repo.ps1 clean -Build)" } }

function Get-BosPack {
    $exe = Join-Path $target 'debug\bos-pack.exe'
    if (-not (Test-Path $exe)) {
        Check-Disk
        Say 'building bos-pack (once)...'
        $env:CARGO_TARGET_DIR = $target
        Push-Location $repo
        try { Invoke-Native cargo build -q -p battalion-host --bin bos-pack } finally { Pop-Location; Remove-Item Env:CARGO_TARGET_DIR }
    }
    $exe
}

function Do-Keys {
    New-Item -ItemType Directory -Force $keys | Out-Null
    if (-not (Test-Path $key)) { Invoke-Native (Get-BosPack) --new-key $key } else { Say "the local test key is there already ($key)" }    Say "public key line: $((Get-Content $pub)[1])"
}

function Do-Publish([string]$v) {
    $l = Join-Path $osDir "$v\latest.json"
    if (-not (Test-Path $l)) { Fail "no build $v in $osDir (build it first)" }
    Copy-Item -LiteralPath $l "$osDir\latest.json.tmp" -Force; Move-Item "$osDir\latest.json.tmp" (Join-Path $osDir 'latest.json') -Force
    Say "published $v : $base/os/latest.json now offers it"
}

function Do-Build([string]$v) {
    if ($v -notmatch '^\d+\.\d+\.\d+$') { Fail '-Version must be major.minor.patch' }
    if (-not (Test-Path $key)) { Do-Keys }
    Check-Disk
    $sha = (& git -C $repo rev-parse --verify "$Ref^{commit}").Trim()
    if ($LASTEXITCODE -or -not $sha) { Fail "no such ref: $Ref" }
    New-Item -ItemType Directory -Force $work, $osDir, $logs | Out-Null
    # The source is the ref's, in a throwaway worktree; the build tooling (release-os.ps1, the identity) is this checkout's.
    if (-not (Test-Path (Join-Path $src '.git'))) { Invoke-Native git -C $repo worktree add --detach $src $sha }
    else { Invoke-Native git -C $src reset -q --hard; Invoke-Native git -C $src clean -q -fd; Invoke-Native git -C $src checkout -q --detach $sha }
    Copy-Item (Join-Path $repo 'packaging\release-os.ps1') (Join-Path $src 'packaging\release-os.ps1') -Force
    $plan = Join-Path $work 'first-run.json'
    Write-Json ([ordered]@{ sources = @("$base/catalog.json"); apps = @() }) $plan
    $out = Join-Path $osDir $v
    Remove-Item -Recurse -Force $out -ErrorAction SilentlyContinue
    Say "building BattalionOS $v from $Ref ($($sha.Substring(0, 12))) as $product (a test identity)..."
    foreach ($n in 'BATTALION_UPDATER_KEY_FILE', 'BATTALION_UPDATER_KEY_PASSWORD', 'TAURI_SIGNING_PRIVATE_KEY', 'TAURI_SIGNING_PRIVATE_KEY_PATH') { Remove-Item "Env:$n" -ErrorAction SilentlyContinue }
    $env:CARGO_TARGET_DIR = $target
    try {
        Invoke-Native pwsh -NoProfile -File (Join-Path $src 'packaging\release-os.ps1') -Version $v -OutDir $out -Notes $Notes `
            -BaseUrl "$base/os/$v/" -TestBuild -NoSign -FirstRun $plan -Overlay (Join-Path $here 'identity.json')
    } finally { Remove-Item Env:CARGO_TARGET_DIR; Invoke-Native git -C $src reset -q --hard }
    # Sign with the local test key and write latest.json in the feed's format (what release-os.ps1 writes for a release):
    # the signature is the base64 of the .minisig text, as the Tauri signer's .sig is.
    $msiName = "${product}_${v}_x64_en-US.msi"; $msi = Join-Path $out $msiName
    if (-not (Test-Path $msi)) { Fail "the build made no $msiName" }
    Invoke-Native node (Join-Path $here 'sign-file.mjs') $msi $key | Out-Null
    $sig = [Convert]::ToBase64String([IO.File]::ReadAllBytes("$msi.minisig"))
    [IO.File]::WriteAllText("$msi.sig", $sig)
    Write-Json ([ordered]@{ version = $v; notes = $Notes; pub_date = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
            platforms = [ordered]@{ 'windows-x86_64' = [ordered]@{ signature = $sig; url = "$base/os/$v/$msiName" } } }) (Join-Path $out 'latest.json')
    Write-Json ([ordered]@{ version = $v; ref = $Ref; commit = $sha; product = $product; builtAt = (Get-Date).ToUniversalTime().ToString('o') }) (Join-Path $out 'build.json')
    Say "built $v into $out"
    if (-not $NoPublish) { Do-Publish $v }
}

function Read-AppList {
    $f = Join-Path $Root 'apps.json'
    if (-not (Test-Path $f)) { $f = Join-Path $here 'apps.example.json' }
    (Get-Content $f -Raw | ConvertFrom-Json).apps
}

function Do-Catalog {
    if (-not (Test-Path $key)) { Do-Keys }
    $bosPack = Get-BosPack
    New-Item -ItemType Directory -Force $appsDir | Out-Null
    $entries = @()
    foreach ($a in Read-AppList) {
        $r = $a.repo -replace '^~', $env:USERPROFILE
        if (-not (Test-Path $r)) { Write-Warning "skipped: no checkout at $r"; continue }
        $dist = Join-Path $r $a.dist
        $commit = (& git -C $r rev-parse HEAD 2>$null)
        if ($BuildApps) {
            # Built from the checkout's HEAD in an export under work\apps, never in the checkout itself.
            $exp = Join-Path $work ("apps\" + (Split-Path $r -Leaf))
            Remove-Item -Recurse -Force $exp -ErrorAction SilentlyContinue; New-Item -ItemType Directory -Force $exp | Out-Null
            $tar = Join-Path $work 'app-export.tar'
            Invoke-Native git -C $r archive -o $tar HEAD; Invoke-Native tar -xf $tar -C $exp; Remove-Item $tar
            Push-Location $exp
            try { Invoke-Native pnpm install --frozen-lockfile --silent; Invoke-Native pnpm build } finally { Pop-Location }
            $dist = Join-Path $exp $a.dist
        }
        if (-not (Test-Path (Join-Path $dist 'app.json'))) { Write-Warning "skipped: no built app at $dist (build it, or pass -BuildApps)"; continue }
        $m = Get-Content (Join-Path $dist 'app.json') -Raw | ConvertFrom-Json
        $out = Join-Path $appsDir $m.id
        Remove-Item -Recurse -Force $out -ErrorAction SilentlyContinue
        Invoke-Native $bosPack $dist --out $out --key $key --base-url "$base/apps/$($m.id)/" --platforms windows-x86_64 --channel stable | Out-Null
        $e = Get-Content (Join-Path $out 'catalog-entry.json') -Raw | ConvertFrom-Json
        if ($m.permissions -and -not $e.permissions) { $e | Add-Member -NotePropertyName permissions -NotePropertyValue @($m.permissions) }
        if ($m.license -and -not $e.license) { $e | Add-Member -NotePropertyName license -NotePropertyValue $m.license }
        $entries += $e
        Write-Json ([ordered]@{ repo = $r; commit = "$commit".Trim(); dist = $dist; version = $m.version; built = [bool]$BuildApps }) (Join-Path $out 'source.json')
        Say "packed $($m.id) $($m.version)"
    }
    if (-not $entries) { Fail 'no app was packed' }
    $cat = Join-Path $Root 'catalog.json'
    Write-Json ([ordered]@{ schema = 2; apps = $entries }) $cat
    Invoke-Native node (Join-Path $here 'sign-file.mjs') $cat $key | Out-Null
    Say "catalog: $base/catalog.json ($($entries.Count) apps, signed with the local test key)"
}

$serveFile = Join-Path $Root 'serve.json'
function Do-Serve {
    if ((Test-Path $serveFile) -and (Test-Ours (Get-Content $serveFile -Raw | ConvertFrom-Json))) { Say "already serving on $base/"; return }
    if (Test-Port $Port) { Fail "port $Port is taken by something else; pass -Port" }
    New-Item -ItemType Directory -Force $logs, $osDir, $appsDir | Out-Null
    $py = (Get-Command python -ErrorAction SilentlyContinue).Source
    if (-not $py) { Fail 'python is not on PATH (the server is scripts/local-repo/serve.py)' }
    $args_ = @('-I', (Join-Path $here 'serve.py'), $Root, "$Port")
    if ($Foreground) { & $py @args_; return }
    # Started through the shell (no handle inheritance) with cmd writing the output to a log file: the caller's own output (a
    # terminal, or a pipe reading this script) is never inherited and held open by the server.
    $q = { param($s) '"' + $s + '"' }
    $line = (@($py) + $args_ | ForEach-Object { & $q $_ }) -join ' '
    $p = Start-Process -FilePath cmd.exe -ArgumentList ('/c "' + $line + ' > ' + (& $q (Join-Path $logs 'serve.log')) + ' 2>&1"') -WindowStyle Hidden -PassThru
    for ($i = 0; $i -lt 50 -and -not (Test-Port $Port); $i++) { Start-Sleep -Milliseconds 100 }
    if (-not (Test-Port $Port)) { Stop-Tree $p.Id; Fail "the server did not start; see $logs\serve.log" }
    Write-Json (Mark $p) $serveFile
    Say "serving $Root on $base/ (pid $($p.Id); os/, apps/ and catalog.json only; keys are never served)"
}
function Do-Stop {
    if ((Test-Path $serveFile) -and (Test-Ours (Get-Content $serveFile -Raw | ConvertFrom-Json))) { Stop-Tree (Get-Content $serveFile -Raw | ConvertFrom-Json).id; Say 'server stopped' } else { Say 'no server of ours was running' }
    Remove-Item $serveFile -ErrorAction SilentlyContinue
}

# ---- the sandboxed test instance ----
function Get-Installed { Get-ChildItem 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall' -ErrorAction SilentlyContinue | Get-ItemProperty | Where-Object { $_.DisplayName -eq $product } }
function Inst-Exe { Get-ChildItem (Join-Path $inst 'app') -Filter *.exe -File -ErrorAction SilentlyContinue | Where-Object { $_.Name -notmatch '^unins' } | Select-Object -First 1 }
function Inst-Pids { $dir = (Join-Path $inst 'app') + '\'; @(Get-CimInstance Win32_Process -Filter "Name LIKE '%.exe'" | Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith($dir, [StringComparison]::OrdinalIgnoreCase) -and $_.CommandLine -notmatch 'bos-app-worker' } | ForEach-Object { $_.ProcessId }) }

function Do-Install([string]$v) {
    $msi = Join-Path $osDir "$v\${product}_${v}_x64_en-US.msi"
    if (-not (Test-Path $msi)) { Fail "no build $v ($msi); build it first" }
    $have = Get-Installed
    if ($have) { Fail "$product $($have.DisplayVersion) is installed already (clean first: scripts/local-os-repo.ps1 clean -Instance $Instance)" }
    foreach ($d in 'home', 'os', 'roaming', 'local', 'app', 'logs') { New-Item -ItemType Directory -Force (Join-Path $inst $d) | Out-Null }
    # The instance's OS settings: the local catalog, and loopback http allowed (AND-2's developer setting) for it and the feed.
    Write-Json ([ordered]@{ armory = [ordered]@{ sources = @("$base/catalog.json"); devAllowLoopbackHttp = $true } }) (Join-Path $inst 'os\os.json')
    Say "installing $product $v into $inst\app (per user, no admin)..."
    $p = Start-Process msiexec.exe -ArgumentList @('/i', "`"$msi`"", '/qn', 'INSTALL_INFANTRY=0', "INSTALLDIR=`"$(Join-Path $inst 'app')`"", '/l*v', "`"$(Join-Path $inst "logs\msi-install-$v.log")`"") -Wait -PassThru
    if ($p.ExitCode) { Fail "msiexec exited $($p.ExitCode); see $inst\logs\msi-install-$v.log" }
    Say "installed $v ($((Inst-Exe).FullName))"
}

function Do-Start {
    $exe = Inst-Exe
    if (-not $exe) { Fail "nothing installed in $inst (install first)" }
    if (Inst-Pids) { Say "the test instance runs already (pid $((Inst-Pids) -join ','))"; return }
    if (Test-Port $CdpPort) { Fail "port $CdpPort is taken; pass -CdpPort" }
    # The instance's environment is set on THIS (short-lived) script process, then the OS is started through the shell: it
    # inherits the environment but no handle (the caller's output is never held open by it).
    $pubB64 = Pub-B64
    Get-ChildItem Env: | Where-Object { $_.Name -match '^(INFANTRY_|AGENTHQ_|BATTALION_)' } | ForEach-Object { Remove-Item "Env:$($_.Name)" }
    $env:BATTALION_HOME = Join-Path $inst 'os'
    $env:HOME = Join-Path $inst 'home'; $env:USERPROFILE = Join-Path $inst 'home'
    $env:APPDATA = Join-Path $inst 'roaming'; $env:LOCALAPPDATA = Join-Path $inst 'local'
    # Test build only (cargo feature test-update): the local feed and key. The pre-release list points here too, so the
    # instance never asks GitHub for anything.
    $env:BATTALION_OS_UPDATE_FEED = "$base/os/latest.json"
    $env:BATTALION_OS_UPDATE_PUBKEY = $pubB64
    $env:BATTALION_OS_UPDATE_PRERELEASE_LIST = "$base/os/releases.json"
    $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$CdpPort"
    $p = Start-Process -FilePath $exe.FullName -WorkingDirectory (Join-Path $inst 'app') -PassThru
    Write-Json (Mark $p) (Join-Path $inst 'pid.json')
    $ok = $false
    for ($i = 0; $i -lt 120 -and -not $ok; $i++) { Start-Sleep -Milliseconds 500; $ok = [bool](Cdp-Main) }
    if (-not $ok) { Fail "the test instance did not open its window in 60 s (pid $($p.Id))" }
    Say "test instance started (pid $($p.Id)); its data is in $inst"
}

# CDP into the instance's main window (WebView2 remote debugging on 127.0.0.1:$CdpPort, this instance only).
function Cdp-Main {
    try { $all = @(Invoke-RestMethod "http://127.0.0.1:$CdpPort/json" -TimeoutSec 3) } catch { return $null }
    $all | Where-Object { $_.type -eq 'page' -and $_.url -match '^(https?://tauri\.localhost|tauri://localhost)/?(index\.html)?([?#].*)?$' } | Select-Object -First 1
}
function Cdp-Eval([string]$expr, [int]$TimeoutMs = 30000, [switch]$NoWait) {
    $t = Cdp-Main
    if (-not $t) { throw 'the test instance has no main window to talk to' }
    $ws = [Net.WebSockets.ClientWebSocket]::new()
    try {
        $ws.ConnectAsync([Uri]$t.webSocketDebuggerUrl, [Threading.CancellationToken]::None).Wait()
        $j = @{ id = 1; method = 'Runtime.evaluate'; params = @{ expression = $expr; returnByValue = $true; awaitPromise = (-not $NoWait) } } | ConvertTo-Json -Depth 6 -Compress
        $b = [Text.Encoding]::UTF8.GetBytes($j)
        $ws.SendAsync([ArraySegment[byte]]::new($b), 'Text', $true, [Threading.CancellationToken]::None).Wait()
        if ($NoWait) { Start-Sleep -Milliseconds 500; return $null }
        $cts = [Threading.CancellationTokenSource]::new($TimeoutMs); $buf = [byte[]]::new(1MB)
        while ($true) {
            $sb = [Text.StringBuilder]::new()
            do { $r = $ws.ReceiveAsync([ArraySegment[byte]]::new($buf), $cts.Token).GetAwaiter().GetResult(); [void]$sb.Append([Text.Encoding]::UTF8.GetString($buf, 0, $r.Count)) } until ($r.EndOfMessage)
            $m = $sb.ToString() | ConvertFrom-Json
            if ($m.id -eq 1) {
                if ($m.result.exceptionDetails) { throw "page error: $($m.result.exceptionDetails.exception.description)" }
                return $m.result.result.value
            }
        }
    } finally { $ws.Dispose() }
}
function Os-State([switch]$Check) {
    $cmd = if ($Check) { 'os_update_check' } else { 'os_update_state' }
    $v = Cdp-Eval "window.__TAURI__.core.invoke('$cmd').then(function (s) { return JSON.stringify(s) }, function (e) { return JSON.stringify({ error: String(e) }) })"
    $v | ConvertFrom-Json
}
function Do-Check { $s = Os-State -Check; Say ("running {0}; feed offers {1}" -f $s.current, $(if ($s.available) { $s.available.version } else { 'nothing newer' })); $s }

function Do-Update {
    $s = Os-State -Check
    if (-not $s.available) { Fail "the instance ($($s.current)) sees no newer build on $base/os/latest.json$(if ($s.error) { ": $($s.error)" })" }
    $from = $s.current; $want = $s.available.version
    $old = @(Inst-Pids)
    $log = Join-Path $inst 'os\logs\os-update.log'
    $before = if (Test-Path $log) { (Get-Content $log).Count } else { 0 }
    Say "updating $from -> $want (download, signature check with the local key, installer, relaunch)..."
    Cdp-Eval "window.__TAURI__.core.invoke('os_update_install')" -NoWait | Out-Null
    $t0 = Get-Date; $gone = $false
    while (((Get-Date) - $t0).TotalSeconds -lt $WaitSec -and -not $gone) { Start-Sleep 1; $gone = -not ($old | Where-Object { Get-Process -Id $_ -ErrorAction SilentlyContinue }) }
    if (-not $gone) { Fail "the old OS ($from) did not exit in $WaitSec s" }
    Say "the old OS exited after $([math]::Round(((Get-Date) - $t0).TotalSeconds)) s; waiting for the installer and the relaunch..."
    $new = $null
    while (((Get-Date) - $t0).TotalSeconds -lt $WaitSec -and -not $new) { Start-Sleep 1; $n = @(Inst-Pids | Where-Object { $old -notcontains $_ }); if ($n -and (Cdp-Main)) { $new = $n } }
    $res = [ordered]@{ from = $from; to = $want; seconds = [math]::Round(((Get-Date) - $t0).TotalSeconds) }
    $lines = if (Test-Path $log) { @(Get-Content $log | Select-Object -Skip $before) } else { @() }
    $res.installerExit = ($lines | Select-String 'msiexec exit (\d+)' | Select-Object -Last 1 | ForEach-Object { [int]$_.Matches[0].Groups[1].Value })
    $res.relaunched = [bool]$new
    if ($new) {
        Start-Sleep 10   # healthy = still up after a while, its window answers and its IPC works
        $after = Os-State
        $res.running = $after.current
        $res.alive = [bool](@(Inst-Pids) | Where-Object { $new -contains $_ })
        $res.windowOk = (Cdp-Eval "document.readyState + ':' + (document.body ? document.body.innerText.length : 0)")
    }
    $res.installedVersion = (Get-Installed).DisplayVersion
    Write-Json $res (Join-Path $inst 'update-result.json')
    $res
}

function Do-StopInstance {
    $pf = Join-Path $inst 'pid.json'
    if ((Test-Path $pf) -and (Test-Ours (Get-Content $pf -Raw | ConvertFrom-Json))) { Stop-Tree (Get-Content $pf -Raw | ConvertFrom-Json).id }
    # The relaunched OS (started by the installer helper) is ours too: matched by its own executable path under the instance.
    foreach ($id in Inst-Pids) { Stop-Tree $id }
    $dir = (Join-Path $inst 'app') + '\'
    Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith($dir, [StringComparison]::OrdinalIgnoreCase) } | ForEach-Object { Stop-Tree $_.ProcessId }
}

function Do-Clean {
    Do-StopInstance
    $have = Get-Installed
    if ($have) {
        $code = Split-Path $have.PSPath -Leaf
        $p = Start-Process msiexec.exe -ArgumentList @('/x', $code, '/qn') -Wait -PassThru
        Say "uninstalled $product $($have.DisplayVersion) (msiexec exit $($p.ExitCode))"
    }
    Remove-Item -Recurse -Force $inst -ErrorAction SilentlyContinue
    # Tauri's own data folders of the TEST identifier only (WebView2 profile); never the installed BattalionOS's.
    foreach ($d in $env:LOCALAPPDATA, $env:APPDATA) { Remove-Item -Recurse -Force (Join-Path $d $identity.identifier) -ErrorAction SilentlyContinue }
    Say "instance '$Instance' removed"
    if ($Build -or $Everything) {
        Do-Stop
        if (Test-Path $src) { & git -C $repo worktree remove --force $src 2>$null; Remove-Item -Recurse -Force $src -ErrorAction SilentlyContinue; & git -C $repo worktree prune }
        Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
        Say "build folders removed ($work)"
    }
    if ($Everything) {
        foreach ($d in $osDir, $appsDir, $logs, (Join-Path $Root 'catalog.json'), (Join-Path $Root 'catalog.json.minisig')) { Remove-Item -Recurse -Force $d -ErrorAction SilentlyContinue }
        Say "feed and catalog removed; the local test key stays in $keys (delete it by hand if you want a new one)"
    }
}

function Do-Status {
    $srv = (Test-Path $serveFile) -and (Test-Ours (Get-Content $serveFile -Raw | ConvertFrom-Json))
    $l = Join-Path $osDir 'latest.json'
    Say ("root      {0}" -f $Root)
    Say ("key       {0}" -f $(if (Test-Path $pub) { (Get-Content $pub)[1] } else { 'none (run keys)' }))
    Say ("server    {0}" -f $(if ($srv) { "$base/ (running)" } else { 'stopped' }))
    Say ("feed      {0}" -f $(if (Test-Path $l) { "offers $((Get-Content $l -Raw | ConvertFrom-Json).version)" } else { 'nothing published' }))
    Say ("builds    {0}" -f ((Get-ChildItem $osDir -Directory -ErrorAction SilentlyContinue | ForEach-Object Name) -join ', '))
    Say ("catalog   {0}" -f $(if (Test-Path (Join-Path $Root 'catalog.json')) { ((Get-Content (Join-Path $Root 'catalog.json') -Raw | ConvertFrom-Json).apps.id -join ', ') } else { 'none' }))
    $have = Get-Installed
    Say ("instance  {0}" -f $(if ($have) { "$product $($have.DisplayVersion) in $inst; running: $(if (Inst-Pids) { 'yes' } else { 'no' })" } else { 'none installed' }))
}

function Do-Demo {
    $steps = [ordered]@{}
    function Step([string]$name, [bool]$ok, [string]$detail = '') { $steps[$name] = $ok; Write-Host ("{0} {1}{2}" -f $(if ($ok) { 'PASS' } else { 'FAIL' }), $name, $(if ($detail) { " - $detail" } else { '' })) -ForegroundColor $(if ($ok) { 'Green' } else { 'Red' }) }
    if (-not (Test-Path $key)) { Do-Keys }
    foreach ($v in $From, $To) { if (-not (Test-Path (Join-Path $osDir "$v\latest.json"))) { $script:Version = $v; $script:NoPublish = $true; Do-Build $v } }
    if (-not $SkipCatalog) { Do-Catalog }
    Do-Serve
    Do-Publish $From
    if (Get-Installed) { Do-Clean }
    Do-Install $From
    Do-Start
    $s = Do-Check
    Step "N=$From installed and running" ($s.current -eq $From) "running $($s.current)"
    Step 'feed offering N shows no update' (-not $s.available)
    if (-not $SkipCatalog) {
        $cat = Cdp-Eval "window.__TAURI__.core.invoke('os_catalog').then(function (c) { return JSON.stringify(c) }, function (e) { return JSON.stringify({ error: String(e) }) })" | ConvertFrom-Json
        $ids = @($cat.apps | ForEach-Object { if ($_.id) { $_.id } elseif ($_.app) { $_.app.id } })
        Step 'local catalog lists the local apps' ($ids.Count -gt 0) ($ids -join ', ')
    }
    Do-Publish $To
    $s = Do-Check
    Step "feed offering N+1=$To is seen" ($s.available.version -eq $To)
    $r = Do-Update
    Step 'installer ran and exited 0' ($r.installerExit -eq 0) "msiexec exit $($r.installerExit)"
    Step 'the OS relaunched' $r.relaunched "$($r.seconds) s from the click"
    Step "relaunched OS runs N+1=$To" ($r.running -eq $To) "running $($r.running), installed $($r.installedVersion)"
    Step 'relaunched OS healthy after 10 s (alive, window, IPC)' ($r.alive -and "$($r.windowOk)".StartsWith('complete')) "window $($r.windowOk)"
    $fail = @($steps.Values | Where-Object { -not $_ }).Count
    Write-Json ([ordered]@{ from = $From; to = $To; steps = $steps; update = $r; at = (Get-Date).ToUniversalTime().ToString('o') }) (Join-Path $Root 'demo-result.json')
    Say "demo: $($steps.Count - $fail)/$($steps.Count) PASS; result in $Root\demo-result.json"
    if ($Cleanup) { Do-Clean; Do-Stop }
    if ($fail) { exit 1 }
}

switch ($Command) {
    'keys' { Do-Keys }
    'build' { if (-not $Version) { Fail 'build needs -Version' }; Do-Build $Version }
    'publish' { if (-not $Version) { Fail 'publish needs -Version' }; Do-Publish $Version }
    'catalog' { Do-Catalog }
    'serve' { Do-Serve }
    'stop' { Do-Stop }
    'install' { if (-not $Version) { Fail 'install needs -Version' }; Do-Install $Version }
    'start' { Do-Start }
    'check' { Do-Check | ConvertTo-Json -Depth 5 }
    'update' { Do-Update | ConvertTo-Json -Depth 5 }
    'demo' { Do-Demo }
    'status' { Do-Status }
    'clean' { Do-Clean }
}
