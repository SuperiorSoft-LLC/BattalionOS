# SPDX-License-Identifier: MPL-2.0
# BOS-P0-1 end to end, in a SANDBOX: a start never leaves the person without a window, the startup crash guard, the OS update
# helper (stop the old tree, roll back a new version that does not start) and an installed app copied in.
#
#   cargo build -p battalion-desktop --features test-update   with TAURI_CONFIG={"identifier":"org.battalionos.desktop.p0test"}
#   pwsh scripts/bos-p0-1-e2e.ps1 -Exe <that build>\debug\battalion-desktop.exe [-App <installed app folder to copy>] [-Keep]
#
# Sandbox: the OS runs from a copy under -Root with BATTALION_HOME, HOME, USERPROFILE, APPDATA and LOCALAPPDATA inside -Root and
# every INFANTRY_*, AGENTHQ_* and BATTALION_* variable removed. The build must carry its own identifier (TAURI_CONFIG above), so its
# single-instance lock is not the installed BattalionOS's. Processes are found and ended by the sandbox copy's own path only, never
# by image name. No installer runs: the update helper's installer is a stand-in (cargo feature `test-update`). No port is opened.
param(
  [Parameter(Mandatory)][string]$Exe,
  [string]$Root = (Join-Path $env:TEMP 'bos-test-p0-1'),
  [string]$App = '',
  [switch]$Keep
)
$ErrorActionPreference = 'Stop'
$installed = Join-Path $env:LOCALAPPDATA 'Programs\BattalionOS\battalion-desktop.exe'
$Exe = (Resolve-Path $Exe).Path
if ($Exe -ieq $installed) { throw 'refused: that is the installed BattalionOS; build a test copy with its own identifier.' }
Get-ChildItem Env: | Where-Object { $_.Name -match '^(INFANTRY_|AGENTHQ_|BATTALION_)' } | ForEach-Object { Remove-Item "Env:$($_.Name)" }
if (Test-Path $Root) { Remove-Item $Root -Recurse -Force }
$dirs = @{}; foreach ($d in 'os', 'home', 'roaming', 'localdata', 'install', 'new', 'tmp') { $dirs[$d] = Join-Path $Root $d; New-Item -ItemType Directory -Force $dirs[$d] | Out-Null }
$os = $dirs.os
$bin = Join-Path $dirs.install 'battalion-desktop.exe'
Copy-Item $Exe $bin
$env:BATTALION_HOME = $os; $env:HOME = $dirs.home; $env:USERPROFILE = $dirs.home; $env:APPDATA = $dirs.roaming; $env:LOCALAPPDATA = $dirs.localdata; $env:TEMP = $dirs.tmp; $env:TMP = $dirs.tmp
$osLog = Join-Path $os 'logs\os.log'; $updLog = Join-Path $os 'logs\os-update.log'; $bootJson = Join-Path $os 'boot.json'
$fail = 0
function Check($name, $ok, $detail = '') { if ($ok) { Write-Host "PASS $name" } else { Write-Host "FAIL $name $detail" -ForegroundColor Red; $script:fail++ } }
function Set-Launch([hashtable]$l) { @{ launch = $l } | ConvertTo-Json -Depth 4 | Set-Content (Join-Path $os 'os.json') }
function OsPids { @(Get-CimInstance Win32_Process -Filter "Name='battalion-desktop.exe'" | Where-Object { $_.ExecutablePath -ieq $bin -and $_.CommandLine -notmatch 'bos-app-worker' } | ForEach-Object { [int]$_.ProcessId }) }
function Stop-Sandbox { foreach ($p in @(Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -ieq $bin -or $_.ExecutablePath -like (Join-Path $Root '*') })) { & taskkill.exe /PID $p.ProcessId /T /F 2>&1 | Out-Null }; Start-Sleep -Milliseconds 800 }
function Start-Os([string[]]$a = @()) { if ($a.Count) { Start-Process -FilePath $bin -ArgumentList $a -PassThru -NoNewWindow } else { Start-Process -FilePath $bin -PassThru -NoNewWindow } }
function Boot { if (Test-Path $bootJson) { try { Get-Content $bootJson -Raw | ConvertFrom-Json } catch { $null } } }
function Wait-Healthy([int]$id, [int]$sec = 60) { $t = Get-Date; while (((Get-Date) - $t).TotalSeconds -lt $sec) { $b = Boot; if ($b -and $b.pid -eq $id -and $b.healthy) { return $true }; if (-not (Get-Process -Id $id -ErrorAction SilentlyContinue)) { return $false }; Start-Sleep -Milliseconds 300 }; $false }
function LogHas([string]$file, [string]$pattern, [datetime]$since) { if (-not (Test-Path $file)) { return $false }; [bool](Select-String -Path $file -Pattern $pattern -SimpleMatch -Quiet) }
Add-Type -Namespace P0 -Name Nt -MemberDefinition @'
[DllImport("ntdll.dll")] public static extern int NtSuspendProcess(IntPtr h);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
'@
function Freeze([int]$id) { [void][P0.Nt]::NtSuspendProcess((Get-Process -Id $id).Handle) }
function WindowShown([int]$id) { $p = Get-Process -Id $id -ErrorAction SilentlyContinue; [bool]($p -and $p.MainWindowHandle -ne 0 -and [P0.Nt]::IsWindowVisible($p.MainWindowHandle)) }

