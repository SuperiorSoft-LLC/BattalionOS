# SPDX-License-Identifier: MPL-2.0
# CM-E2E-1: the whole Cloud Manager prototype, end to end, on a SIMULATED server and on This PC. Loopback only: never a
# live server, never WebServices, never the owner's BattalionOS (port 18990, %LOCALAPPDATA%\SuperiorSoft\BattalionOS).
#
#   pwsh scripts/cm-e2e.ps1                  publish the test images, write the sandboxed catalog, run every step
#   pwsh scripts/cm-e2e.ps1 -Parts server    only the simulated server (or: local)
#   pwsh scripts/cm-e2e.ps1 -Keep            leave the sim and the run folder for a look (remove them with -CleanOnly)
#   pwsh scripts/cm-e2e.ps1 -CleanOnly       remove what a run made, by name
#
# What it uses (docs/image-pipeline.md): the local registry bos-local-registry (127.0.0.1:18980, kept), the signed local
# catalog and test keys in <local repo>\test-catalog\local and test-keys\local-pipeline (read only), scripts/image-publish.sh.
# What it makes, all removed at the end by name (no prune):
#   - images pushed to the local registry under test tags (bos/cloud-manager:bos-test-e2e-1 and -2, the manager and its
#     re-signed N+1 build; bos/starbase:0.1.0-bos-test-e2e (starbase plus a wget probe), bos/starbase:0.1.1-bos-test-e2e
#     and bos/mirror/caddy:2.9.2-bos-test-e2e, trivial N+1 retags)
#     and their local tags;
#     registry:2 keeps no delete API on, so the registry's copies stay under those test tags;
#   - a run folder %TEMP%\bos-test-e2e-run: a sandboxed copy of the catalog with starbase 0.1.1 added, re-signed with the
#     catalog TEST key (same signer, key id 72B6A8F666FC55DD);
#   - the test (crates/battalion-desktop/tests/cm_e2e.rs) makes the sim container bos-test-e2e-srv and its volume, and a
#     temp HOME with its own keystore; on This PC it installs and removes one service (postgres, container bos-postgres).
# Guards: at least 10 GB free on C: and 4 GB free memory before it starts; cargo and docker builds use -j 2.
# The result table is printed at the end and written to <run folder>\result.md (and to the console when -Keep is off).
param(
    [ValidateSet('server,local', 'server', 'local')][string]$Parts = 'server,local',
    [switch]$Keep,
    [switch]$CleanOnly
)
$ErrorActionPreference = 'Stop'
$Root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Set-Location $Root
$LocalRepo = if ($env:BOS_LOCAL_REPO) { $env:BOS_LOCAL_REPO } else { Join-Path $env:USERPROFILE 'BattalionOS Files\Dev\local-repo' }
$CatalogSrc = Join-Path $LocalRepo 'test-catalog\local'
$KeyDir = Join-Path $LocalRepo 'test-keys\local-pipeline'
$Run = Join-Path $env:TEMP 'bos-test-e2e-run'
$Reg = '127.0.0.1:18980'
$KeyId = '72B6A8F666FC55DD'
$Tags = @("$Reg/bos/cloud-manager:bos-test-e2e-1", "$Reg/bos/cloud-manager:bos-test-e2e-2", "$Reg/bos/starbase:0.1.0-bos-test-e2e", "$Reg/bos/starbase:0.1.1-bos-test-e2e", "$Reg/bos/mirror/caddy:2.9.2-bos-test-e2e")
$bash = Join-Path ${env:ProgramFiles} 'Git\bin\bash.exe'
if (-not $env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = Join-Path $Root 'target' }

function Clean {
    foreach ($c in @('bos-test-e2e-srv')) { docker rm -f $c 2>$null | Out-Null }
    foreach ($v in @('bos-test-e2e-srv-docker')) { docker volume rm $v 2>$null | Out-Null }
    foreach ($t in $Tags) { docker rmi $t 2>$null | Out-Null }
    if (Test-Path $Run) { Remove-Item -Recurse -Force $Run }
    Write-Host 'cm-e2e: cleaned (bos-local-registry and its volume kept)'
}
if ($CleanOnly) { Clean; exit 0 }

