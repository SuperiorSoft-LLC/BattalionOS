# SPDX-License-Identifier: MPL-2.0
# OS-MODULES-1 step 5 (CI side): build the OS modules the OS carries (modules/<id>, wasm32), sign each with the OS key, and lay
# them out as the bundle `modhost::lay_down_bundled` reads at first start:
#
#   <OutDir>\modules\<id>\<version>\module.json, module.wasm, module.wasm.minisig
#   <OutDir>\modules-index.json      {"modules":[{"id","version","manifest","wasm","sig","sha256"}]}  (file names, for latest.json)
#   <OutDir>\<id>-<version>.wasm, <id>-<version>.wasm.minisig        the same bytes under flat names (release assets)
#
# The signature is the Tauri signer's (the same key and password as the MSI: BATTALION_UPDATER_KEY_FILE /
# BATTALION_UPDATER_KEY_PASSWORD, or -KeyFile), decoded to the minisign text the OS verifies (prehashed `ED`). Every module is
# then checked against the OS public key of crates/battalion-desktop/tauri.conf.json (packaging/verify-minisig.mjs), or
# -PublicKey: an unsigned or wrong-key module never reaches a bundle. Pass <OutDir> to release-os.ps1 / release-suites.ps1 as
# -Bundled (with the apps beside it): the MSI lays the folder down as bundled\modules\ and latest.json names each module.
#
#   pwsh packaging/build-modules.ps1 -OutDir <folder> [-Ids <id,...>]  (default: every folder under modules\ that holds a module.json) [-KeyFile <minisign key>] [-PublicKey <key>]
param(
    [Parameter(Mandatory)][string]$OutDir,
    [string[]]$Ids,
    [string]$KeyFile,
    [string]$PublicKey
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $KeyFile) { $KeyFile = $env:BATTALION_UPDATER_KEY_FILE }
if (-not $KeyFile -or -not (Test-Path -LiteralPath $KeyFile -PathType Leaf)) { throw 'no signing key: set BATTALION_UPDATER_KEY_FILE (a path) or pass -KeyFile' }
if (-not $PublicKey) { $PublicKey = (Get-Content (Join-Path $repo 'crates\battalion-desktop\tauri.conf.json') -Raw | ConvertFrom-Json).plugins.updater.pubkey }
# BUILD-FIX-1: no module or category list here. Every modules\<id>\module.json is a module; its manifest (category, provides,
# permissions...) is bundled as written, so a new module needs no change to this script.
if (-not $Ids) { $Ids = @(Get-ChildItem -LiteralPath (Join-Path $repo 'modules') -Directory | Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName 'module.json') } | Sort-Object Name | ForEach-Object Name) }
if (-not $Ids) { throw 'no module found under modules\ (a module folder holds a module.json)' }
New-Item -ItemType Directory -Force $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path
& rustup target add wasm32-unknown-unknown 2>&1 | Out-Null