try {
  Set-Launch @{ healthyAfterMs = 2000; handoffTimeoutMs = 5000; takeoverWaitMs = 10000 }

  # 1. A healthy first instance: a second start hands over and ends; the first one shows its window.
  $a = Start-Os
  Check 'first start becomes healthy (page loaded, ran on)' (Wait-Healthy $a.Id)
  $t = Get-Date; $b = Start-Os; $b.WaitForExit(15000) | Out-Null; $took = ((Get-Date) - $t).TotalSeconds
  Check "second start hands over and ends with 0 ($([math]::Round($took,1)) s)" ($b.HasExited -and $b.ExitCode -eq 0 -and $took -lt 6)
  Check 'the first instance still runs, its window shown' ((OsPids) -contains $a.Id -and (WindowShown $a.Id))
  Check 'os.log says the hand-off got its answer' (LogHas $osLog 'start: handed over in' $t)

  # 2. REPRO of the owner's symptom, the old code path (handoffTimeoutMs 0 = Tauri's single-instance plugin alone):
  #    the first instance is frozen (a stuck event loop); a new start ends with 0 and no BattalionOS comes up.
  Set-Launch @{ healthyAfterMs = 2000; handoffTimeoutMs = 0 }
  Freeze $a.Id
  $b = Start-Os; $b.WaitForExit(30000) | Out-Null; Start-Sleep 2
  $others = @(OsPids | Where-Object { $_ -ne $a.Id })
  Check 'REPRO (old path): a start beside a stuck BattalionOS ends with 0 and leaves no window' ($b.HasExited -and $b.ExitCode -eq 0 -and $others.Count -eq 0) "exit=$($b.ExitCode) others=$others"

  # 3. The fix, same frozen instance: the new start takes over (ends the stale tree by its program path) and comes up healthy.
  Set-Launch @{ healthyAfterMs = 2000; handoffTimeoutMs = 5000; takeoverWaitMs = 10000 }
  $t = Get-Date; $c = Start-Os
  Check 'a start beside a stuck BattalionOS takes over and becomes healthy' (Wait-Healthy $c.Id 90) "pids=$(OsPids)"
  Check 'the stuck instance is gone' (-not (Get-Process -Id $a.Id -ErrorAction SilentlyContinue))
  Check 'os.log names the takeover' ((LogHas $osLog 'ending the stale BattalionOS' $t) -and (LogHas $osLog 'took over from a stale BattalionOS' $t))
  Check 'its window is shown' (WindowShown $c.Id)
  Stop-Sandbox

  # 4. Startup crash guard: two starts that never get healthy, then safe mode with the app changed last held; healthy safe mode
  #    makes the next start normal again.
  $j = Join-Path $os 'journal.jsonl'
  '{"kind":"begin","tx":1,"app":"held-test-app","op":"install","detail":""}', '{"kind":"commit","tx":1}' | Add-Content $j
  Set-Launch @{ healthyAfterMs = 60000; handoffTimeoutMs = 5000 }
  foreach ($i in 1, 2) { $p = Start-Os; Start-Sleep 4; & taskkill.exe /PID $p.Id /T /F 2>&1 | Out-Null; Start-Sleep 1 }
  Set-Launch @{ healthyAfterMs = 2000; handoffTimeoutMs = 5000 }
  $p = Start-Os; Start-Sleep 3
  $bt = Boot
  Check 'third start after two failed ones is safe mode' ($bt -and $bt.safeMode -and $bt.pid -eq $p.Id) ($bt | ConvertTo-Json -Compress)
  Check 'safe mode holds the app installed last' ($bt.held -eq 'held-test-app')
  Check 'os.log says SAFE MODE and shows the recovered notice' ((LogHas $osLog 'start: SAFE MODE' (Get-Date).AddMinutes(-5)) -and (LogHas $osLog 'notice: BattalionOS did not start properly' (Get-Date).AddMinutes(-5)))
  Check 'safe mode reaches healthy' (Wait-Healthy $p.Id)
  Stop-Sandbox
  $p = Start-Os; Start-Sleep 3
  Check 'the start after a healthy safe mode is normal' (-not (Boot).safeMode)
  Stop-Sandbox

  # 5. An installed app copied in (the owner's Blog, for the "it may be the blog" report): the OS opens it and stays healthy.
  if ($App) {
    $id = Split-Path $App -Leaf
    Copy-Item $App (Join-Path $os "apps\$id") -Recurse -Force
    $p = Start-Os @('--open', $id)
    Check "the OS starts healthy with '$id' installed and opened" (Wait-Healthy $p.Id)
    Start-Sleep 8
    Check "still running 8 s later" ((OsPids) -contains $p.Id)
    Stop-Sandbox
  }

  # 6. OS update, the real helper binary: a running OS that does not end on its own is ended before the stand-in installer
  #    replaces the program; the new version starts healthy.
  Set-Launch @{ healthyAfterMs = 2000; handoffTimeoutMs = 5000 }
  function Run-Helper([int]$osPid, [string]$newExe) {
    Copy-Item $newExe (Join-Path $dirs.new 'battalion-desktop.exe') -Force
    $inst = Join-Path $Root 'installer.cmd'
    "@copy /y `"$(Join-Path $dirs.new 'battalion-desktop.exe')`" `"$bin`" >nul`r`n@exit /b %errorlevel%" | Set-Content $inst -Encoding ascii
    $helper = Join-Path $os 'staging\bos-update-helper.exe'; New-Item -ItemType Directory -Force (Split-Path $helper) | Out-Null; Copy-Item $bin $helper -Force
    Set-Content (Join-Path $Root 'x.msi') 'stand-in'
    $vars = @{ BOS_UPD_PID = "$osPid"; BOS_UPD_MSI = (Join-Path $Root 'x.msi'); BOS_UPD_EXE = $bin; BOS_UPD_READY = (Join-Path $os 'logs\ready'); BOS_UPD_LOG = $updLog; BOS_UPD_HOME = $os; BOS_UPD_FROM = '0.0.1'; BOS_UPD_TO = '0.0.2'; BOS_UPD_WAIT_MS = '3000'; BOS_UPD_HEALTH_MS = '60000'; BATTALION_OS_UPDATE_INSTALLER = $inst }
    foreach ($k in $vars.Keys) { Set-Item "Env:$k" $vars[$k] }
    $h = Start-Process -FilePath $helper -ArgumentList '--bos-os-update' -PassThru -NoNewWindow
    foreach ($k in $vars.Keys) { Remove-Item "Env:$k" }
    $h.WaitForExit(180000) | Out-Null
    $h
  }
  $a = Start-Os
  Check 'update: the old OS runs healthy' (Wait-Healthy $a.Id)
  $h = Run-Helper $a.Id $bin
  Check 'update: the helper ended' ($h.HasExited)
  Check 'update: the old OS tree was ended before the installer' (-not (Get-Process -Id $a.Id -ErrorAction SilentlyContinue) -and (LogHas $updLog 'did not end within' (Get-Date).AddMinutes(-5)))
  Check 'update: the installer exit code is logged' (LogHas $updLog 'msiexec exit 0' (Get-Date).AddMinutes(-5))
  Check 'update: the new version started healthy' (LogHas $updLog 'started healthy' (Get-Date).AddMinutes(-5))
  $now = @(OsPids)
  Check 'update: exactly one BattalionOS runs after it' ($now.Count -eq 1) "pids=$now"
  $good = Join-Path $Root 'good.exe'; Copy-Item $bin $good

  # 7. OS update to a version that does not start: rolled back, the old one started, and its next start says so.
  $a = $now[0]
  $broken = Join-Path $Root 'broken.exe'; Copy-Item (Join-Path $env:SystemRoot 'System32\whoami.exe') $broken
  $h = Run-Helper $a $broken
  Check 'rollback: the helper rolled back' (LogHas $updLog 'rolling back to 0.0.1' (Get-Date).AddMinutes(-5))
  Check 'rollback: the installed program is the old one again' ((Get-FileHash $bin).Hash -eq (Get-FileHash $good).Hash)
  $now = @(OsPids)
  Check 'rollback: the old version runs again and is healthy' ($now.Count -eq 1 -and (Wait-Healthy $now[0]))
  Check 'rollback: its start showed the rollback notice' (LogHas $osLog 'notice: The update to BattalionOS 0.0.2 did not start' (Get-Date).AddMinutes(-5))
  Check 'rollback: the notice is shown once' (-not (Test-Path (Join-Path $os 'os-update-rollback.json')))
}
finally {
  Stop-Sandbox
  Write-Host "--- os.log (last lines)"; if (Test-Path $osLog) { Get-Content $osLog -Tail 12 }
  Write-Host "--- os-update.log"; if (Test-Path $updLog) { Get-Content $updLog -Tail 12 }
  if (-not $Keep) { Remove-Item $Root -Recurse -Force -ErrorAction SilentlyContinue }
}
if ($fail) { Write-Host "$fail check(s) failed" -ForegroundColor Red; exit 1 } else { Write-Host 'all passed' }
