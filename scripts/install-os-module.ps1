# SPDX-License-Identifier: MPL-2.0
# OS-MODULES-1: build one OS module (modules/<id>, wasm32), sign it with the local TEST key and drop it into a sandbox
# instance's `<home>\modules\<id>\<version>\`. A running OS (watcher, setting modules.watchMs) swaps it in live.
# Never touches an owner home: -SandboxHome must be a sandbox instance folder (checked below).
#
#   pwsh scripts/install-os-module.ps1 -SandboxHome <instance home> -Key <local-test.key> -Version 1.2.0 [-Feature v2|bad] [-Id notices]
#   -Tamper    flips one byte after signing   (the OS must refuse it)
#   -NoSign    leaves the .minisig out        (the OS must refuse it)
# Prints the folder and the sha256 of module.wasm (the same bytes must serve on desktop and phone).
param(
    [Parameter(Mandatory)][string]$SandboxHome,
    [Parameter(Mandatory)][string]$Key,
    [Parameter(Mandatory)][string]$Version,
    [string]$Id = 'notices',
    [ValidateSet('', 'v2', 'bad')][string]$Feature = '',
    [switch]$Tamper, [switch]$NoSign
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
if ($SandboxHome -match 'BattalionOS\\?$' -or $SandboxHome -notmatch 'local-repo-test|instance|sandbox|QA_') { throw "refusing: $SandboxHome does not look like a sandbox instance home" }
if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw "version must be x.y.z" }
$src = Join-Path $repo "modules\$Id"
$cargoTarget = Join-Path $repo ("target\modules-$Id" + $(if ($Feature) { "-$Feature" } else { '' }))
$args_ = @('build', '--release', '--target', 'wasm32-unknown-unknown', '--quiet')
if ($Feature) { $args_ += @('--features', $Feature) }
Push-Location $src
try { $env:CARGO_TARGET_DIR = $cargoTarget; & cargo @args_; if ($LASTEXITCODE) { throw "cargo build failed" } } finally { Pop-Location; Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue }
$wasm = Get-ChildItem (Join-Path $cargoTarget 'wasm32-unknown-unknown\release') -Filter '*.wasm' | Select-Object -First 1
if (-not $wasm) { throw "no .wasm built" }
$dir = Join-Path $SandboxHome "modules\$Id\$Version"
if (Test-Path $dir) { throw "$dir already exists: pick a new version (an installed version is never overwritten)" }
$prefix = "$Id."
$json = '{"id":"' + $Id + '","version":"' + $Version + '","category":"notifications","prefix":"' + $prefix + '","provides":[{"api":"bos.' + $Id + '","version":"1.0.0"}],"runtime":"wasm","entry":"module.wasm"}'
# stage next to the target in a dot-folder (the host never reads a dot-folder as a version), then ONE rename: the watcher
# sees the version folder only when all three files are in it
$stage = Join-Path $SandboxHome ("modules\$Id\.stage-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $stage | Out-Null
try {
    Copy-Item $wasm.FullName (Join-Path $stage 'module.wasm')
    if (-not $NoSign) { & node (Join-Path $repo 'scripts\local-repo\sign-file.mjs') (Join-Path $stage 'module.wasm') $Key | Out-Null; if ($LASTEXITCODE) { throw "sign failed" } }
    if ($Tamper) { $b = [IO.File]::ReadAllBytes((Join-Path $stage 'module.wasm')); $b[$b.Length - 1] = $b[$b.Length - 1] -bxor 1; [IO.File]::WriteAllBytes((Join-Path $stage 'module.wasm'), $b) }
    [IO.File]::WriteAllText((Join-Path $stage 'module.json'), $json)
    Move-Item $stage $dir
} finally { Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue }
"installed $Id $Version into $dir"
"sha256 " + (Get-FileHash (Join-Path $dir 'module.wasm') -Algorithm SHA256).Hash.ToLower()
