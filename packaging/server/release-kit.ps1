# SPDX-License-Identifier: MPL-2.0
# SERVER-KIT-2: one command from a pinned commit to a signed server kit (docs/server-install.md, "The server kit"). Publishes nothing.
#
#   $env:BATTALION_UPDATER_KEY_PASSWORD = ...    # from a secret store or a prompt, never from a script in a repo (as for release-os.ps1)
#   pwsh packaging/server/release-kit.ps1 -Version 0.2.22 -Commit <sha> -Apps <folder> -AppsSha256 <hex> -OutDir <new folder> -KeyFile <key>
#
# -Version     the version of the OS release this kit belongs to (the desktop looks for the kit of its update source's version)
# -Commit      the source it is made from: this checkout must be at it, with nothing changed or added
# -Apps        a folder of gather-kit-apps.mjs; -AppsSha256 is the SHA-256 of its apps.json, which holds the hash of every package
# -OutDir      must not exist yet. At the end it holds the kit, kit.json (beside a kit that is built in or copied by hand), latest.json
#              (the feed entry, with the kit's SHA-256 and size; publish-kit.mjs puts it in a local repo) and the signed apps
#
# The server program is built in Docker, so Docker must run. The password is taken out of the environment at once and given only to the
# two commands that sign, on this computer: no container, build script or package ever sees it or the key file.
param(
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+(-dev\.\d+)?$')][string]$Version,
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-f]{40}$')][string]$Commit,
    [Parameter(Mandatory)][string]$Apps,
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$AppsSha256,
    [Parameter(Mandatory)][string]$OutDir,
    [Parameter(Mandatory)][string]$KeyFile,
    # The build of the server program takes about this much; with less the computer stalls.
    [int]$MinFreeMemoryMb = 5000,
    [int]$MinFreeDiskGb = 15
)
$ErrorActionPreference = 'Stop'
$password = $env:BATTALION_UPDATER_KEY_PASSWORD
Remove-Item Env:BATTALION_UPDATER_KEY_PASSWORD -ErrorAction SilentlyContinue
$src = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$conf = Join-Path $src 'crates\battalion-desktop\tauri.conf.json'
function Stop-With([string]$why) { Write-Host "release-kit: STOPPED: $why. Nothing was published."; exit 1 }
function Assert-Ran([string]$what) { if ($LASTEXITCODE) { Stop-With "$what failed (exit $LASTEXITCODE)" } }
function Invoke-Signer([string]$script) {
    $env:BATTALION_UPDATER_KEY_PASSWORD = $password
    try { & node (Join-Path $PSScriptRoot $script) @args } finally { Remove-Item Env:BATTALION_UPDATER_KEY_PASSWORD }
    Assert-Ran $script
}

