# SPDX-License-Identifier: MPL-2.0
#Requires -Version 7
# BOS-LOCALREPO-1: a LOCAL repo for BattalionOS itself: an OS update feed and an app catalog served from this PC, so an OS
# update and an app install can be tested end to end with no GitHub release. See docs/local-repo.md.
#
#   scripts/local-os-repo.ps1 keys                                   make the LOCAL TEST key (once; never a real signing key)
#   scripts/local-os-repo.ps1 build -Version 0.90.1 [-Ref <branch|commit>] [-NoPublish] [-Notes '...']
#                                                                    build the OS MSI from a ref, sign it, write os\<v>\latest.json
#   scripts/local-os-repo.ps1 publish -Version 0.90.1                os\latest.json now offers that build
#   scripts/local-os-repo.ps1 publish-release -Msi <CI-signed .msi> [-Sig <.msi.sig>] [-Feed <CI latest.json>] [-Version v]
#                             [-ReleaseRoot <folder>]                OS-LOCAL-CHANNEL-1: place a CI-signed RELEASE MSI in a local repo
#                                                                    and write its os\latest.json for the `local` OS channel (a release
#                                                                    BattalionOS: Armory > Local repos, then Channel: local). Its own
#                                                                    folder (default ...\Dev\local-os-release), never the 0.90.x test
#                                                                    feed's, so the two never collide. The LOCAL TEST key is refused.
#   scripts/local-os-repo.ps1 publish-app -App <built app folder> [-Platforms a,b] [-Downgrade <id>]
#                                                                    THE way to publish: pack and sign that ONE app and put it in
#                                                                    catalog.json; every other app stays exactly as it is
#   scripts/local-os-repo.ps1 catalog [-BuildApps] [-Linkable] [-Remove <id,..>] [-Downgrade <id,..>]
#                                                                    pack EVERY app of apps.json and write catalog.json anew. Refused
#                                                                    (nothing written) when a published app would disappear or go to a
#                                                                    lower version, unless it is named in -Remove or -Downgrade.
#                                                                    -Linkable: relative urls only, so a release BattalionOS can
#                                                                    link this folder (Armory > Local repos > Add folder...)
#   scripts/local-os-repo.ps1 serve [-Foreground] | stop             the loopback server on 127.0.0.1:18981
#   scripts/local-os-repo.ps1 install -Version 0.90.0 [-Instance t]  install that build into a SANDBOXED test instance
#   scripts/local-os-repo.ps1 start | check | update [-Instance t]   start it (it polls the feed every -PollSec s); print what it
#                                                                    runs and what the feed offers; wait for it to take a newer build
#   scripts/local-os-repo.ps1 demo [-From 0.90.0] [-To 0.90.1] [-Cleanup]
#                                                                    the scenario: install N, publish N+1, the instance updates
#   scripts/local-os-repo.ps1 status | clean [-Instance t] [-Build] [-Everything]
#
# Layout (<Root>, default %USERPROFILE%\BattalionOS Files\Dev\local-repo):
#   keys\        local-test.key (+ .pub): the local test key (minisign, no password). It signs the OS MSI and every app. NEVER served.
#   os\          latest.json (what the feed offers now; latest-http.json: the same with server urls) and <version>\ (MSI, .sig, latest.json, build.json)
#   apps\<id>\   each app's .bosapp, .minisig and feed.json;   catalog.json (+ .minisig) at the root
#   work\        src (a throwaway worktree of the ref being built) and target (its cargo target). instances\: test instances.
#
# Safety: the test MSI has its OWN identity (scripts/local-repo/identity.json: product name, identifier, upgrade code), so it
# never upgrades, replaces or shares a shortcut with an installed BattalionOS. The test instance runs with HOME, USERPROFILE,
# APPDATA, LOCALAPPDATA and BATTALION_HOME in its own folder and INFANTRY_*, AGENTHQ_* and BATTALION_* removed. Only a test
# build (cargo feature `test-update`) reads the local feed and trusts the local key; a release build has no such door
# (crates/battalion-desktop/tests/local_repo_guard.rs). Loopback only. Processes are stopped by pid, never by image name.
param(
    [Parameter(Position = 0, Mandatory)][ValidateSet('keys', 'build', 'publish', 'publish-release', 'publish-app', 'catalog', 'serve', 'stop', 'install', 'start', 'update', 'check', 'demo', 'status', 'clean')][string]$Command,
    [string]$Root = (Join-Path $env:USERPROFILE 'BattalionOS Files\Dev\local-repo'),
    [int]$Port = 18981,
    [int]$PollSec = 5,
    [string]$Version,
    [string]$Ref = 'HEAD',
    [string]$Notes = 'local repo test build',
    [switch]$NoPublish,
    [switch]$BuildApps,
    [switch]$Linkable,
    [string]$App,
    [string[]]$Platforms,
    [string[]]$Remove,
    [string[]]$Downgrade,
    [switch]$Foreground,
    [string]$Instance = 'test',
    [string]$From = '0.90.0',
    [string]$To = '0.90.1',
    [switch]$SkipCatalog,
    [switch]$Cleanup,
    [switch]$Build,
    [switch]$Everything,
    [int]$MinFreeGb = 10,
    [int]$WaitSec = 240,
    [string]$Msi,
    [string]$Sig,
    [string]$Feed,
    [string]$ReleaseRoot = (Join-Path $env:USERPROFILE 'BattalionOS Files\Dev\local-os-release')
)
$notesGiven = $PSBoundParameters.ContainsKey('Notes')
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$here = Join-Path $PSScriptRoot 'local-repo'
# QA-GAP-WEBSITE-1 G21: every msiexec here runs with Restart Manager off, so an install or uninstall never closes the user's
# Explorer or other apps, and never reboots.
$msiNoRestart = @('MSIRESTARTMANAGERCONTROL=Disable', 'MSIDISABLERMRESTART=1', 'REBOOT=ReallySuppress', '/norestart')
. (Join-Path $repo 'packaging\msi-version.ps1')   # INTEG-13: the installed product's version is the mapped MSI version
. (Join-Path $repo 'packaging\test-doors.ps1')    # OS-UPDATE-0222: is an MSI a test build?
function Fail([string]$why) { Write-Host "local-os-repo: $why" -ForegroundColor Red; exit 1 }
function Say([string]$m) { Write-Host "local-os-repo: $m" }
foreach ($bad in 'battalionos-signing', '.infantry-keys') { if ($Root -like "*$bad*") { Fail "refused: $Root is inside $bad (the real signing keys are the owner's; this repo uses its own test key)" } }
if ($Port -eq 18990) { Fail 'refused: port 18990 belongs to the owner''s BattalionOS' }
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
    # LOCAL-PACK-1: an existing bos-pack is never trusted as is (an old one drops new app fields or refuses new apps).
    # cargo build runs every time and rebuilds what was edited. It compares file times only, so a binary built from another
    # checkout or commit can look fresh: then this checkout's own crates are cleaned first (dependencies stay built).
    $exe = Join-Path $target 'debug\bos-pack.exe'
    $stamp = "$exe.source"
    $tree = & git -C $repo rev-parse 'HEAD^{tree}'
    if ($LASTEXITCODE) { Fail "cannot read the commit of $repo, so bos-pack cannot be checked against its source" }
    $now = "$repo $tree"
    Check-Disk
    $env:CARGO_TARGET_DIR = $target
    Push-Location $repo
    try {
        if ((Test-Path $exe) -and (-not (Test-Path $stamp) -or (Get-Content $stamp -Raw).Trim() -ne $now)) {
            Say 'bos-pack was built from other source; rebuilding it...'
            $own = (Invoke-Native cargo metadata --no-deps --format-version 1 | ConvertFrom-Json).packages.name
            Invoke-Native cargo clean -q --profile dev @($own | ForEach-Object { '-p'; $_ })
        }
        Say 'building bos-pack...'
        Invoke-Native cargo build -q -p battalion-host --bin bos-pack
    } finally { Pop-Location; Remove-Item Env:CARGO_TARGET_DIR }
    Set-Content -LiteralPath $stamp $now
    $exe
}

