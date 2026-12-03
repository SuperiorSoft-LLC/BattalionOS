# SPDX-License-Identifier: MPL-2.0
# BOS-30. Runs inside Windows Sandbox only (see make-os-update-kit.ps1). Proves BattalionOS updates itself from the Armory:
#   install the OLD test build (first run installs the app from the local catalog), start the app, then
#   1. same feed: nothing offered, no mark
#   2. newer feed with a TAMPERED installer: the Armory offers it, the update is refused, the OS and the app are as they were
#   3. newer feed, good installer: confirm in words, download, signature, apps stop, install, OS starts again; the app is
#      installed with its data and runs again, the first-run marker is the same file (first run did not run again)
#   4. a still newer feed with a tampered installer: refused, the new version keeps working
# Everything is driven inside this Sandbox (UI Automation Invoke on the real buttons, and the page's own commands through the
# WebView2 debug port). Nothing touches the host: the kit is read-only, results is the only writable folder.
param([string]$SandboxDir = 'C:\BattalionOSKit', [string]$Results = 'C:\results', [int]$DebugPort = 9222)
if ($env:USERNAME -ne 'WDAGUtilityAccount') { Write-Error 'refused: this is for Windows Sandbox only'; exit 2 }
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force $Results | Out-Null
$log = "$Results\log.txt"
function Log($m) { "[{0:HH:mm:ss}] {1}" -f (Get-Date), $m | Add-Content $log }
$arrow = [string][char]0x2191
$res = [ordered]@{ steps = [ordered]@{}; pass = [ordered]@{} }
function Save() { $res | ConvertTo-Json -Depth 8 | Set-Content "$Results\results.json" -Encoding utf8 }
function Pass($name, [bool]$ok, $detail) { $res.pass[$name] = $ok; Log "CHECK $name : $(if ($ok) { 'PASS' } else { 'FAIL' }) $detail"; Save }
Add-Type -AssemblyName System.Windows.Forms, System.Drawing, UIAutomationClient, UIAutomationTypes
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class W32 {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int c);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr a, int x, int y, int cx, int cy, uint f);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindow(string c, string t);
}
'@
function Shot($name) {
    try {
        $b = [Windows.Forms.SystemInformation]::VirtualScreen
        $bmp = New-Object Drawing.Bitmap $b.Width, $b.Height
        $g = [Drawing.Graphics]::FromImage($bmp); $g.CopyFromScreen($b.Location, [Drawing.Point]::Empty, $b.Size)
        $bmp.Save("$Results\$name.png", [Drawing.Imaging.ImageFormat]::Png); $g.Dispose(); $bmp.Dispose(); Log "screenshot $name.png"
    } catch { Log "screenshot $name failed: $($_.Exception.Message)" }
}
function OsHandle { [W32]::FindWindow([NullString]::Value, 'BattalionOS') }
function WinShot($name) {
    try {
        $h = OsHandle; if ($h -eq [IntPtr]::Zero) { Log "window screenshot $name skipped: no window"; return }
        [void][W32]::ShowWindow($h, 9); [void][W32]::SetWindowPos($h, [IntPtr](-1), 0, 0, 0, 0, 0x3); [void][W32]::SetForegroundWindow($h)
        Start-Sleep -Milliseconds 700
        $r = New-Object W32+RECT; [void][W32]::GetWindowRect($h, [ref]$r)
        $w = $r.R - $r.L; $ht = $r.B - $r.T
        $bmp = New-Object Drawing.Bitmap $w, $ht
        $g = [Drawing.Graphics]::FromImage($bmp); $g.CopyFromScreen($r.L, $r.T, 0, 0, (New-Object Drawing.Size $w, $ht))
        $bmp.Save("$Results\$name.png", [Drawing.Imaging.ImageFormat]::Png); $g.Dispose(); $bmp.Dispose(); Log "window screenshot $name.png (${w}x${ht})"
    } catch { Log "window screenshot $name failed: $($_.Exception.Message)" }
}
# Run page expressions through WebView2 remote debugging; returns the values.
function Page([string[]]$exprs, [int]$ListenMs = 2500) {
    try {
        $all = @(Invoke-RestMethod "http://127.0.0.1:$DebugPort/json" -TimeoutSec 5)
        $t = $all | Where-Object { $_.type -eq 'page' -and "$($_.title) $($_.url)" -match 'BattalionOS|tauri' } | Select-Object -First 1
        if (-not $t) { return @() }
        $ws = New-Object Net.WebSockets.ClientWebSocket
        $ws.ConnectAsync([Uri]$t.webSocketDebuggerUrl, [Threading.CancellationToken]::None).Wait()
        $i = 10; foreach ($e in $exprs) {
            $j = @{ id = $i; method = 'Runtime.evaluate'; params = @{ expression = $e; returnByValue = $true; awaitPromise = $true } } | ConvertTo-Json -Depth 8 -Compress
            $b = [Text.Encoding]::UTF8.GetBytes($j)
            $ws.SendAsync((New-Object ArraySegment[byte] -ArgumentList (,$b)), 'Text', $true, [Threading.CancellationToken]::None).Wait(); $i++ }
        $out = @(); $cts = New-Object Threading.CancellationTokenSource $ListenMs; $buf = New-Object byte[] 65536
        try {
            while ($out.Count -lt $exprs.Count) {
                $sb = New-Object Text.StringBuilder
                do { $r = $ws.ReceiveAsync((New-Object ArraySegment[byte] -ArgumentList (,$buf)), $cts.Token).GetAwaiter().GetResult()
                     [void]$sb.Append([Text.Encoding]::UTF8.GetString($buf, 0, $r.Count)) } until ($r.EndOfMessage)
                $m = $sb.ToString() | ConvertFrom-Json
                if ($m.id -ge 10) { $out += $m.result.result.value; if ($m.result.exceptionDetails) { $script:pageErr = "$($m.result.exceptionDetails.exception.description) $($m.result.exceptionDetails.exception.value)"; Log "page error: $script:pageErr" } }
            }
        } catch { }
        try { $ws.Dispose() } catch { }
        return $out
    } catch { return @() }
}
function OsState { $id = @(OsPids) | Select-Object -First 1; if ($id) { $v = (Get-Process -Id $id -ErrorAction SilentlyContinue).MainModule.FileVersionInfo.ProductVersion; [pscustomobject]@{ current = (($v -split '\.' | Select-Object -First 3) -join '.'); available = $null } } }
function OsPids { @(Get-CimInstance Win32_Process -Filter "Name='battalion-desktop.exe'" | Where-Object { $_.CommandLine -notmatch 'bos-app-worker' } | ForEach-Object { $_.ProcessId }) }
function Workers { @(Get-CimInstance Win32_Process -Filter "Name='battalion-desktop.exe'" | Where-Object { $_.CommandLine -match 'bos-app-worker' } | ForEach-Object { $_.ProcessId }) }
function UiaAll { $h = OsHandle; if ($h -eq [IntPtr]::Zero) { return @() }; $root = [Windows.Automation.AutomationElement]::FromHandle($h); $root.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition) }
function UiaNames { $all = UiaAll; @(for ($i = 0; $i -lt $all.Count; $i++) { $e = $all[$i]; if ($e.Current.Name) { "$($e.Current.ControlType.ProgrammaticName -replace 'ControlType.','')|$($e.Current.Name)" } }) }
function UiaClick([string]$pattern) {
    $all = UiaAll
    for ($i = 0; $i -lt $all.Count; $i++) { $e = $all[$i]; $n = $e.Current.Name
        if ($n -match $pattern -and $e.Current.ControlType.ProgrammaticName -match 'Button|MenuItem|TabItem') {
            try { ([Windows.Automation.InvokePattern]$e.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern)).Invoke() }
            catch { try { ([Windows.Automation.SelectionItemPattern]$e.GetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern)).Select() } catch { $e.SetFocus() } }
            Log "uia click: $n"; return $true } }
    Log "uia click: nothing matches '$pattern'; elements: $((UiaNames | Select-Object -First 50) -join ' ; ')"; return $false
}
function Texts { (UiaNames | Where-Object { $_ -match '^(Text|Button|ListItem)\|' } | Select-Object -First 60) -join ' ; ' }
function OpenArmory { [void](UiaClick '^Start$'); Start-Sleep 1; [void](UiaClick '^Armory$'); Start-Sleep 4; [void](UiaClick '^Installed'); Start-Sleep 2 }
function CloseArmory { [void](UiaClick '^Close Armory$'); Start-Sleep 1 }
function Until([scriptblock]$cond, [int]$sec) { $t0 = Get-Date; while (((Get-Date) - $t0).TotalSeconds -lt $sec) { if (& $cond) { return $true }; Start-Sleep 2 }; return $false }
function Publish($dir, $msiName) {   # the feed and the installer the OS reads, at the fixed names the feed's urls carry
    Copy-Item "$dir\latest.json" "$SandboxDir\latest.json" -Force
    if ($msiName) { Copy-Item "$dir\$msiName" "$SandboxDir\$msiName" -Force; Copy-Item "$dir\$msiName.sig" "$SandboxDir\$msiName.sig" -Force }
}
function Tamper($path) { $fs = [IO.File]::Open($path, 'Append'); $fs.WriteByte(0x21); $fs.Close() }