$index = @()
foreach ($id in $Ids) {
    $src = Join-Path $repo "modules\$id"
    if (-not (Test-Path -LiteralPath (Join-Path $src 'Cargo.toml')) -or -not (Test-Path -LiteralPath (Join-Path $src 'module.json'))) { throw "no module at modules\$id (needs Cargo.toml and module.json)" }
    $manifestText = (Get-Content -LiteralPath (Join-Path $src 'module.json') -Raw).Trim()
    $mj = $manifestText | ConvertFrom-Json
    if ($mj.id -ne $id) { throw "modules\${id}\module.json: id '$($mj.id)' is not the folder name" }
    $version = ((Get-Content -LiteralPath (Join-Path $src 'Cargo.toml')) | Where-Object { $_ -match '^version\s*=\s*"([^"]+)"' } | Select-Object -First 1) -replace '^version\s*=\s*"([^"]+)".*', '$1'
    if ($version -notmatch '^\d+\.\d+\.\d+$') { throw "modules\$id\Cargo.toml: version '$version' is not x.y.z" }
    if ($mj.version -ne $version) { throw "modules\${id}: module.json version '$($mj.version)' differs from Cargo.toml '$version'" }
    $target = Join-Path $repo "target\modules-$id"
    Push-Location $src
    # ONE artifact for every platform: the wasm must not depend on where it was built (the desktop and Android jobs build on
    # different runners; checkout and cargo paths leak into the bytes, which gave 87605 vs 87597). Remap them to fixed names.
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
    $rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $HOME '.rustup' }
    # CARGO_ENCODED_RUSTFLAGS (flags joined by 0x1f) keeps a path with a space ("C:\My Repo") as ONE flag; RUSTFLAGS splits on spaces.
    $oldFlags = $env:RUSTFLAGS; $oldEnc = $env:CARGO_ENCODED_RUSTFLAGS
    $flags = @(); if ($oldEnc) { $flags += $oldEnc -split [char]0x1f } elseif ($oldFlags) { $flags += $oldFlags -split '\s+' | Where-Object { $_ } }
    $flags += @("--remap-path-prefix=$repo=/bos", "--remap-path-prefix=$cargoHome=/cargo", "--remap-path-prefix=$rustupHome=/rustup")
    try { $env:CARGO_TARGET_DIR = $target; Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue; $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1f; & cargo build --release --locked --target wasm32-unknown-unknown --quiet; if ($LASTEXITCODE) { throw "modules\${id}: cargo build failed" } }
    finally { Pop-Location; Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue; if ($null -eq $oldEnc) { Remove-Item Env:CARGO_ENCODED_RUSTFLAGS -ErrorAction SilentlyContinue } else { $env:CARGO_ENCODED_RUSTFLAGS = $oldEnc }; if ($null -ne $oldFlags) { $env:RUSTFLAGS = $oldFlags } }
    $wasm = Get-ChildItem (Join-Path $target 'wasm32-unknown-unknown\release') -Filter '*.wasm' -File | Select-Object -First 1
    if (-not $wasm) { throw "modules\${id}: no .wasm built" }
    $dir = Join-Path $OutDir "modules\$id\$version"
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force $dir | Out-Null
    $file = Join-Path $dir 'module.wasm'
    Copy-Item $wasm.FullName $file
    # Sign with the Tauri signer (the MSI's key handling), then turn its .sig (base64 of the minisign text) into module.wasm.minisig.
    $env:TAURI_SIGNING_PRIVATE_KEY_PATH = $KeyFile
    if ($env:BATTALION_UPDATER_KEY_PASSWORD) { $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = $env:BATTALION_UPDATER_KEY_PASSWORD }
    Push-Location (Join-Path $repo 'crates\battalion-desktop')
    try { pnpm dlx '@tauri-apps/cli@2' signer sign $file | Out-Null; if ($LASTEXITCODE) { throw "modules\${id}: signing failed (wrong key file or password?)" } }
    finally { Pop-Location; Remove-Item Env:TAURI_SIGNING_PRIVATE_KEY_PATH, Env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD -ErrorAction SilentlyContinue }
    $minisig = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String((Get-Content "$file.sig" -Raw).Trim()))
    Remove-Item "$file.sig"
    [IO.File]::WriteAllText("$file.minisig", $minisig)
    node (Join-Path $PSScriptRoot 'verify-minisig.mjs') $file $PublicKey | Out-Null
    if ($LASTEXITCODE) { throw "modules\${id} ${version}: the signature does not verify under the OS key; not bundled" }
    # The manifest (the same fields scripts/install-os-module.ps1 writes), last: a folder counts once its files verify.
    [IO.File]::WriteAllText((Join-Path $dir 'module.json'), $manifestText)
    $flat = "$id-$version.wasm"
    Copy-Item $file (Join-Path $OutDir $flat) -Force
    Copy-Item "$file.minisig" (Join-Path $OutDir "$flat.minisig") -Force
    $sha = (Get-FileHash $file -Algorithm SHA256).Hash.ToLower()
    $index += [ordered]@{ id = $id; version = $version; manifest = $manifestText; wasm = $flat; sig = "$flat.minisig"; sha256 = $sha }
    "module $id $version signed and verified: sha256 $sha"
}
# one line per module, "<id> <version> <sha256>": the desktop and the Android job each write it; packaging/check-modules-equal.ps1 compares them
($index | ForEach-Object { "$($_.id) $($_.version) $($_.sha256)" }) | Set-Content (Join-Path $OutDir 'modules.sha256') -Encoding ascii
([ordered]@{ modules = @($index) } | ConvertTo-Json -Depth 6) | Set-Content (Join-Path $OutDir 'modules-index.json') -Encoding utf8
"modules bundle in ${OutDir}\modules (index: modules-index.json)"