function Do-Keys {
    New-Item -ItemType Directory -Force $keys | Out-Null
    if (-not (Test-Path $key)) { Invoke-Native (Get-BosPack) --new-key $key } else { Say "the local test key is there already ($key)" }    Say "public key line: $((Get-Content $pub)[1])"
}

function Do-Publish([string]$v) {
    $l = Join-Path $osDir "$v\latest.json"
    if (-not (Test-Path $l)) { Fail "no build $v in $osDir (build it first)" }
    # LOCAL-REPO-UP-1: os\latest.json names the installer relative to os\, so a BattalionOS that links this folder updates with no
    # server running. latest-http.json is the same offer with server urls, for the test instance (its feed is read over http).
    # A build made before this holds a server url: it is made relative here.
    $feed = Get-Content -LiteralPath $l -Raw | ConvertFrom-Json
    foreach ($p in @($feed.platforms.PSObject.Properties)) { $p.Value.url = $p.Value.url -replace '^http://127\.0\.0\.1:\d+/os/', '' }
    # OS-UPDATE-0222: an installed BattalionOS may link this folder. The only test build it may offer is this tool's own: the
    # LocalTest identity, signed with the local test key (an installed BattalionOS refuses that key).
    foreach ($p in @($feed.platforms.PSObject.Properties)) {
        $f = Join-Path $osDir $p.Value.url
        if ($f -notlike '*.msi') { continue }
        if (-not (Test-Path -LiteralPath $f -PathType Leaf)) { Fail "refused: $l offers $($p.Value.url), which is not in $osDir" }
        $own = (Split-Path $f -Leaf).StartsWith("${product}_") -and (Test-Path $pub) -and (Get-MinisignKeyId "$($p.Value.signature)") -eq (Get-MinisignKeyId (Get-Content $pub -Raw))
        if (-not $own) { try { Assert-NoTestDoors $f 'this repo' } catch { Fail "$_" } }
    }
    $http = $feed | ConvertTo-Json -Depth 10 | ConvertFrom-Json
    foreach ($p in @($http.platforms.PSObject.Properties)) { $p.Value.url = "$base/os/$($p.Value.url)" }
    Write-Json $http (Join-Path $osDir 'latest-http.json')
    Write-Json $feed (Join-Path $osDir 'latest.json')
    Say "published $v : $osDir\latest.json (and $base/os/latest-http.json) now offers it"
}