try {
    Log "start; user=$env:USERNAME"
    & "$PSScriptRoot\start.ps1" -SandboxDir $SandboxDir -NoOpen
    $oldMsi = Get-ChildItem "$SandboxDir\old" -Filter *.msi | Select-Object -First 1
    $newMsi = Get-ChildItem "$SandboxDir\new" -Filter *.msi | Select-Object -First 1
    $oldV = (Get-Content "$SandboxDir\old\latest.json" -Raw | ConvertFrom-Json).version
    $newV = (Get-Content "$SandboxDir\new\latest.json" -Raw | ConvertFrom-Json).version
    $res.steps.versions = [ordered]@{ old = $oldV; new = $newV }
    # The feed starts as the OLD version's: nothing newer. Both settings only exist in a test build.
    Publish "$SandboxDir\old"
    $env:BATTALION_OS_UPDATE_FEED = "file:///C:/BattalionOSKit/latest.json"
    $env:BATTALION_OS_UPDATE_PUBKEY = (Get-Content "$SandboxDir\os-update.pub" -Raw).Trim()

    # 1. Install the old build, silently, per user.
    $p = Start-Process msiexec -ArgumentList "/i `"$($oldMsi.FullName)`" /qn /l*v `"$Results\msi-old.log`"" -Wait -PassThru
    $res.steps.msiOldExit = $p.ExitCode; Log "msiexec (old) exit $($p.ExitCode)"; Save
    if ($p.ExitCode -ne 0) { throw "old MSI install failed: $($p.ExitCode)" }
    $exe = Get-ChildItem "$env:LOCALAPPDATA\Programs", $env:ProgramFiles -Recurse -Filter battalion-desktop.exe -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not $exe) { throw 'battalion-desktop.exe not found after install' }
    function InstalledVersion { (Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*' -ErrorAction SilentlyContinue | Where-Object { $_.DisplayName -like 'BattalionOS*' } | Select-Object -First 1).DisplayVersion }
    $res.steps.installedBefore = InstalledVersion

    # 2. Start the OS, wait for first run to install the app, start the app, give it data.
    $osHome = "$env:LOCALAPPDATA\SuperiorSoft\BattalionOS"
    $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$DebugPort"
    $os = Start-Process $exe.FullName -PassThru
    Log "BattalionOS $oldV started pid $($os.Id)"
    $marker = "$osHome\first-run.state.json"
    if (-not (Until { Test-Path $marker } 240)) { throw 'first-run marker did not appear' }
    $markerBefore = [ordered]@{ text = (Get-Content $marker -Raw); written = (Get-Item $marker).LastWriteTimeUtc.Ticks }
    Start-Sleep 5
    Start-Process $exe.FullName -ArgumentList '--open','infantry-ai'; Start-Sleep 8
    if (-not (Until { (Workers).Count -ge 1 } 30)) { [void](UiaClick '^Retry$'); Log 'retry clicked' }
    if (-not (Until { (Workers).Count -ge 1 } 60)) { throw 'the app did not start' }
    $dataDir = "$osHome\data\infantry-ai"; New-Item -ItemType Directory -Force $dataDir | Out-Null
    Set-Content "$dataDir\bos30-sentinel.txt" 'bos30 app data survives an OS update'
    $appVerBefore = (Get-Content "$osHome\apps\infantry-ai\current.json" -Raw | ConvertFrom-Json).version
    $os0 = @(OsPids); $w0 = @(Workers)
    $res.steps.start = [ordered]@{ osPids = $os0; workers = $w0; appVersion = $appVerBefore; osVersion = (OsState).current }
    Log "running: OS $($os0 -join ',') ($((OsState).current)), app $appVerBefore workers $($w0 -join ',')"; Save

    # 3. Same feed: no update, no mark.
    OpenArmory; CloseArmory
    WinShot 'a-desktop-current'
    $names = UiaNames
    Pass 'same-version-no-mark' (-not ($names -match 'Armory.*\u2191')) ""
    OpenArmory; WinShot 'b-armory-current'
    $res.steps.armoryCurrent = Texts
    Pass 'row-up-to-date' ((Texts) -match 'BattalionOS' -and (Texts) -match 'Up to date') ''
    CloseArmory

    # 4. A newer feed with a TAMPERED installer: offered, then refused; the OS and the app are as they were.
    Publish "$SandboxDir\new" $newMsi.Name
    Tamper "$SandboxDir\$($newMsi.Name)"
    OpenArmory; CloseArmory
    WinShot 'c-desktop-mark'
    Pass 'mark-on-armory-icon' ([bool](UiaNames | Where-Object { $_ -match 'Armory' -and $_ -match $arrow })) "names: $((UiaNames | Where-Object { $_ -match 'Armory' }) -join ' ; ')"
    OpenArmory; WinShot 'd-armory-update-offered'
    $res.steps.armoryOffered = Texts
    Pass 'row-offers-update' ((Texts) -match "Update to $newV") ''
    Pass 'row-not-removable' (-not ((UiaNames | Where-Object { $_ -match 'BattalionOS' }) -match 'Remove|Open BattalionOS')) ''
    [void](UiaClick "^Update to $newV"); Start-Sleep 2; WinShot 'e-confirm'
    $res.steps.confirmText = Texts
    Pass 'confirm-in-words' ((Texts) -match 'BattalionOS restarts; every running app stops first') ''
    [void](UiaClick '^Update and restart$'); Start-Sleep 15; WinShot 'f-tampered-refused'
    $res.steps.refusedText = Texts
    $os1 = @(OsPids); $w1 = @(Workers)
    Pass 'tampered-refused' ((Texts) -match 'Update failed' -and (Texts) -match 'signature') (Texts)
    Pass 'tampered-nothing-stopped' (($os1 -join ',') -eq ($os0 -join ',') -and ($w1 -join ',') -eq ($w0 -join ',')) "os $($os1 -join ',') workers $($w1 -join ',')"
    Pass 'tampered-old-version-runs' ((OsState).current -eq $oldV -and (InstalledVersion) -eq $oldV) "running $((OsState).current), installed $(InstalledVersion)"
    Pass 'retry-offered' ((Texts) -match 'Retry') ''
    Pass 'no-installer-left' (-not (Get-ChildItem "$osHome\staging" -Filter *.msi -ErrorAction SilentlyContinue)) ''

    # 5. The good installer: the same feed, the untouched file. Retry from the same row.
    Copy-Item "$SandboxDir\new\$($newMsi.Name)" "$SandboxDir\$($newMsi.Name)" -Force
    [void](UiaClick '^Retry$'); Start-Sleep 3; WinShot 'g-downloading'
    $t0 = Get-Date
    $ok = Until { (OsPids).Count -ge 1 -and ((OsPids) -join ',') -ne ($os0 -join ',') -and (OsHandle) -ne [IntPtr]::Zero -and (OsState).current -eq $newV } 300
    $res.steps.updateSeconds = [int]((Get-Date) - $t0).TotalSeconds
    Pass 'os-updated-and-running' $ok "OS pids $((OsPids) -join ',') (was $($os0 -join ',')), version $((OsState).current), installed $(InstalledVersion)"
    Pass 'msi-version-installed' ((InstalledVersion) -eq $newV) "installed $(InstalledVersion)"
    Start-Sleep 20; WinShot 'h-after-update'
    $appVerAfter = (Get-Content "$osHome\apps\infantry-ai\current.json" -Raw | ConvertFrom-Json).version
    Pass 'app-still-installed' ($appVerAfter -eq $appVerBefore) "infantry-ai $appVerBefore -> $appVerAfter"
    Pass 'app-data-kept' (Test-Path "$dataDir\bos30-sentinel.txt") ''
    Pass 'app-running-again' ((Until { (Workers).Count -ge 1 } 60)) "workers $((Workers) -join ',')"
    $markerAfter = [ordered]@{ text = (Get-Content $marker -Raw); written = (Get-Item $marker).LastWriteTimeUtc.Ticks }
    Pass 'first-run-not-repeated' ($markerAfter.text -eq $markerBefore.text -and $markerAfter.written -eq $markerBefore.written) 'first-run.state.json is the same file'
    Pass 'resume-list-used' (-not (Test-Path "$osHome\os-update-resume.json")) ''
    $res.steps.after = [ordered]@{ osPids = @(OsPids); workers = @(Workers); installed = InstalledVersion }
    OpenArmory; WinShot 'i-armory-updated'
    Pass 'row-up-to-date-after' ((Texts) -match 'Up to date' -and (Texts) -match "version $newV") (Texts)
    CloseArmory

    # 6. A still newer feed whose installer is tampered: refused, the new version keeps working.
    $v3 = "0.1.9"
    $latest = Get-Content "$SandboxDir\new\latest.json" -Raw | ConvertFrom-Json
    $latest.version = $v3
    $latest | ConvertTo-Json -Depth 8 | Set-Content "$SandboxDir\latest.json" -Encoding utf8
    Tamper "$SandboxDir\$($newMsi.Name)"
    $os2 = @(OsPids); $w2 = @(Workers)
    OpenArmory; WinShot 'j-armory-offers-v3'
    [void](UiaClick "^Update to $v3"); Start-Sleep 2; [void](UiaClick '^Update and restart$'); Start-Sleep 15; WinShot 'k-tampered-refused-again'
    Pass 'tampered-again-refused' ((Texts) -match 'Update failed' -and (Texts) -match 'signature') (Texts)
    Pass 'new-version-keeps-working' ((OsState).current -eq $newV -and ((OsPids) -join ',') -eq ($os2 -join ',') -and ((Workers) -join ',') -eq ($w2 -join ',')) "version $((OsState).current)"
    $res.steps.result = if ($res.pass.Values -contains $false) { 'FAIL' } else { 'PASS' }
    Log "RESULT: $($res.steps.result)"; Save
} catch {
    $res.steps.error = "$($_.Exception.Message) at $($_.InvocationInfo.ScriptLineNumber)"; Log "ERROR: $($res.steps.error)"; Shot 'z-error'; try { $d = "$env:LOCALAPPDATA\SuperiorSoft\BattalionOS"; New-Item -ItemType Directory -Force "$Results\diag" | Out-Null; Get-ChildItem "$d\logs" -Recurse -File -ErrorAction SilentlyContinue | ForEach-Object { Copy-Item $_.FullName "$Results\diag\$($_.Name)" -Force }; Get-Content "$d\apps\infantry-ai\current.json" -ErrorAction SilentlyContinue | Set-Content "$Results\diag\current.json"; Get-CimInstance Win32_Process -Filter "Name='battalion-desktop.exe'" | ForEach-Object { "$($_.ProcessId) $($_.CommandLine)" } | Set-Content "$Results\diag\procs.txt" } catch { }; Save
}
Log 'done'
