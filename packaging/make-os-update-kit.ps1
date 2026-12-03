# SPDX-License-Identifier: MPL-2.0
# BOS-30: the Windows Sandbox kit that proves BattalionOS updates itself. Nothing is installed on this machine.
#
#   pwsh packaging/make-os-update-kit.ps1 -Kit C:\k30 -Results C:\k30-results -Old <dir> -New <dir> -Apps <dir> -PubKeyFile <k.key.pub>
#
#   -Old / -New  the output folders of release-os.ps1 -TestBuild (an older and a newer version, same throwaway key, BaseUrl
#                file:///C:/BattalionOSKit/): <msi>, <msi>.sig, latest.json
#   -Apps        a folder with the app side of the first run: catalog.json, the app's .bosapp and .sig, feed.json (urls
#                file:///C:/BattalionOSKit/...). The installed OS reads it because -FirstRun of the build named that catalog.
#   -PubKeyFile  the PUBLIC half of the throwaway key (`k.key.pub`). It reaches the test build through an environment
#                variable; it is not in the committed config.
# Double-click <Kit>\check\bos-os-update-check.wsb: a clean Sandbox runs sandbox-os-update-check.ps1 and writes
# results.json, log.txt and screenshots to <Results>.
param(
    [Parameter(Mandatory)][string]$Kit,
    [Parameter(Mandatory)][string]$Results,
    [Parameter(Mandatory)][string]$Old,
    [Parameter(Mandatory)][string]$New,
    [Parameter(Mandatory)][string]$Apps,
    [Parameter(Mandatory)][string]$PubKeyFile,
    [string]$SandboxDir = 'C:\BattalionOSKit'
)
$ErrorActionPreference = 'Stop'
foreach ($d in $Kit, $Results) { New-Item -ItemType Directory -Force $d | Out-Null }
$Kit = (Resolve-Path $Kit).Path; $Results = (Resolve-Path $Results).Path
if ($Results.StartsWith($Kit.TrimEnd('\') + '\') -or $Kit.StartsWith($Results.TrimEnd('\') + '\')) { throw 'Kit and Results must be separate folders' }
$oldMsi = Get-ChildItem $Old -Filter *.msi | Select-Object -First 1
$newMsi = Get-ChildItem $New -Filter *.msi | Select-Object -First 1
if (-not $oldMsi -or -not $newMsi) { throw 'an .msi is missing in -Old or -New' }
$oldV = (Get-Content "$Old\latest.json" -Raw | ConvertFrom-Json).version
$newV = (Get-Content "$New\latest.json" -Raw | ConvertFrom-Json).version
if ([version]$newV -le [version]$oldV) { throw "the new build ($newV) must be newer than the old one ($oldV)" }
foreach ($p in (Get-Content "$New\latest.json" -Raw | ConvertFrom-Json).platforms.PSObject.Properties) {
    if (-not $p.Value.url.StartsWith(([Uri]($SandboxDir.TrimEnd('\') + '\')).AbsoluteUri)) { throw "latest.json url '$($p.Value.url)' must name $SandboxDir (build with -BaseUrl)" }
}
New-Item -ItemType Directory -Force "$Kit\old", "$Kit\new", "$Kit\check" | Out-Null
Copy-Item $oldMsi.FullName, "$($oldMsi.FullName).sig", "$Old\latest.json" "$Kit\old" -Force
Copy-Item $newMsi.FullName, "$($newMsi.FullName).sig", "$New\latest.json" "$Kit\new" -Force
Get-ChildItem $Apps -File | Where-Object { $_.Name -notmatch '\.key' } | ForEach-Object { Copy-Item $_.FullName $Kit -Force }
(Get-Content $PubKeyFile -Raw).Trim() | Set-Content "$Kit\os-update.pub" -Encoding ascii -NoNewline
Copy-Item (Join-Path $PSScriptRoot 'sandbox-kit-start.ps1') "$Kit\start.ps1" -Force
Copy-Item (Join-Path $PSScriptRoot 'sandbox-os-update-check.ps1') "$Kit\check.ps1" -Force
$x = [Security.SecurityElement]
$logon = "powershell.exe -NoProfile -ExecutionPolicy Bypass -File C:\kit\check.ps1 -SandboxDir $SandboxDir -Results C:\results"
@"
<Configuration>
  <Networking>Enable</Networking>
  <VGpu>Default</VGpu>
  <ClipboardRedirection>Disable</ClipboardRedirection>
  <PrinterRedirection>Disable</PrinterRedirection>
  <AudioInput>Disable</AudioInput>
  <VideoInput>Disable</VideoInput>
  <MappedFolders>
    <MappedFolder><HostFolder>$($x::Escape($Kit))</HostFolder><SandboxFolder>C:\kit</SandboxFolder><ReadOnly>true</ReadOnly></MappedFolder>
    <MappedFolder><HostFolder>$($x::Escape($Results))</HostFolder><SandboxFolder>C:\results</SandboxFolder><ReadOnly>false</ReadOnly></MappedFolder>
  </MappedFolders>
  <LogonCommand><Command>$($x::Escape($logon))</Command></LogonCommand>
</Configuration>
"@ | Set-Content "$Kit\check\bos-os-update-check.wsb" -Encoding utf8
"kit ready: $Kit  (old $oldV, new $newV)"
Get-ChildItem $Kit -Recurse -File | ForEach-Object { '{0,12:N0}  {1}' -f $_.Length, $_.FullName.Substring($Kit.Length + 1) }