# OS-LOCAL-CHANNEL-1: the minisign key id (16 upper-case hex digits, as minisign prints it) of a .pub or .minisig text.
function Key-Id([string]$text) {
    $line = @($text -split "`r?`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ -and $_ -notmatch '^(untrusted|trusted) comment' })[0]
    if (-not $line) { return $null }
    try { $b = [Convert]::FromBase64String($line) } catch { return $null }
    if ($b.Length -lt 10) { return $null }
    $id = $b[2..9]; [array]::Reverse($id)
    ($id | ForEach-Object { $_.ToString('X2') }) -join ''
}

# OS-LOCAL-CHANNEL-1: a CI-signed release MSI into <ReleaseRoot>\os\<v>\ and <ReleaseRoot>\os\latest.json naming it by a path
# relative to the feed (what a release BattalionOS's `local` channel reads: a file inside the repo, verified under the release key
# it pins). The signature is the CI's .sig as is; a feed never carries a key. The 0.90.x test flow (build/publish, $Root) is not
# touched: this writes only under -ReleaseRoot, which must be another folder.
function Do-PublishRelease {
    foreach ($bad in 'battalionos-signing', '.infantry-keys') { if ($ReleaseRoot -like "*$bad*") { Fail "refused: $ReleaseRoot is inside $bad" } }
    if (-not $Msi) { Fail 'publish-release needs -Msi <the CI-signed BattalionOS MSI> (its .sig beside it, or -Sig)' }
    if (-not (Test-Path -LiteralPath $Msi -PathType Leaf)) { Fail "no MSI at $Msi" }
    $m = (Resolve-Path -LiteralPath $Msi).Path
    $sigPath = if ($Sig) { $Sig } else { "$m.sig" }
    if (-not (Test-Path -LiteralPath $sigPath -PathType Leaf)) { Fail "no signature at $sigPath (the CI release writes <msi>.sig beside the MSI; pass -Sig)" }
    $sigB64 = (Get-Content -LiteralPath $sigPath -Raw).Trim()
    try { $sigText = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($sigB64)) } catch { $sigText = '' }
    $sigId = Key-Id $sigText
    if (-not $sigId) { Fail "$sigPath is not a minisign signature (base64 of a .minisig, as the CI release writes it)" }
    if ((Test-Path $pub) -and (Key-Id (Get-Content $pub -Raw)) -eq $sigId) { Fail "refused: $m is signed by the LOCAL TEST key ($sigId). publish-release takes a CI-signed release MSI; a 0.90.x test build uses build/publish" }
    try { Assert-NoTestDoors $m 'publish-release' } catch { Fail "$_" }   # OS-UPDATE-0222: before anything is written
    New-Item -ItemType Directory -Force $ReleaseRoot | Out-Null
    $rr = (Resolve-Path $ReleaseRoot).Path
    if ($rr.TrimEnd('\') -ieq $Root.TrimEnd('\')) { Fail "refused: -ReleaseRoot is the test repo ($Root); its os\latest.json is the 0.90.x test feed. Use another folder" }
    # What the CI feed says (version, notes, the PQ signature of THIS installer), when its latest.json is given or beside the MSI.
    $ver = $Version; $n = $Notes; $extra = [ordered]@{}
    $ci = if ($Feed) { $Feed } else { Join-Path (Split-Path $m) 'latest.json' }
    if (Test-Path -LiteralPath $ci -PathType Leaf) {
        $l = Get-Content -LiteralPath $ci -Raw | ConvertFrom-Json
        if (-not $ver) { $ver = $l.version }
        if ($l.notes -and -not $notesGiven) { $n = $l.notes }
        $p = $l.platforms.'windows-x86_64-msi'; if (-not $p) { $p = $l.platforms.'windows-x86_64' }
        if ($p -and "$($p.signature)".Trim() -eq $sigB64) { foreach ($k in 'sigAlg', 'signaturePq') { if ($p.$k) { $extra[$k] = $p.$k } } }
        elseif ($Feed) { Fail "$ci does not carry the signature in $sigPath (another build's feed?)" }
    }
    if (-not $ver) { Fail 'publish-release needs -Version (no CI latest.json beside the MSI to read it from)' }
    $ver = $ver.TrimStart('v')
    if ($ver -notmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?$') { Fail "-Version '$ver' is not major.minor.patch[-pre]" }
    $osR = Join-Path $rr 'os'; $dir = Join-Path $osR $ver; $name = Split-Path $m -Leaf
    New-Item -ItemType Directory -Force $dir | Out-Null
    Copy-Item -LiteralPath $m (Join-Path $dir $name) -Force
    [IO.File]::WriteAllText((Join-Path $dir "$name.sig"), $sigB64)
    $plat = [ordered]@{ signature = $sigB64; url = "$ver/$name" }
    foreach ($k in $extra.Keys) { $plat[$k] = $extra[$k] }
    Write-Json ([ordered]@{ version = $ver; notes = $n; pub_date = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ'); platforms = [ordered]@{ 'windows-x86_64' = $plat } }) (Join-Path $dir 'latest.json')
    Copy-Item -LiteralPath (Join-Path $dir 'latest.json') "$osR\latest.json.tmp" -Force; Move-Item "$osR\latest.json.tmp" (Join-Path $osR 'latest.json') -Force
    # A folder Armory > Local repos > Add folder... accepts holds a catalog.json; an empty one lists no app.
    if (-not (Test-Path (Join-Path $rr 'catalog.json'))) { Write-Json ([ordered]@{ schema = 2; apps = @() }) (Join-Path $rr 'catalog.json') }
    Say "published release $ver (signed by key $sigId) : $osR\latest.json now offers it to the local OS channel"
    Say "on the release BattalionOS: Armory > Local repos > Add folder... $rr, then BattalionOS > Channel: local"
}

function Do-Build([string]$v) {
    if ($v -notmatch '^\d+\.\d+\.\d+(-dev\.\d+)?$') { Fail '-Version must be major.minor.patch[-dev.N]' }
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
            -BaseUrl "$base/os/$v/" -TestBuild -NoSign -FirstRun $plan -Overlay (Join-Path $here 'identity.json') -Wasm
    } finally { Remove-Item Env:CARGO_TARGET_DIR; Invoke-Native git -C $src reset -q --hard }
    # Sign with the local test key and write latest.json in the feed's format (what release-os.ps1 writes for a release):
    # the signature is the base64 of the .minisig text, as the Tauri signer's .sig is.
    $msiName = "${product}_${v}_x64_en-US.msi"; $msi = Join-Path $out $msiName
    if (-not (Test-Path $msi)) { Fail "the build made no $msiName" }
    Invoke-Native node (Join-Path $here 'sign-file.mjs') $msi $key | Out-Null
    $sig = [Convert]::ToBase64String([IO.File]::ReadAllBytes("$msi.minisig"))
    [IO.File]::WriteAllText("$msi.sig", $sig)
    Write-Json ([ordered]@{ version = $v; notes = $Notes; pub_date = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
            platforms = [ordered]@{ 'windows-x86_64' = [ordered]@{ signature = $sig; url = "$v/$msiName" } } }) (Join-Path $out 'latest.json')
    Write-Json ([ordered]@{ version = $v; ref = $Ref; commit = $sha; product = $product; builtAt = (Get-Date).ToUniversalTime().ToString('o') }) (Join-Path $out 'build.json')
    Say "built $v into $out"
    if (-not $NoPublish) { Do-Publish $v }
}

function Read-AppList {
    $f = Join-Path $Root 'apps.json'
    if (-not (Test-Path $f)) { $f = Join-Path $here 'apps.example.json' }
    (Get-Content $f -Raw | ConvertFrom-Json).apps
}

# LOCAL-REPO-GUARD (Infantry ticket 1ff886bf): what the catalog offers now: each app's entry, with the version its own feed offers
# (a catalog entry carries none; $null when it cannot be read).
function Read-Published {
    $cat = Join-Path $Root 'catalog.json'
    if (-not (Test-Path $cat)) { return }
    try { $apps = @((Get-Content $cat -Raw | ConvertFrom-Json).apps) } catch { Fail "cannot read $cat, so what is published is not known: $($_.Exception.Message)" }
    foreach ($e in $apps) {
        $v = $null; $p = @()
        try { $feed = Get-Content (Join-Path $appsDir "$($e.id)\feed.json") -Raw | ConvertFrom-Json; $v = $feed.version; $p = @($feed.platforms.PSObject.Properties.Name) } catch { }
        [pscustomobject]@{ id = $e.id; entry = $e; version = $v; platforms = $p }
    }
}

# `pwsh -File` hands `-Remove a,b` over as one string.
function Split-Names($list) { @($list | ForEach-Object { "$_" -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ }) }

# Is $new lower than $old? A version that cannot be compared counts as lower: it has to be named too.
function Test-Lower([string]$new, [string]$old) {
    if (-not $new -or -not $old) { return $true }
    try { [semver]$new -lt [semver]$old } catch { $true }
}

# Nothing published disappears or goes to a lower version unless exactly that app is named, and no app loses a platform unless its
# platforms are named. $plan: the catalog to come, each with `id`, `version`, `plats` and `named` (the platforms were given, not the
# default), or `kept` (its entry stays). Called before anything is written.
function Assert-NothingLost($before, $plan) {
    $rm = Split-Names $Remove; $down = Split-Names $Downgrade; $why = @(); $used = @()
    foreach ($b in $before) {
        $n = @($plan | Where-Object { $_.id -ceq $b.id })
        $was = if ($b.version) { $b.version } else { '(unknown version)' }
        if (-not $n) {
            if ($rm -ccontains $b.id) { $used += "-Remove $($b.id)" } else { $why += "$($b.id) $was would disappear (if you want that: -Remove $($b.id))" }
            continue
        }
        foreach ($x in $n) {
            if ($x.kept) { continue }
            $lost = @($b.platforms | Where-Object { $x.plats -cnotcontains $_ })
            if ($lost -and -not $x.named) { $why += "$($b.id) $was is there for $($b.platforms -join ', ') and would lose $($lost -join ', ') (name its platforms: -Platforms with publish-app, ""platforms"" in apps.json)" }
            if (-not (Test-Lower $x.version $b.version)) { continue }
            if ($down -ccontains $b.id) { $used += "-Downgrade $($b.id)" } else { $why += "$($b.id) would go from $was to $($x.version) (if you want that: -Downgrade $($b.id))" }
        }
    }
    foreach ($x in @($rm | ForEach-Object { "-Remove $_" }) + @($down | ForEach-Object { "-Downgrade $_" })) { if ($used -cnotcontains $x) { $why += "$x does not apply: that would not happen to it. Leave it out" } }
    if ($why) { Fail "refused, nothing was published:`n  $($why -join "`n  ")`nTo publish one app and leave the others alone: scripts/local-os-repo.ps1 publish-app -App <its built folder>" }
}

# CAL-PHONE-1: the platforms when none are named: this PC's windows-x86_64, plus linux-x86_64 for an app with a page (WEB-APPS-1:
# the browser version, bos-server, installs it; a page always fits linux, a Windows-only process part just stays off there).
function Get-DefaultPlatforms($m) { if ($m.ui) { 'windows-x86_64', 'linux-x86_64' } else { , 'windows-x86_64' } }

# Pack one built app, sign it and swap it in as apps\<id>. Answers its catalog entry; throws with the old version still in place.
function Pack-App([string]$bosPack, [string]$dist, $m, [string[]]$plats, [bool]$relative, $source) {
    $out = Join-Path $appsDir $m.id
    # LOCAL-PACK-2: packed under work\pack and swapped in only when whole, so a failed pack keeps the old version.
    $new = Join-Path $work "pack\$($m.id)"; $old = "$new.old"
    try {
        if ((Test-Path $old) -and -not (Test-Path $out)) { [IO.Directory]::Move($old, $out) }   # a swap that was cut short
        foreach ($d in $new, $old) { if (Test-Path $d) { Remove-Item -Recurse -Force $d } }
        New-Item -ItemType Directory -Force (Split-Path $new), $appsDir | Out-Null
        Invoke-Native $bosPack $dist --out $new --key $key --base-url "$base/apps/$($m.id)/" --platforms ($plats -join ',') --channel stable | Out-Null
        $e = Get-Content (Join-Path $new 'catalog-entry.json') -Raw | ConvertFrom-Json
        if ($relative) {
            # SVC-APP-1: the shape a linked local repo reads (ARMORY-LOCAL-2, in every release since 0.2.13): each channel is a
            # path relative to catalog.json, each package a path relative to its feed, so every url is a file inside this
            # folder and nothing is fetched over the network. The feed is not signed itself (each package carries its own
            # signature), so pointing its urls at the same files changes no trust.
            foreach ($c in @($e.channels.PSObject.Properties)) { $c.Value = "apps/$($m.id)/" + ($c.Value -split '/')[-1] }
            # CATALOG-FIELDS-1: a screenshot bos-pack copied beside the feed becomes a path relative to catalog.json too (the OS
            # inlines it for the page); an https one stays.
            $pre = "$base/apps/$($m.id)/"
            if ($e.screenshots) { $e.screenshots = @($e.screenshots | ForEach-Object { if ($_.StartsWith($pre)) { "apps/$($m.id)/" + $_.Substring($pre.Length) } else { $_ } }) }
            $feedPath = Join-Path $new 'feed.json'
            $feed = Get-Content $feedPath -Raw | ConvertFrom-Json
            foreach ($p in @($feed.platforms.PSObject.Properties)) { $p.Value.url = ($p.Value.url -split '/')[-1] }
            Write-Json $feed $feedPath
        }
        if ($m.permissions -and -not $e.permissions) { $e | Add-Member -NotePropertyName permissions -NotePropertyValue @($m.permissions) }
        if ($m.license -and -not $e.license) { $e | Add-Member -NotePropertyName license -NotePropertyValue $m.license }
        Write-Json $source (Join-Path $new 'source.json')
        # A folder rename is all or nothing (Move-Item can leave half a folder when a file in it is open).
        if (Test-Path $out) { [IO.Directory]::Move($out, $old) }
        try { [IO.Directory]::Move($new, $out) } catch { if (Test-Path $old) { [IO.Directory]::Move($old, $out) }; throw }
    } catch { Remove-Item -Recurse -Force $new -ErrorAction SilentlyContinue; throw }
    Remove-Item -Recurse -Force $old -ErrorAction SilentlyContinue
    $e
}

function Write-Catalog($entries) {
    $cat = Join-Path $Root 'catalog.json'
    Write-Json ([ordered]@{ schema = 2; apps = @($entries) }) $cat
    Invoke-Native node (Join-Path $here 'sign-file.mjs') $cat $key | Out-Null
}

# LOCAL-REPO-GUARD: publish ONE app. apps.json is not read; every other app keeps its folder and its catalog entry.
function Do-PublishApp {
    if (-not $App) { Fail 'publish-app needs -App <the built app folder, the one that holds app.json>' }
    if ($Remove) { Fail 'publish-app removes nothing; -Remove goes with catalog' }
    if ($BuildApps) { Fail 'publish-app packs a built app; build it first' }
    if (-not (Test-Path -LiteralPath (Join-Path $App 'app.json') -PathType Leaf)) { Fail "no built app at $App (no app.json in it)" }
    $dist = (Resolve-Path -LiteralPath $App).Path
    $m = Get-Content -LiteralPath (Join-Path $dist 'app.json') -Raw | ConvertFrom-Json
    if ("$($m.id)" -cnotmatch '^[a-z0-9][a-z0-9-]*$') { Fail "$dist\app.json has no usable id: '$($m.id)'" }
    $before = @(Read-Published)
    $was = $before | Where-Object { $_.id -ceq $m.id } | Select-Object -First 1
    $plats = @(Split-Names $Platforms); $named = [bool]$plats
    if (-not $named) { $plats = @(Get-DefaultPlatforms $m) }
    Assert-NothingLost @($was | Where-Object { $_ }) @(@{ id = $m.id; version = $m.version; plats = $plats; named = $named })
    # The catalog keeps its one shape: paths for a linked folder, or server urls.
    $relative = if ($before) { "$(@($before[0].entry.channels.PSObject.Properties)[0].Value)" -notmatch '^https?:' } else { [bool]$Linkable }
    if ($Linkable -and -not $relative) { Fail "this catalog has server urls; -Linkable would mix the two. Run catalog -Linkable first" }
    if (-not (Test-Path $key)) { if ($before) { Fail "refused: $Root has a catalog but no key ($key); a new key would not match its apps" }; Do-Keys }
    $commit = (& git -C $dist rev-parse HEAD 2>$null); $top = (& git -C $dist rev-parse --show-toplevel 2>$null)
    $source = [ordered]@{ repo = "$top".Trim(); commit = "$commit".Trim(); dist = $dist; version = $m.version; built = $false }
    try { $e = Pack-App (Get-BosPack) $dist $m $plats $relative $source } catch { Fail "FAILED to pack $($m.id) $($m.version): $($_.Exception.Message) (the catalog is as it was)" }
    $entries = @($before | ForEach-Object { if ($_.id -ceq $m.id) { $e } else { $_.entry } })
    if (-not $was) { $entries += $e }
    Write-Catalog $entries
    Say "published $($m.id) $($m.version) ($($plats -join ', ')), $(if ($was) { "was $($was.version)" } else { 'new in the catalog' }); the other $($entries.Count - 1) apps are as they were"
}

function Do-Catalog {
    if ($App -or $Platforms) { Fail 'catalog packs every app of apps.json; for one app use publish-app -App <folder>' }
    $published = @(Read-Published); $before = @($published.entry)
    # First what the catalog would hold (with -BuildApps the builds run here, under work\apps), then the guard, then the packs.
    $plan = @(); $failed = @()
    foreach ($a in Read-AppList) {
        $r = $a.repo -replace '^~', $env:USERPROFILE
        if (-not (Test-Path $r)) { Write-Warning "skipped: no checkout at $r"; continue }
        $dist = Join-Path $r $a.dist
        $commit = (& git -C $r rev-parse HEAD 2>$null)
        if ($BuildApps) {
            # BOS-PACK-PLATFORMS-1: a failed build skips this app only. Its id is read from what was packed from this checkout
            # before (apps\<id>\source.json), as the build that would name it did not finish.
            try {
                # Built from the checkout's HEAD in an export under work\apps, never in the checkout itself.
                $exp = Join-Path $work ("apps\" + (Split-Path $r -Leaf))
                Remove-Item -Recurse -Force $exp -ErrorAction SilentlyContinue; New-Item -ItemType Directory -Force $exp | Out-Null
                $tar = Join-Path $work 'app-export.tar'
                Invoke-Native git -C $r archive -o $tar HEAD; Invoke-Native tar -xf $tar -C $exp; Remove-Item $tar
                Push-Location $exp
                try { Invoke-Native pnpm install --frozen-lockfile --silent; Invoke-Native pnpm build } finally { Pop-Location }
                $dist = Join-Path $exp $a.dist
            } catch {
                $dists = (Join-Path $exp $a.dist), (Join-Path $r $a.dist)
                $ids = @(Get-ChildItem $appsDir -Directory -ErrorAction SilentlyContinue | Where-Object {
                        $sj = Join-Path $_.FullName 'source.json'
                        (Test-Path $sj) -and $dists -contains (Get-Content $sj -Raw | ConvertFrom-Json).dist
                    } | ForEach-Object Name)
                $kept = @($before | Where-Object { $ids -contains $_.id })
                foreach ($k in $kept) { $plan += @{ id = $k.id; kept = $k } }
                $name = if ($kept) { $kept.id -join ', ' } else { "$(Split-Path $r -Leaf)/$($a.dist)" }
                $failed += $name
                Write-Warning "FAILED to build ${name}: $($_.Exception.Message) ($(if ($kept) { "kept $(@($kept | ForEach-Object { (Get-Content (Join-Path $appsDir "$($_.id)\source.json") -Raw | ConvertFrom-Json).version }) -join ', ')" } else { 'no earlier version to keep' }))"
                continue
            }
        }
        if (-not (Test-Path (Join-Path $dist 'app.json'))) { Write-Warning "skipped: no built app at $dist (build it, or pass -BuildApps)"; continue }
        $m = Get-Content (Join-Path $dist 'app.json') -Raw | ConvertFrom-Json
        # An entry may name its platforms (e.g. ["windows-x86_64", "android-aarch64"] for a page app that also runs on the phone OS).
        $plats = if ($a.platforms) { @($a.platforms) } else { @(Get-DefaultPlatforms $m) }
        $plan += @{ id = $m.id; version = $m.version; m = $m; dist = $dist; plats = $plats; named = [bool]$a.platforms; source = [ordered]@{ repo = $r; commit = "$commit".Trim(); dist = $dist; version = $m.version; built = [bool]$BuildApps } }
    }
    Assert-NothingLost $published $plan
    if (-not $plan) { Fail "no app was packed$(if ($failed) { " (failed: $($failed -join ', '))" })" }
    if (-not (Test-Path $key)) { Do-Keys }
    $bosPack = Get-BosPack
    $entries = @()
    foreach ($x in $plan) {
        if ($x.kept) { $entries += $x.kept; continue }
        $was = $published | Where-Object { $_.id -ceq $x.id } | Select-Object -First 1
        try { $entries += Pack-App $bosPack $x.dist $x.m $x.plats ([bool]$Linkable) $x.source } catch {
            if ($was) { $entries += $was.entry }
            $failed += $x.id
            Write-Warning "FAILED to pack $($x.id) $($x.version): $($_.Exception.Message) ($(if ($was) { "kept $(if ($was.version) { $was.version } else { '(unknown version)' })" } else { 'no earlier version to keep' }))"
            continue
        }
        Say "packed $($x.id) $($x.version)"
    }
    if (-not $entries) { Fail "no app was packed$(if ($failed) { " (failed: $($failed -join ', '))" })" }
    Write-Catalog $entries
    if ($Linkable) { Say "catalog: $(Join-Path $Root 'catalog.json') ($($entries.Count) apps, relative urls: link this folder in BattalionOS, Armory > Local repos > Add folder...)" }
    else { Say "catalog: $base/catalog.json ($($entries.Count) apps, signed with the local test key)" }
    if ($failed) { Fail "not packed: $($failed -join ', ') (see the warnings above; the rest of the catalog was written)" }
}

$serveFile = Join-Path $Root 'serve.json'
function Do-Serve {
    if ((Test-Path $serveFile) -and (Test-Ours (Get-Content $serveFile -Raw | ConvertFrom-Json))) { Say "already serving on $base/"; return }
    if (Test-Port $Port) { Fail "port $Port is taken by something else; pass -Port" }
    New-Item -ItemType Directory -Force $logs, $osDir, $appsDir | Out-Null
    $py = (Get-Command python -ErrorAction SilentlyContinue).Source
    if (-not $py) { Fail 'python is not on PATH (the server is scripts/local-repo/serve.py)' }
    # BOS-LOCAL-DEPLOY-2: the server runs from a copy in <root>\tools, so it never depends on the
    # checkout or worktree that deployed it.
    $tools = Join-Path $Root 'tools'; New-Item -ItemType Directory -Force $tools | Out-Null
    Copy-Item (Join-Path $here 'serve.py') (Join-Path $tools 'serve.py') -Force
    $args_ = @('-I', (Join-Path $tools 'serve.py'), $Root, "$Port")
    if ($Foreground) { & $py @args_; return }
    # BOS-LOCAL-DEPLOY-2: started through WMI (Win32_Process.Create), so it is a child of the WMI service, not of this script:
    # outside the caller's job object (an agent's background job, a terminal) and its handles, it outlives whoever deployed it.
    # cmd writes its output to a log file; the window is hidden.
    $q = { param($s) '"' + $s + '"' }
    $line = (@($py) + $args_ | ForEach-Object { & $q $_ }) -join ' '
    $startup = New-CimInstance -ClassName Win32_ProcessStartup -ClientOnly -Property @{ ShowWindow = [uint16]0 }
    $r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{ CommandLine = 'cmd.exe /c "' + $line + ' > ' + (& $q (Join-Path $logs 'serve.log')) + ' 2>&1"'; CurrentDirectory = $Root; ProcessStartupInformation = $startup }
    if ($r.ReturnValue -ne 0) { Fail "the server could not be started (Win32_Process.Create returned $($r.ReturnValue))" }
    $p = Get-Process -Id $r.ProcessId
    for ($i = 0; $i -lt 50 -and -not (Test-Port $Port); $i++) { Start-Sleep -Milliseconds 100 }
    if (-not (Test-Port $Port)) { Stop-Tree $p.Id; Fail "the server did not start; see $logs\serve.log" }
    Write-Json (Mark $p) $serveFile
    Say "serving $Root on $base/ (pid $($p.Id), detached; os/, apps/ and catalog.json only; keys are never served)"
}
function Do-Stop {
    if ((Test-Path $serveFile) -and (Test-Ours (Get-Content $serveFile -Raw | ConvertFrom-Json))) { Stop-Tree (Get-Content $serveFile -Raw | ConvertFrom-Json).id; Say 'server stopped' } else { Say 'no server of ours was running' }
    Remove-Item $serveFile -ErrorAction SilentlyContinue
}

# ---- the sandboxed test instance ----
# The MSI's uninstall entry: Windows Installer writes it under HKLM even for this per-user, no-admin MSI (HKCU checked too).
# Matched by the TEST product name only, never the installed BattalionOS.
function Get-Installed { 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall', 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall' | ForEach-Object { Get-ChildItem $_ -ErrorAction SilentlyContinue | Get-ItemProperty -ErrorAction SilentlyContinue | Where-Object { $_.DisplayName -eq $product } } | Select-Object -First 1 }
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
    $p = Start-Process msiexec.exe -ArgumentList (@('/i', "`"$msi`"", '/qn', 'INSTALL_INFANTRY=0') + $msiNoRestart + @("INSTALLDIR=`"$(Join-Path $inst 'app')`"", '/l*v', "`"$(Join-Path $inst "logs\msi-install-$v.log")`"")) -Wait -PassThru
    if ($p.ExitCode) { Fail "msiexec exited $($p.ExitCode); see $inst\logs\msi-install-$v.log" }
    Say "installed $v ($((Inst-Exe).FullName))"
}

function Do-Start {
    $exe = Inst-Exe
    if (-not $exe) { Fail "nothing installed in $inst (install first)" }
    if (Inst-Pids) { Say "the test instance runs already (pid $((Inst-Pids) -join ','))"; return }
    # The instance's environment is set on THIS (short-lived) script process, then the OS is started through the shell: it
    # inherits the environment but no handle (the caller's output is never held open by it).
    $pubB64 = Pub-B64
    Get-ChildItem Env: | Where-Object { $_.Name -match '^(INFANTRY_|AGENTHQ_|BATTALION_)' } | ForEach-Object { Remove-Item "Env:$($_.Name)" }
    $env:BATTALION_HOME = Join-Path $inst 'os'
    $env:HOME = Join-Path $inst 'home'; $env:USERPROFILE = Join-Path $inst 'home'
    $env:APPDATA = Join-Path $inst 'roaming'; $env:LOCALAPPDATA = Join-Path $inst 'local'
    # Test build only (cargo feature test-update): the local feed and key, and the poll that installs a newer build with no
    # click. The pre-release list points here too, so the instance never asks GitHub for anything.
    $env:BATTALION_OS_UPDATE_FEED = "$base/os/latest-http.json"
    $env:BATTALION_OS_UPDATE_PUBKEY = $pubB64
    $env:BATTALION_OS_UPDATE_PRERELEASE_LIST = "$base/os/releases.json"
    $env:BATTALION_OS_UPDATE_POLL_SECS = "$PollSec"
    $p = Start-Process -FilePath $exe.FullName -WorkingDirectory (Join-Path $inst 'app') -PassThru
    Write-Json (Mark $p) (Join-Path $inst 'pid.json')
    $ok = $false
    for ($i = 0; $i -lt 120 -and -not $ok; $i++) { Start-Sleep -Milliseconds 500; $ok = Test-Window $p.Id }
    if (-not $ok) { Fail "the test instance did not open its window in 60 s (pid $($p.Id))" }
    Say "test instance started (pid $($p.Id)); it checks $base/os/latest-http.json every $PollSec s; its data is in $inst"
}

# What the instance is, read from outside it: the installed product version, its exe's version, its OS process and window.
function Test-Window([int]$id) { $x = Get-Process -Id $id -ErrorAction SilentlyContinue; [bool]($x -and $x.MainWindowHandle -ne 0 -and $x.MainWindowTitle -like 'BattalionOS*') }
function Exe-Version { $e = Inst-Exe; if ($e) { $e.VersionInfo.ProductVersion } }
function Feed-Version { $l = Join-Path $osDir 'latest.json'; if (Test-Path $l) { (Get-Content $l -Raw | ConvertFrom-Json).version } }
function Update-Log { $l = Join-Path $inst 'os\logs\os-update.log'; if (Test-Path $l) { @(Get-Content $l) } else { @() } }
function Do-Check {
    $s = [ordered]@{ installed = (Get-Installed).DisplayVersion; exe = Exe-Version; running = @(Inst-Pids); window = [bool](@(Inst-Pids) | Where-Object { Test-Window $_ }); feed = Feed-Version; updateLog = @(Update-Log | Select-Object -Last 3) }
    Say ("installed {0}, exe {1}, running {2}; the feed offers {3}" -f $s.installed, $s.exe, $(if ($s.running) { "pid $($s.running -join ',')" } else { 'no' }), $s.feed)
    $s
}

# Wait for the instance to take the build the feed offers (its own poll finds it): old OS exits, installer runs, new OS starts.
function Do-Update {
    $from = Exe-Version; $want = Feed-Version
    if (-not $want -or $want -eq $from) { Fail "the feed offers $want and the instance runs ${from}: publish a newer build first" }
    $old = @(Inst-Pids)
    if (-not $old) { Fail 'the test instance is not running (start it first)' }
    $before = (Update-Log).Count
    Say "waiting for the instance to update $from -> $want (its poll, download, signature check with the local key, installer, relaunch)..."
    $t0 = Get-Date; $gone = $false
    while (((Get-Date) - $t0).TotalSeconds -lt $WaitSec -and -not $gone) { Start-Sleep 1; $gone = -not ($old | Where-Object { Get-Process -Id $_ -ErrorAction SilentlyContinue }) }
    if (-not $gone) { Fail "the old OS ($from) did not exit in $WaitSec s" }
    Say "the old OS exited after $([math]::Round(((Get-Date) - $t0).TotalSeconds)) s; waiting for the installer and the relaunch..."
    $new = $null
    while (((Get-Date) - $t0).TotalSeconds -lt $WaitSec -and -not $new) { Start-Sleep 1; $n = @(Inst-Pids | Where-Object { $old -notcontains $_ -and (Test-Window $_) }); if ($n) { $new = $n } }
    $res = [ordered]@{ from = $from; to = $want; seconds = [math]::Round(((Get-Date) - $t0).TotalSeconds) }
    $res.installerExit = (Update-Log | Select-Object -Skip $before | Select-String 'msiexec exit (\d+)' | Select-Object -Last 1 | ForEach-Object { [int]$_.Matches[0].Groups[1].Value })
    $res.relaunched = [bool]$new
    if ($new) {
        Start-Sleep 10   # healthy = the same new process still up after a while, with its window
        $res.alive = [bool]($new | Where-Object { Test-Window $_ })
        $res.pid = $new[0]
    }
    $res.exeVersion = Exe-Version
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
        $p = Start-Process msiexec.exe -ArgumentList (@('/x', $code, '/qn') + $msiNoRestart) -Wait -PassThru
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
    Step "N=$From installed and running with its window" ($s.exe -eq $From -and $s.installed -eq $From -and $s.window) "exe $($s.exe), installed $($s.installed)"
    $pid0 = $s.running
    Start-Sleep ($PollSec * 3 + 2)   # three polls of a feed that offers N
    $s = Do-Check
    Step 'feed offering N: no update after three polls' ((-not (Compare-Object $pid0 $s.running)) -and -not $s.updateLog) "same pid $($s.running -join ',')"
    if (-not $SkipCatalog) {
        # What the Armory checks first on an install from the local catalog: the catalog parses, each app's feed answers and
        # its package is the size and sha256 the feed says (bos-pack signed each with the local key).
        $cat = Invoke-RestMethod "$base/catalog.json"; $okApps = @()
        foreach ($a in $cat.apps) {
            $f = Invoke-RestMethod $a.channels.stable; $pl = $f.platforms.'windows-x86_64'
            $tmp = Join-Path $work "pkg-check.bin"; Invoke-WebRequest $pl.url -OutFile $tmp
            if ((Get-Item $tmp).Length -eq $pl.size -and (Get-FileHash $tmp -Algorithm SHA256).Hash -eq $pl.sha256.ToUpper()) { $okApps += $a.id }
            Remove-Item $tmp
        }
        Step 'local catalog served: every package matches its feed' ($okApps.Count -eq @($cat.apps).Count -and $okApps.Count -gt 0) ($okApps -join ', ')
    }
    Do-Publish $To
    $r = Do-Update
    Step 'installer ran and exited 0' ($r.installerExit -eq 0) "msiexec exit $($r.installerExit)"
    Step 'the OS relaunched' $r.relaunched "$($r.seconds) s from the publish"
    Step "relaunched OS is N+1=$To" ($r.exeVersion -eq $To -and $r.installedVersion -eq (ConvertTo-MsiVersion $To)) "exe $($r.exeVersion), installed $($r.installedVersion)"
    Step 'relaunched OS healthy after 10 s (same process alive, window up)' ([bool]$r.alive) "pid $($r.pid)"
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
    'publish-release' { Do-PublishRelease }
    'publish-app' { Do-PublishApp }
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
