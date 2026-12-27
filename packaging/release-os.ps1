# SPDX-License-Identifier: MPL-2.0
# BOS-30: builds the BattalionOS MSI, signs it, and writes latest.json (the feed the OS reads to update itself).
# Windows, from the BattalionOS checkout. Publishing is not done here: the three files in -OutDir are what a release carries.
#
# The signing key and its password are read when this runs and are never printed or written anywhere:
#   $env:BATTALION_UPDATER_KEY_FILE       path of the minisign private key (the Tauri signer's key file)
#   $env:BATTALION_UPDATER_KEY_PASSWORD   its password (leave unset for a key without one)
# Or pass -KeyFile (a path). The password is only ever read from the environment, never from a parameter or the command line.
#
# Real release (key on this machine, outside every repo):
#   $env:BATTALION_UPDATER_KEY_FILE = '<path to the private key>'
#   $env:BATTALION_UPDATER_KEY_PASSWORD = '<its password>'        # from a prompt or a password manager, not from a script in a repo
#   pwsh packaging/release-os.ps1 -Version 0.2.0 -OutDir C:\release-0.2.0 -Notes 'what changed'
#   -> BattalionOS_0.2.0_x64_en-US.msi, its .sig, latest.json. Upload the three to the release; latest.json is read from
#      https://github.com/SuperiorSoft-LLC/BattalionOS/releases/latest/download/latest.json
#
# Test build (Sandbox proof only; never a release): -TestBuild adds the cargo feature `test-update`, which lets the build read
# BATTALION_OS_UPDATE_FEED / BATTALION_OS_UPDATE_PUBKEY, and -BaseUrl names where the MSI will be served (a file: url for a local
# feed). Use the THROWAWAY key with it. -FirstRun swaps packaging/first-run.json for the length of the build only (restored in a
# finally block), so the installed OS installs the apps from a local catalog.
#
# BOS-ARMORY-APP-1: -Bundled <folder> names the apps the OS carries (the Armory): each <id>-<version>-windows-x86_64.bosapp with
# its .minisig, signed with the SAME key as the OS (the updater key; the OS refuses an armory.manage app signed with any
# other). They are laid down as bundled\ beside the executable (Tauri bundle resources); the OS installs each one at its
# first start, puts it back when missing or broken, and offers Start > Repair Armory from it.
# BOS-PREINSTALL-1: a release (not -TestBuild) must pass -Bundled, holding every app of packaging/bundled-apps.json (the
# Armory and Files); packaging/fetch-bundled.ps1 gathers them, verified with the OS key. Without them the script fails.
#
# BOS-LOCALREPO-1: -Overlay <json file> (a -TestBuild only) is laid over packaging/tauri.msi.conf.json for this build: a test
# IDENTITY (productName, identifier, bundle.windows.wix.upgradeCode), so the test MSI installs beside an installed BattalionOS
# and never upgrades, replaces or shares a shortcut or registry key with it. The MSI is named after the effective productName.
# -NoSign (a -TestBuild only) builds the MSI and stops: no key is read, no .sig or latest.json is written; the caller signs
# it (scripts/local-os-repo.ps1 signs with its local test key, which has no password, so the Tauri signer refuses it).
# scripts/local-os-repo.ps1 uses both. A release takes neither, and its BaseUrl must be https.
#
# INTEG-13: -Version may be <next release>-dev.<N> (a local QA build); the MSI ProductVersion is mapped by msi-version.ps1 so
# dev.1 < dev.2 < ... < the release under Windows Installer's numeric compare (docs/local-repo.md).
param(
    # OS-MODULES-1: also build the wasm module runtime (cargo feature `wasm`): modules under <home>\modules load and swap live.
    [switch]$Wasm,
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+(-dev\.\d+)?$')][string]$Version,
    [Parameter(Mandatory)][string]$OutDir,
    [string]$Notes = '',
    [string]$KeyFile,
    [string]$BaseUrl,
    [switch]$TestBuild,
    [string]$FirstRun,
    [string]$Bundled,
    [string]$Overlay,
    [switch]$NoSign,
    [switch]$SkipBuild,
    # UNIFY-7: the other OS builds' entries for latest.json (a JSON file, see latest-feed.ps1). Added beside the Windows entry, never
    # in place of it: old clients read the feed forever.
    [string]$Platforms
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
. (Join-Path $PSScriptRoot 'msi-version.ps1')
. (Join-Path $PSScriptRoot 'test-doors.ps1')    # OS-UPDATE-0222: a release never carries the test build's doors
. (Join-Path $PSScriptRoot 'latest-feed.ps1')   # UNIFY-7: the one latest.json builder (additive platform keys)
if ($Platforms -and -not (Test-Path -LiteralPath $Platforms -PathType Leaf)) { throw "-Platforms: no such file: $Platforms" }
$msiVersion = ConvertTo-MsiVersion $Version   # INTEG-13: numeric MSI ProductVersion (dev.N < release), see msi-version.ps1
if ($NoSign -and -not $TestBuild) { throw '-NoSign is for a -TestBuild only: a release is always signed' }
if (-not $KeyFile -and -not $NoSign) { $KeyFile = $env:BATTALION_UPDATER_KEY_FILE }
if ($NoSign) { $KeyFile = $null } elseif (-not $KeyFile) { throw 'no signing key: set BATTALION_UPDATER_KEY_FILE (a path) or pass -KeyFile' }
if ($KeyFile -and -not (Test-Path -LiteralPath $KeyFile -PathType Leaf)) { throw "the signing key file does not exist: $KeyFile" }
if ($KeyFile -and $KeyFile.StartsWith($repo, [StringComparison]::OrdinalIgnoreCase)) { throw 'the signing key must live outside the repository' }
if (-not $BaseUrl) { $BaseUrl = "https://github.com/SuperiorSoft-LLC/BattalionOS/releases/download/v$Version/" }
if (-not $BaseUrl.EndsWith('/')) { $BaseUrl += '/' }
if ($TestBuild -eq $false -and $BaseUrl.StartsWith('file:')) { throw 'a file: BaseUrl is for a -TestBuild only' }
if ($TestBuild -eq $false -and -not $BaseUrl.StartsWith('https://')) { throw 'a release BaseUrl must be https (a file: or loopback http: url is for a -TestBuild only)' }
if ($Overlay -and -not $TestBuild) { throw '-Overlay (a test identity) is for a -TestBuild only' }
if ($Overlay -and -not (Test-Path -LiteralPath $Overlay -PathType Leaf)) { throw "-Overlay: no such file: $Overlay" }
New-Item -ItemType Directory -Force $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path

# The key goes to the Tauri signer through its environment variables (never a command line). The password stays in the env.
Remove-Item Env:TAURI_SIGNING_PRIVATE_KEY -ErrorAction SilentlyContinue
if ($KeyFile) {
    $env:TAURI_SIGNING_PRIVATE_KEY_PATH = $KeyFile
    $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = if ($env:BATTALION_UPDATER_KEY_PASSWORD) { $env:BATTALION_UPDATER_KEY_PASSWORD } else { '' }
}

# The MSI config of this build: the committed one, with the -Overlay (a test identity) laid over it.
function Merge-Conf($base, $over) {
    foreach ($p in $over.PSObject.Properties) {
        $b = $base.PSObject.Properties[$p.Name]
        if ($b -and $b.Value -is [pscustomobject] -and $p.Value -is [pscustomobject]) { Merge-Conf $b.Value $p.Value }
        else { $base | Add-Member -NotePropertyName $p.Name -NotePropertyValue $p.Value -Force }
    }
}
$msiConf = Get-Content (Join-Path $repo 'packaging\tauri.msi.conf.json') -Raw | ConvertFrom-Json
if ($Overlay) { Merge-Conf $msiConf (Get-Content -LiteralPath $Overlay -Raw | ConvertFrom-Json) }
$product = if ($msiConf.productName) { $msiConf.productName } else { (Get-Content (Join-Path $repo 'crates\battalion-desktop\tauri.conf.json') -Raw | ConvertFrom-Json).productName }
$msiName = "${product}_${Version}_x64_en-US.msi"
$plan = Join-Path $repo 'packaging\first-run.json'
$saved = $null
$cargoToml = Join-Path $repo 'crates\battalion-desktop\Cargo.toml'
$cargoSaved = [IO.File]::ReadAllBytes($cargoToml)   # the Tauri CLI rewrites it (adds feature lists); put it back as it was
try {
    if (-not $SkipBuild) {
        # The version is data of the build: a config laid over the committed one, for this build only.
        $msiConf | Add-Member -NotePropertyName version -NotePropertyValue $Version -Force
        $msiConf.bundle | Add-Member -NotePropertyName createUpdaterArtifacts -NotePropertyValue $false -Force
        $msiConf.bundle.windows.wix | Add-Member -NotePropertyName version -NotePropertyValue $msiVersion -Force
        $conf = Join-Path $OutDir 'build-config.json'
        # BOS-ARMORY-APP-1: the bundled apps go beside the executable as bundled\ (a staging copy, removed after the build).
        $stage = Join-Path $repo 'packaging\.bundled'
        Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
        if ($Bundled) {
            $pkgs = @(Get-ChildItem -LiteralPath $Bundled -Filter '*-windows-x86_64.bosapp' -File)
            if (-not $pkgs) { throw "-Bundled: no *-windows-x86_64.bosapp in $Bundled" }
            # BOS-PREINSTALL-1: a release carries every app of packaging/bundled-apps.json (the Armory and Files), or none is built.
            foreach ($want in (Get-Content (Join-Path $repo 'packaging\bundled-apps.json') -Raw | ConvertFrom-Json).apps.id) {
                if (-not ($pkgs | Where-Object { $_.Name -match "^$([regex]::Escape($want))-\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?-windows-x86_64\.bosapp$" })) {
                    if ($TestBuild) { Write-Warning "-Bundled: $Bundled has no $want package (allowed for a -TestBuild only)" } else { throw "-Bundled: $Bundled has no $want package; a release carries every app of packaging/bundled-apps.json" }
                }
            }
            New-Item -ItemType Directory -Force $stage | Out-Null
            foreach ($p in $pkgs) {
                if (-not (Test-Path -LiteralPath "$($p.FullName).minisig")) { throw "-Bundled: $($p.Name) has no .minisig beside it" }
                Copy-Item -LiteralPath $p.FullName, "$($p.FullName).minisig" $stage
            }
            # OS-MODULES-1 step 5: the signed OS modules (packaging/build-modules.ps1) go beside them as bundled\modules\<id>\<version>\;
            # the OS lays them down under <home>\modules at start (modhost::lay_down_bundled, verified under the OS key).
            if (Test-Path -LiteralPath (Join-Path $Bundled 'modules') -PathType Container) {
                if (-not $Wasm) { throw "-Bundled: $Bundled carries OS modules (modules\) but this build has no wasm runtime: pass -Wasm" }
                Copy-Item -LiteralPath (Join-Path $Bundled 'modules') (Join-Path $stage 'modules') -Recurse
            }
            # UNIFY-WEB-2: added beside the committed resources (the browser shell, ui/dist-web -> web\), never in their place.
            $res = [ordered]@{}
            if ($msiConf.bundle.resources) { foreach ($r in $msiConf.bundle.resources.PSObject.Properties) { $res[$r.Name] = $r.Value } }
            $res['../../packaging/.bundled/'] = 'bundled/'
            $msiConf.bundle | Add-Member -NotePropertyName resources -NotePropertyValue $res -Force
        } elseif ($TestBuild) {
            Write-Warning 'no -Bundled: this test MSI carries no Armory (the OS opens with no app store; Repair Armory has nothing to repair from)'
        } else {
            # BOS-PREINSTALL-1: a release never ships without its preinstalled apps (packaging/fetch-bundled.ps1 gathers them).
            throw 'no -Bundled: a release carries the Armory and Files; gather them with packaging/fetch-bundled.ps1 -OutDir <folder> and pass -Bundled <folder>'
        }
        # Relative paths in the committed config are relative to crates\battalion-desktop; keep them so by writing it into packaging\.
        $conf = Join-Path $repo "packaging\.build-config-$Version.json"
        $msiConf | ConvertTo-Json -Depth 10 | Set-Content $conf -Encoding utf8
        if ($FirstRun) { $saved = Get-Content $plan -Raw; Copy-Item -LiteralPath $FirstRun $plan -Force }
        Push-Location (Join-Path $repo 'crates\battalion-desktop')
        try {
            pnpm --dir ui install --frozen-lockfile; if ($LASTEXITCODE) { throw 'ui install failed' }
            pnpm --dir ui build; if ($LASTEXITCODE) { throw 'ui build failed' }
            # UNIFY-WEB-2: the browser shell Settings > Browser access serves, laid down as web\ beside the program (bundle.resources).
            pnpm --dir ui build:web; if ($LASTEXITCODE) { throw 'ui web build failed' }
            if (-not (Test-Path 'ui\dist-web\index.html')) { throw 'the ui web build wrote no ui\dist-web\index.html' }
            $tauriArgs = @('dlx', '@tauri-apps/cli@2', 'build', '--config', "../../packaging/.build-config-$Version.json", '--bundles', 'msi')
            if ($TestBuild) { $tauriArgs += @('--features', 'test-update') }
            if ($Wasm) { $i = [array]::IndexOf($tauriArgs, '--features'); if ($i -ge 0) { $tauriArgs[$i + 1] += ',wasm' } else { $tauriArgs += @('--features', 'wasm') } }
            pnpm @tauriArgs
            if ($LASTEXITCODE) { throw 'MSI build failed' }
        } finally { Pop-Location; Remove-Item $conf -ErrorAction SilentlyContinue; Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue }
    }
    $meta = cargo metadata --format-version 1 --no-deps --manifest-path (Join-Path $repo 'Cargo.toml') | ConvertFrom-Json
    $built = Join-Path $meta.target_directory "release\bundle\msi\$msiName"
    if (-not (Test-Path $built)) { throw "the build did not make $msiName under $($meta.target_directory)\release\bundle\msi" }
    Copy-Item $built (Join-Path $OutDir $msiName) -Force
} finally {
    [IO.File]::WriteAllBytes($cargoToml, $cargoSaved)
    if ($null -ne $saved) { [IO.File]::WriteAllText($plan, $saved) }   # byte-for-byte what was committed
}

if ($NoSign) { "built (unsigned; the caller signs it): $(Join-Path $OutDir $msiName)"; return }

# OS-UPDATE-0222: what was built is checked, not what was asked for (-SkipBuild signs an MSI an earlier run made, maybe a -TestBuild).
if (-not $TestBuild) { Assert-NoTestDoors (Join-Path $OutDir $msiName) 'a signed release' }

# Sign. The Tauri signer writes <msi>.sig: base64 of the minisign signature file, the form latest.json carries.
$msi = Join-Path $OutDir $msiName
Remove-Item "$msi.sig" -ErrorAction SilentlyContinue
Push-Location (Join-Path $repo 'crates\battalion-desktop')
try {
    pnpm dlx '@tauri-apps/cli@2' signer sign $msi | Out-Null
    if ($LASTEXITCODE) { throw 'signing failed (wrong key file or password?)' }
} finally { Pop-Location }
if (-not (Test-Path "$msi.sig")) { throw 'the signer wrote no signature' }
$sig = (Get-Content "$msi.sig" -Raw).Trim()
if ($TestBuild) {
    $releaseKey = (Get-Content (Join-Path $repo 'crates\battalion-desktop\tauri.conf.json') -Raw | ConvertFrom-Json).plugins.updater.pubkey
    try { Assert-NotReleaseKey $sig $releaseKey } catch { Remove-Item "$msi.sig"; throw }
}

# UNIFY-7: windows-x86_64 exactly as before, plus windows-x86_64-msi and the -Platforms entries (latest-feed.ps1).
$latest = New-LatestFeed -Version $Version -Notes $Notes -Signature $sig -Url ($BaseUrl + $msiName) -Platforms $Platforms
# OS-MODULES-1 step 5: the feed names the OS modules this build carries, each version with its manifest and the urls of its signed
# file (modhost::install_from_index reads `modules`: manifest, wasm, sig); the files go out beside the MSI under flat names.
$modIndex = if ($Bundled) { Join-Path $Bundled 'modules-index.json' } else { '' }
if ($modIndex -and (Test-Path -LiteralPath $modIndex)) {
    $mods = @((Get-Content -LiteralPath $modIndex -Raw | ConvertFrom-Json).modules | ForEach-Object {
        Copy-Item -LiteralPath (Join-Path $Bundled $_.wasm), (Join-Path $Bundled $_.sig) $OutDir -Force
        [ordered]@{ id = $_.id; version = $_.version; manifest = $_.manifest; wasm = $BaseUrl + $_.wasm; sig = $BaseUrl + $_.sig; sha256 = $_.sha256 }
    })
    $latest['modules'] = $mods
}
$latest | ConvertTo-Json -Depth 6 | Set-Content (Join-Path $OutDir 'latest.json') -Encoding utf8
Remove-Item Env:TAURI_SIGNING_PRIVATE_KEY_PATH, Env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD -ErrorAction SilentlyContinue
"release files in ${OutDir}:"
Get-ChildItem $OutDir -File | ForEach-Object { '{0,12:N0}  {1}' -f $_.Length, $_.Name }