# 1. Everything that can be wrong is found before the long build.
Write-Host 'release-kit: 1 of 5, checks'
if (-not $password) { Stop-With 'BATTALION_UPDATER_KEY_PASSWORD is not set' }
if (-not (Test-Path -LiteralPath $KeyFile -PathType Leaf)) { Stop-With 'the signing key file is not there' }
if ([IO.Path]::GetFullPath($KeyFile).StartsWith("$src\", [StringComparison]::OrdinalIgnoreCase)) { Stop-With 'the signing key must lie outside the repository' }
if ((& git -C $src rev-parse HEAD) -ne $Commit) { Stop-With "$src is not at $Commit" }
if (& git -C $src status --porcelain) { Stop-With "$src has uncommitted changes" }
if (Test-Path -LiteralPath $OutDir) { Stop-With "$OutDir is there already" }
$list = Join-Path $Apps 'apps.json'
if (-not (Test-Path -LiteralPath $list -PathType Leaf)) { Stop-With "there is no $list (gather-kit-apps.mjs makes it)" }
if ((Get-FileHash -LiteralPath $list).Hash -ne $AppsSha256) { Stop-With 'the list of app packages is not the pinned one' }
$packages = @((Get-Content -LiteralPath $list -Raw | ConvertFrom-Json).apps)
foreach ($p in $packages) {
    $f = Join-Path $Apps $p.file
    if ($p.file -ne (Split-Path $p.file -Leaf) -or -not (Test-Path -LiteralPath $f -PathType Leaf)) { Stop-With "the package $($p.file) is not there" }
    if ((Get-FileHash -LiteralPath $f).Hash -ne $p.sha256) { Stop-With "$($p.file) is not the pinned package" }
}
# The key opens, and it is the one the BattalionOS of this source trusts.
Invoke-Signer 'os-key.mjs' $KeyFile $conf
# Git's own bash: the one in System32 is the Linux subsystem's.
$bash = [IO.Path]::GetFullPath((Join-Path (& git --exec-path) '..\..\..\bin\bash.exe'))
if (-not (Test-Path -LiteralPath $bash)) { Stop-With "there is no $bash" }
$memory = [int]((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1024)
if ($memory -lt $MinFreeMemoryMb) { Stop-With "only $memory MB of memory is free, the build needs ${MinFreeMemoryMb}: close something and start this again" }
$parent = [IO.Path]::GetFullPath($OutDir)
$disk = [math]::Floor([IO.DriveInfo]::new([IO.Path]::GetPathRoot($parent)).AvailableFreeSpace / 1GB)
if ($disk -lt $MinFreeDiskGb) { Stop-With "only $disk GB of disk is free, ${MinFreeDiskGb} are needed" }
& docker version --format '{{.Server.Version}}' | Out-Null
if ($LASTEXITCODE) { Stop-With 'Docker does not answer: start Docker Desktop and start this again' }

# 2. The apps, signed with the OS key: a BattalionOS installs a bundled app only then.
Write-Host 'release-kit: 2 of 5, sign the apps'
$signed = Join-Path $OutDir 'apps'
New-Item -ItemType Directory -Path $signed | Out-Null
$OutDir = (Resolve-Path $OutDir).Path; $signed = Join-Path $OutDir 'apps'
$files = @(foreach ($p in $packages) { Copy-Item -LiteralPath (Join-Path $Apps $p.file) $signed; Join-Path $signed $p.file })
Invoke-Signer 'os-key.mjs' $KeyFile $conf @files

# 3. The server program and its page, from the commit itself (git archive), not from the folder.
Write-Host "release-kit: 3 of 5, build the server program $Version (Docker, several minutes)"
$image = "bos-server-kit:$Version"
$context = Join-Path $OutDir 'source.tar'
& git -C $src -c core.autocrlf=false archive --format=tar -o $context $Commit
Assert-Ran 'git archive'
& cmd.exe /d /c "docker build --progress=plain -f packaging/server/Dockerfile --build-arg ALLOW_NO_BUNDLED=1 --build-arg BOS_VERSION=$Version -t $image - < `"$context`" > `"$OutDir\build.log`" 2>&1"
if ($LASTEXITCODE) { Get-Content (Join-Path $OutDir 'build.log') -Tail 20; Stop-With "the build failed; its log is $OutDir\build.log" }
Remove-Item -LiteralPath $context

# 4. The kit, and its feed entry.
Write-Host 'release-kit: 4 of 5, make and sign the kit'
$slash = { param($p) $p.Replace('\', '/') }
& $bash (& $slash (Join-Path $PSScriptRoot 'make-bundle.sh')) (& $slash $OutDir) --image $image --bundled (& $slash $signed) --version $Version --kit
Assert-Ran 'make-bundle.sh'
$name = "bos-server-$Version-linux-x86_64.tar.gz"; $kit = Join-Path $OutDir $name
Invoke-Signer 'feed-entry.mjs' (Join-Path $OutDir 'latest.json') $kit $KeyFile '--kit-json' (Join-Path $OutDir 'kit.json')
$password = $null

# 5. Every signature again, against the public key BattalionOS has; then the server program itself judges the whole kit.
Write-Host 'release-kit: 5 of 5, verify'
$pub = (Get-Content $conf -Raw | ConvertFrom-Json).plugins.updater.pubkey
$entry = (Get-Content (Join-Path $OutDir 'latest.json') -Raw | ConvertFrom-Json).platforms.'linux-x86_64-server'
[IO.File]::WriteAllBytes("$kit.minisig", [Convert]::FromBase64String($entry.signature))
foreach ($f in @($kit) + $files) { & node (Join-Path $src 'packaging\verify-minisig.mjs') $f $pub; Assert-Ran "the signature of $(Split-Path $f -Leaf)" }
if ((Get-FileHash -LiteralPath $kit).Hash -ne $entry.sha256) { Stop-With 'the feed entry has another SHA-256 than the kit' }
& docker run --rm --network none -v "${OutDir}:/kit:ro" --entrypoint /usr/local/bin/bos-server $image kit-check "/kit/$name" /kit/kit.json
Assert-Ran 'kit-check, the check a server makes'
# The program is in the kit now. (Docker keeps its build cache, so the next kit is quicker.)
& docker image rm $image | Out-Null
Write-Host "release-kit: DONE $Version, $($files.Count + 1) signatures verified. Not published."
Write-Host "release-kit: sha256 $($entry.sha256)  $([math]::Round($entry.size / 1e6, 1)) MB  $kit"