# ---- guards
$freeGb = [int]((Get-PSDrive C).Free / 1GB)
$freeMemGb = [int]((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1MB)
if ($freeGb -lt 10) { throw "cm-e2e: only $freeGb GB free on C: (10 needed)" }
if ($freeMemGb -lt 4) { throw "cm-e2e: only $freeMemGb GB memory free (4 needed)" }
if ((docker container inspect -f '{{.State.Running}}' bos-local-registry 2>$null) -ne 'true') { throw 'cm-e2e: bos-local-registry is not running (scripts/image-publish.sh registry)' }
foreach ($f in @("$CatalogSrc\catalog.json", "$KeyDir\catalog-test.key", "$KeyDir\cosign.pub")) { if (-not (Test-Path $f)) { throw "cm-e2e: $f is missing (run scripts/local-catalog.ps1 first)" } }
if (-not (docker image inspect bos-test-srv:b4 2>$null)) { docker build -q -t bos-test-srv:b4 (Join-Path $Root 'scripts\test-server') | Out-Null }

# The Docker build context is the repository root: a cargo target inside it would be sent whole.
if ((Test-Path (Join-Path $Root 'target')) -and ($env:CARGO_TARGET_DIR -eq (Join-Path $Root 'target'))) {
    Write-Warning 'cm-e2e: <repo>\target is inside the docker build context; set CARGO_TARGET_DIR outside the checkout to keep builds small'
}

function Publish([string[]]$a) {
    $out = & $bash (Join-Path $Root 'scripts/image-publish.sh') @a 2>&1
    $last = ($out | Select-Object -Last 1)
    if ($LASTEXITCODE -ne 0 -or $last -notmatch '^DIGEST (\S+)$') { $out | Select-Object -Last 20 | Write-Host; throw "cm-e2e: image-publish $($a -join ' ') failed" }
    return $Matches[1]
}
function Sign([string[]]$a) {
    & cargo run -q -j 2 -p battalion-services --bin catalog-sign -- @a
    if ($LASTEXITCODE -ne 0) { throw "cm-e2e: catalog-sign $($a -join ' ') failed" }
}

if (Test-Path $Run) { Remove-Item -Recurse -Force $Run }
New-Item -ItemType Directory -Force "$Run\ctx" | Out-Null
Copy-Item -Recurse $CatalogSrc "$Run\catalog"
$Cat = "$Run\catalog"

Write-Host '##infantry progress 1/4 the manager image (build, push, cosign sign)'
$Mgr = Publish @('--repo', 'bos/cloud-manager', '--tag', 'bos-test-e2e-1', '--dockerfile', 'crates/bos-cloud-manager/Dockerfile', '--build-arg', 'CARGO_JOBS=2')

Write-Host '##infantry progress 2/4 the re-signed manager build (N+1) and starbase 0.1.1 (a trivial retag)'
"FROM $Mgr`nLABEL org.battalionos.test=bos-test-e2e-2`n" | Set-Content -NoNewline "$Run\ctx\manager-next.Dockerfile"
$MgrNext = Publish @('--repo', 'bos/cloud-manager', '--tag', 'bos-test-e2e-2', '--dockerfile', "$Run\ctx\manager-next.Dockerfile", '--context', "$Run\ctx")
# Starbase's image is distroless with no wget, so its manifest's `health.http` (a wget probe inside the container, see
# battalion-services spec.rs) can never pass and the engine undoes the install. Until the starbase image ships a probe (see
# the CM-E2E-1 report), the test images add a static busybox as /bin/wget on top of the catalog's image: starbase
# 0.1.0-bos-test-e2e (pinned in the sandboxed 0.1.0 manifest) and 0.1.1-bos-test-e2e (one more label, the N+1).
$sb0 = Get-Content "$Cat\manifests\starbase-0.1.0.json" -Raw | ConvertFrom-Json
"FROM busybox:1.36-musl AS bb`nFROM $($sb0.image.ref)@$($sb0.image.digest)`nCOPY --from=bb /bin/busybox /bin/wget`nLABEL org.battalionos.test=bos-test-e2e-starbase-probe`n" | Set-Content -NoNewline "$Run\ctx\starbase-probe.Dockerfile"
$null = Publish @('--repo', 'bos/starbase', '--tag', '0.1.0-bos-test-e2e', '--dockerfile', "$Run\ctx\starbase-probe.Dockerfile", '--context', "$Run\ctx", '--manifest', "$Cat\manifests\starbase-0.1.0.json")
$sbp = Get-Content "$Cat\manifests\starbase-0.1.0.json" -Raw | ConvertFrom-Json
"FROM $($sbp.image.ref)@$($sbp.image.digest)`nLABEL org.battalionos.test=bos-test-e2e-starbase-0.1.1`n" | Set-Content -NoNewline "$Run\ctx\starbase-next.Dockerfile"
$sbp.version = '0.1.1'
$sbp | ConvertTo-Json -Depth 20 | Set-Content "$Cat\manifests\starbase-0.1.1.json"
$null = Publish @('--repo', 'bos/starbase', '--tag', '0.1.1-bos-test-e2e', '--dockerfile', "$Run\ctx\starbase-next.Dockerfile", '--context', "$Run\ctx", '--manifest', "$Cat\manifests\starbase-0.1.1.json")
$cd0 = Get-Content "$Cat\manifests\caddy-2.9.1.json" -Raw | ConvertFrom-Json
"FROM $($cd0.image.ref)@$($cd0.image.digest)`nLABEL org.battalionos.test=bos-test-e2e-caddy-2.9.2`n" | Set-Content -NoNewline "$Run\ctx\caddy-next.Dockerfile"
$cd0.version = '2.9.2'
$cd0 | ConvertTo-Json -Depth 20 | Set-Content "$Cat\manifests\caddy-2.9.2.json"
$null = Publish @('--repo', 'bos/mirror/caddy', '--tag', '2.9.2-bos-test-e2e', '--dockerfile', "$Run\ctx\caddy-next.Dockerfile", '--context', "$Run\ctx", '--manifest', "$Cat\manifests\caddy-2.9.2.json")

Write-Host '##infantry progress 3/4 the sandboxed catalog (starbase 0.1.1 added, re-signed with the catalog test key)'
# Starbase is served behind Caddy at starbase.<target domain>: its manifest names its web port (the local catalog's
# copy of the WebServices manifest has no web block, so the edge would route nothing; see the CM-E2E-1 report).
foreach ($v in @('0.1.0', '0.1.1')) {
    $p = "$Cat\manifests\starbase-$v.json"
    $m = Get-Content $p -Raw | ConvertFrom-Json
    if (-not $m.web) { $m | Add-Member -NotePropertyName web -NotePropertyValue ([pscustomobject]@{ port = 'http'; path = '/'; domain = 'auto' }) }
    $m | ConvertTo-Json -Depth 20 | Set-Content $p
}
$c = Get-Content "$Cat\catalog.json" -Raw | ConvertFrom-Json
$sb = $c.services | Where-Object id -eq 'starbase'
$sb.versions = @($sb.versions | Where-Object version -ne '0.1.1') + @([pscustomobject]@{ version = '0.1.1'; manifestUrl = 'manifests/starbase-0.1.1.json'; manifestSigUrl = 'manifests/starbase-0.1.1.json.minisig' })
$cd = $c.services | Where-Object id -eq 'caddy'
$cd.versions = @($cd.versions | Where-Object version -ne '2.9.2') + @([pscustomobject]@{ version = '2.9.2'; manifestUrl = 'manifests/caddy-2.9.2.json'; manifestSigUrl = 'manifests/caddy-2.9.2.json.minisig' })
$c | ConvertTo-Json -Depth 20 | Set-Content "$Cat\catalog.json"
foreach ($m in Get-ChildItem "$Cat\manifests\*.json") { Sign @('sign-manifest', $m.FullName, '--key', "$KeyDir\catalog-test.key") }
Sign @('sign', "$Cat\catalog.json", '--key', "$KeyDir\catalog-test.key")
Sign @('verify', "$Cat\catalog.json", '--pub', "$KeyDir\catalog-test.pub")

Write-Host '##infantry progress 4/4 the scenario (cargo test cm_e2e)'
$env:BOS_CM_E2E = '1'
$env:BOS_E2E_PARTS = $Parts
$env:BOS_E2E_CATALOG = ([System.Uri]"$Cat\catalog.json").AbsoluteUri
$env:BOS_E2E_CATALOG_KEY_ID = $KeyId
$env:BOS_E2E_MANAGER_IMAGE = $Mgr
$env:BOS_E2E_MANAGER_NEXT = $MgrNext
$env:BOS_E2E_COSIGN_PUB = "$KeyDir\cosign.pub"
$env:BOS_E2E_STARBASE_NEXT = '0.1.1'
$env:BOS_E2E_CADDY_NEXT = '2.9.2'
if ($Keep) { $env:BOS_E2E_KEEP = '1' }
# Never the owner's instance: the scenario's HOME is a temp folder made by the test; these must not leak in.
Get-ChildItem env: | Where-Object { $_.Name -match '^(BATTALION_|INFANTRY_|AGENTHQ_)' } | ForEach-Object { Remove-Item "env:$($_.Name)" }
# The desktop crate's bin needs a UI bundle to compile; the test uses only the library.
$dist = Join-Path $Root 'crates\battalion-desktop\ui\dist'
if (-not (Test-Path $dist)) { New-Item -ItemType Directory -Force $dist | Out-Null; '<!doctype html>' | Set-Content "$dist\index.html" }
cargo test -j 2 -p battalion-desktop --test cm_e2e -- --nocapture --test-threads 1 2>&1 | Tee-Object -FilePath "$Run\test.log"
$code = $LASTEXITCODE
Select-String -Path "$Run\test.log" -Pattern '^\|' | ForEach-Object { $_.Line } | Set-Content "$Run\result.md"
if (-not $Keep) { $res = Get-Content "$Run\result.md" -Raw; Clean; Write-Host $res }
Write-Host ("cm-e2e: " + $(if ($code -eq 0) { 'PASS' } else { 'FAIL' }))
exit $code
