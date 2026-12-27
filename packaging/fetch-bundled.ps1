# SPDX-License-Identifier: MPL-2.0
# BOS-PREINSTALL-1: gather the apps an OS release carries preinstalled (packaging/bundled-apps.json) into one folder for
# `release-os.ps1 -Bundled <folder>`: each <id>-<version>-windows-x86_64.bosapp with its .minisig, signed with the OS key.
#
# Per app, in this order (-Route auto):
#   release  its repo's latest release (the signed package installed copies update to; made by that repo's release.yml)
#   build    no release yet: the public repo checked out at the pinned commit `ref`, built, packed and signed here with
#            the key in $env:BOS_APP_SIGNING_KEY (+ BOS_APP_SIGNING_KEY_PASSWORD): in CI, the OS updater secrets.
#   path     CM-A7: an app kept IN this repository (`path`, no `repo`; none today: SVC-APP-1 moved Services to its own repo): built from this checkout (the OS's
#            own commit), packed with templates/page-app/scripts/package.mjs and signed with the same key as `build`.
#            pnpm 11, as the app repos build with (npx pnpm@11), whatever pnpm the OS build uses
# RELEASE-0.2.21: an app entry may carry `"route": "build"` (or "release") to override -Route auto for that app. Files has
# releases signed with the apps publisher key (STORE-1), not the OS key, so the OS builds its bundled copy from the pinned
# `ref` and signs it with the OS key, as for an app with no release; installs then update from the catalog (apps key).
# Every package is then checked against the OS public key (verify-minisig.mjs). An app that cannot be had, or does not
# verify, stops the script with an error: a release never ships without one of its preinstalled apps.
#
#   pwsh packaging/fetch-bundled.ps1 -OutDir <folder> [-Route auto|release|build] [-PublicKey <key>] [-WorkDir <folder>] [-Platform <key>]
# PHONE-ARMORY-1: -Platform picks the package of each app (default windows-x86_64, the MSI's); android-release.yml passes
# android-aarch64 and compiles the result into the APK (crates/battalion-android/build.rs, BOS_BUNDLED_DIR).
# -PublicKey defaults to the OS's own (crates/battalion-desktop/tauri.conf.json plugins.updater.pubkey). A local test passes
# a throwaway key's .pub instead, with that key in BOS_APP_SIGNING_KEY and -Route build.
param(
    [Parameter(Mandatory)][string]$OutDir,
    [ValidateSet('auto', 'release', 'build')][string]$Route = 'auto',
    [string]$PublicKey,
    [string]$WorkDir = (Join-Path ([IO.Path]::GetTempPath()) "bos-bundled-$PID"),
    [ValidateSet('windows-x86_64', 'android-aarch64', 'linux-x86_64')][string]$Platform = 'windows-x86_64'
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$list = (Get-Content (Join-Path $PSScriptRoot 'bundled-apps.json') -Raw | ConvertFrom-Json).apps
if (-not $list) { throw 'packaging/bundled-apps.json names no app' }
if (-not $PublicKey) { $PublicKey = (Get-Content (Join-Path $repo 'crates/battalion-desktop/tauri.conf.json') -Raw | ConvertFrom-Json).plugins.updater.pubkey }
if (-not $PublicKey) { throw 'no OS public key to check the bundled apps with' }
$plat = $Platform
New-Item -ItemType Directory -Force $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path
New-Item -ItemType Directory -Force $WorkDir | Out-Null

function Get-FromRelease($app, $dir) {
    $ErrorActionPreference = 'Continue'
    $tag = gh release view -R $app.repo --json tagName --jq .tagName 2>$null
    if ($LASTEXITCODE -or -not $tag) { return $null }
    gh release download $tag -R $app.repo -D $dir -p "$($app.id)-*-$plat.bosapp" -p "$($app.id)-*-$plat.bosapp.minisig" --clobber 2>&1 | Out-Null
    if ($LASTEXITCODE) { throw "$($app.id): release $tag of $($app.repo) could not be downloaded" }
    "release $tag"
}

function Get-ByBuild($app, $dir) {
    if (-not $env:BOS_APP_SIGNING_KEY) { throw "$($app.id): $($app.repo) has no release and BOS_APP_SIGNING_KEY is not set to build and sign it (never a throwaway key in a release)" }
    if ($app.ref -notmatch '^[0-9a-f]{40}$') { throw "$($app.id): bundled-apps.json ref must be a full commit sha" }
    $src = Join-Path $WorkDir "$($app.id)-src"
    Remove-Item -Recurse -Force $src -ErrorAction SilentlyContinue
    $ErrorActionPreference = 'Continue'
    git clone -q "https://github.com/$($app.repo).git" $src 2>&1 | Out-Null; if ($LASTEXITCODE) { throw "$($app.id): clone of $($app.repo) failed" }
    git -C $src -c advice.detachedHead=false checkout -q $app.ref 2>&1 | Out-Null; if ($LASTEXITCODE) { throw "$($app.id): commit $($app.ref) is not in $($app.repo)" }
    Push-Location $src
    try {
        npx --yes pnpm@11 install --frozen-lockfile 2>&1 | Select-Object -Last 3 | Out-Host; if ($LASTEXITCODE) { throw "$($app.id): install failed" }
        npx --yes pnpm@11 build 2>&1 | Select-Object -Last 3 | Out-Host; if ($LASTEXITCODE) { throw "$($app.id): build failed" }
        node scripts/package.mjs --out $dir --platforms $plat | Out-Host; if ($LASTEXITCODE) { throw "$($app.id): pack failed" }
    } finally { Pop-Location }
    "build $($app.ref.Substring(0, 7))"
}

function Get-FromPath($app, $dir) {
    if (-not $env:BOS_APP_SIGNING_KEY) { throw "$($app.id): BOS_APP_SIGNING_KEY is not set to sign the in-repo app $($app.path) (never a throwaway key in a release)" }
    $src = Join-Path $repo $app.path
    if (-not (Test-Path (Join-Path $src 'app.json'))) { throw "$($app.id): $($app.path) has no app.json" }
    $pack = Join-Path $repo 'templates/page-app/scripts/package.mjs'
    $ErrorActionPreference = 'Continue'
    Push-Location $src
    try {
        npx --yes pnpm@11 install --frozen-lockfile 2>&1 | Select-Object -Last 3 | Out-Host; if ($LASTEXITCODE) { throw "$($app.id): install failed" }
        npx --yes pnpm@11 build 2>&1 | Select-Object -Last 3 | Out-Host; if ($LASTEXITCODE) { throw "$($app.id): build failed" }
        node $pack --app dist-app --out $dir --platforms $plat | Out-Host; if ($LASTEXITCODE) { throw "$($app.id): pack failed" }
    } finally { Pop-Location }
    "path $($app.path) at $((git -C $repo rev-parse --short HEAD 2>$null))"
}

try {
    foreach ($app in $list) {
        $dir = Join-Path $WorkDir "$($app.id)-pkg"
        Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
        New-Item -ItemType Directory -Force $dir | Out-Null
        $how = $null
        $r = $Route
        if ($app.route) {
            if ($app.route -notin @('release', 'build')) { throw "$($app.id): bundled-apps.json route '$($app.route)' is not release or build" }
            if ($Route -ne 'auto' -and $Route -ne $app.route) { throw "$($app.id): -Route $Route conflicts with its bundled-apps.json route '$($app.route)'" }
            $r = $app.route
        }
        if ($app.path) { $how = Get-FromPath $app $dir }
        elseif ($r -ne 'build') { $how = Get-FromRelease $app $dir }
        if (-not $how) {
            if ($r -eq 'release') { throw "$($app.id): $($app.repo) has no release" }
            $how = Get-ByBuild $app $dir
        }
        $pkgs = @(Get-ChildItem -LiteralPath $dir -File | Where-Object { $_.Name -match "^$([regex]::Escape($app.id))-\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?-$plat\.bosapp$" })
        if ($pkgs.Count -ne 1) { throw "$($app.id): expected one $plat package, found $($pkgs.Count)" }
        $p = $pkgs[0]
        node (Join-Path $PSScriptRoot 'verify-minisig.mjs') $p.FullName $PublicKey | Out-Null
        if ($LASTEXITCODE) { throw "$($app.id): $($p.Name) is not signed with the OS key" }
        Copy-Item -LiteralPath $p.FullName, "$($p.FullName).minisig" $OutDir -Force
        "bundled: {0} ({1}, verified with the OS key)" -f $p.Name, $how
    }
} finally { Remove-Item -Recurse -Force $WorkDir -ErrorAction SilentlyContinue }
