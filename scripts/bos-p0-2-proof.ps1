# SPDX-License-Identifier: MPL-2.0
#Requires -Version 7
# BOS-P0-2 proof on the LOCAL feed (scripts/local-os-repo.ps1), in its sandboxed test instance (own identity, own folders):
#   (b) a start beside an instance whose window was hidden from outside gets a working window in under -MaxTakeoverSec;
#   (d) an update to a build that does not start is rolled back ONCE: no update loop over -WatchSec, no false "Updated", the
#       installer registration back on N, the version on the skip list.
#
#   scripts/local-os-repo.ps1 build -Version 0.91.0 -Ref <good ref> -NoPublish
#   scripts/local-os-repo.ps1 build -Version 0.91.1 -Ref <a ref whose OS ends at start> -NoPublish
#   pwsh scripts/bos-p0-2-proof.ps1 -Good 0.91.0 -Broken 0.91.1 [-Reset 0.90.1]
#
# The feed is put back to -Reset, the instance removed and the server stopped at the end (always). Processes are found by the
# instance's own folder and pid, never by image name. Loopback only.
param(
    [Parameter(Mandatory)][string]$Good,
    [Parameter(Mandatory)][string]$Broken,
    [string]$Reset = '0.90.1',
    [string]$Instance = 'p02',
    [int]$PollSec = 5,
    [int]$MaxTakeoverSec = 7,
    [int]$WatchSec = 120
)
$ErrorActionPreference = 'Stop'
$lr = Join-Path $PSScriptRoot 'local-os-repo.ps1'
$Root = Join-Path $env:USERPROFILE 'BattalionOS Files\Dev\local-repo'
$inst = Join-Path $Root "instances\$Instance"
$identity = Get-Content (Join-Path $PSScriptRoot 'local-repo\identity.json') -Raw | ConvertFrom-Json
$product = $identity.productName
$osHome = Join-Path $inst 'os'
$updLog = Join-Path $osHome 'logs\os-update.log'; $osLog = Join-Path $osHome 'logs\os.log'
$fail = 0
function Check($name, $ok, $detail = '') { if ($ok) { Write-Host "PASS $name $detail" -ForegroundColor Green } else { Write-Host "FAIL $name $detail" -ForegroundColor Red; $script:fail++ } }
function LR { & pwsh -NoProfile -File $lr @args -Instance $Instance -PollSec $PollSec; if ($LASTEXITCODE) { throw "local-os-repo $($args -join ' ') exited $LASTEXITCODE" } }
Add-Type -Namespace P02 -Name W -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
'@
function Inst-Exe { Get-ChildItem (Join-Path $inst 'app') -Filter *.exe -File -ErrorAction SilentlyContinue | Where-Object { $_.Name -notmatch '^unins' } | Select-Object -First 1 }
function Inst-Pids { $dir = (Join-Path $inst 'app') + '\'; @(Get-CimInstance Win32_Process -Filter "Name LIKE '%.exe'" | Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith($dir, [StringComparison]::OrdinalIgnoreCase) -and $_.CommandLine -notmatch 'bos-app-worker' } | ForEach-Object { [int]$_.ProcessId }) }
function Shown([int]$id) { $x = Get-Process -Id $id -ErrorAction SilentlyContinue; [bool]($x -and $x.MainWindowHandle -ne 0 -and [P02.W]::IsWindowVisible($x.MainWindowHandle)) }
function Installed { 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall', 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall' | ForEach-Object { Get-ChildItem $_ -ErrorAction SilentlyContinue | Get-ItemProperty -ErrorAction SilentlyContinue | Where-Object { $_.DisplayName -eq $product } } }
function Lines([string]$f, [string]$pat) { if (Test-Path $f) { @(Select-String -Path $f -Pattern $pat -SimpleMatch) } else { @() } }
# The helper's installer runs of an update (its own "msiexec exit N" line; the rollback's reinstall says "reinstalled").
function InstallerRuns { if (Test-Path $updLog) { @(Select-String -Path $updLog -Pattern '\] msiexec exit -?\d+$|Z msiexec exit -?\d+$') } else { @() } }
# A second start with the instance's own environment (as local-os-repo.ps1 start sets it), from this script's process.
#   The environment is put back afterwards: the local-os-repo calls after it must see this PC's own profile.
function Start-Second {
    $saved = @{}; Get-ChildItem Env: | ForEach-Object { $saved[$_.Name] = $_.Value }
    $exe = (Inst-Exe).FullName
    try {
        Get-ChildItem Env: | Where-Object { $_.Name -match '^(INFANTRY_|AGENTHQ_|BATTALION_)' } | ForEach-Object { Remove-Item "Env:$($_.Name)" }
        $env:BATTALION_HOME = $osHome; $env:HOME = Join-Path $inst 'home'; $env:USERPROFILE = Join-Path $inst 'home'
        $env:APPDATA = Join-Path $inst 'roaming'; $env:LOCALAPPDATA = Join-Path $inst 'local'
        Start-Process -FilePath $exe -WorkingDirectory (Join-Path $inst 'app') -PassThru
    } finally {
        Get-ChildItem Env: | Where-Object { -not $saved.ContainsKey($_.Name) } | ForEach-Object { Remove-Item "Env:$($_.Name)" }
        foreach ($k in $saved.Keys) { Set-Item "Env:$k" $saved[$k] }
    }
}

try {
    LR serve
    LR publish -Version $Good
    if (Installed) { LR clean }
    LR install -Version $Good
    LR start
    $os = @(Inst-Pids | Where-Object { Shown $_ })[0]
    Check "N=$Good runs with its window" ([bool]$os) "pid $os"

    # (b) The window hidden from outside, then BattalionOS opened again.
    $hwnd = (Get-Process -Id $os).MainWindowHandle
    [void][P02.W]::ShowWindow($hwnd, 0)   # SW_HIDE
    Start-Sleep -Milliseconds 500
    Check '(b) the window is hidden from outside' (-not [P02.W]::IsWindowVisible($hwnd))
    $t = Get-Date; $second = Start-Second
    $shownAt = $null
    while (((Get-Date) - $t).TotalSeconds -lt 40 -and -not $shownAt) {
        Start-Sleep -Milliseconds 100
        $up = @(Inst-Pids | Where-Object { $_ -ne $second.Id -and (Shown $_) })
        if ($up -and ($second.HasExited -or $up -contains $second.Id)) { $shownAt = (Get-Date) - $t }
        if ($second.HasExited -and [P02.W]::IsWindowVisible($hwnd)) { $shownAt = (Get-Date) - $t }
    }
    $secs = if ($shownAt) { [math]::Round($shownAt.TotalSeconds, 1) } else { 'none in 40' }
    $how = if ($second.HasExited -and (Get-Process -Id $os -ErrorAction SilentlyContinue)) { 'handed over, the same instance shows its window' } else { 'taken over' }
    Check "(b) a working window in under $MaxTakeoverSec s" ($shownAt -and $shownAt.TotalSeconds -lt $MaxTakeoverSec) "$secs s ($how)"
    Write-Host '--- os.log (hand-off)'; Get-Content $osLog -Tail 8

    # (d) The feed offers a build that ends at start.
    $logBefore = (InstallerRuns).Count
    $pidsSeen = [System.Collections.Generic.HashSet[int]]::new(); foreach ($p in Inst-Pids) { [void]$pidsSeen.Add($p) }
    LR publish -Version $Broken
    $t = Get-Date
    while (((Get-Date) - $t).TotalSeconds -lt 300 -and -not (Lines $updLog 'helper: done: RolledBack').Count) { Start-Sleep 1; foreach ($p in Inst-Pids) { [void]$pidsSeen.Add($p) } }
    Start-Sleep 2; foreach ($p in Inst-Pids) { [void]$pidsSeen.Add($p) }   # the old version the rollback started
    Check "(d) the update to $Broken was rolled back" ((Lines $updLog "rolling back to $Good").Count -ge 1) "$([math]::Round(((Get-Date) - $t).TotalSeconds)) s after the publish"
    $afterRollback = $pidsSeen.Count
    Write-Host "watching $WatchSec s for a loop (the feed still offers $Broken; the instance polls every $PollSec s)..."
    $t = Get-Date
    while (((Get-Date) - $t).TotalSeconds -lt $WatchSec) { Start-Sleep 1; foreach ($p in Inst-Pids) { [void]$pidsSeen.Add($p) } }
    $now = @(Inst-Pids)
    Check '(d) one rollback, no update loop' ((Lines $updLog 'rolling back to').Count -eq 1 -and ((InstallerRuns).Count - $logBefore) -eq 1) "rollbacks $((Lines $updLog 'rolling back to').Count), update installer runs since the publish $((InstallerRuns).Count - $logBefore)"
    Check '(d) no new OS process during the watch' ($pidsSeen.Count -eq $afterRollback) "processes seen: $($pidsSeen.Count) (at rollback $afterRollback)"
    Check "(d) no false 'Updated'" ((Lines $updLog "BattalionOS $Broken started healthy").Count -eq 0 -and (Lines $updLog 'Updated').Count -eq 0)
    Check "(d) BattalionOS $Good runs, with its window" ($now.Count -eq 1 -and (Shown $now[0]) -and (Inst-Exe).VersionInfo.ProductVersion -eq $Good) "pids $now, exe $((Inst-Exe).VersionInfo.ProductVersion)"
    $reg = @(Installed | ForEach-Object DisplayVersion)
    Check "(d) the installer registration is back on $Good" ($reg.Count -eq 1 -and $reg[0] -eq $Good) "registered: $($reg -join ', ')"
    $skip = Join-Path $osHome 'os-update-skip.json'
    Check "(d) $Broken is on the skip list" ((Test-Path $skip) -and ((Get-Content $skip -Raw | ConvertFrom-Json).versions -contains $Broken))
    Check '(d) the rollback notice was shown once' ((Lines $osLog "notice: The update to BattalionOS $Broken did not start").Count -eq 1)
    Write-Host '--- os-update.log'; Get-Content $updLog -Tail 25
}
finally {
    try { LR clean } catch { Write-Host "clean: $_" }
    try { LR publish -Version $Reset } catch { Write-Host "reset the feed: $_" }
    try { LR stop } catch { Write-Host "stop: $_" }
}
if ($fail) { Write-Host "$fail check(s) failed" -ForegroundColor Red; exit 1 } else { Write-Host 'all passed' }
