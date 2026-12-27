# SPDX-License-Identifier: MPL-2.0
#Requires -Version 7.3
# BOS-TERM-2: Starbase (or any TUI on the BattalionOS Path) in a BattalionOS terminal window, end to end, in a SANDBOXED dev OS.
# See docs/apps/native-process.md ("Run the terminal end to end").
#
#   pwsh scripts/bos-term-e2e.ps1 -Starbase <starbase.exe | starbase-cli-<v>-windows-x86_64.bosapp>
#        [-Services <services-<v>-windows-x86_64.bosapp> [-Catalog <services catalog.json>]] [-DevRoot <NTFS folder>]
#        [-OsTargetDir <cargo target>] [-OsVersion 0.2.18] [-Keep]
#
# (b) always: Settings > Path > "Open starbase in a terminal": the tool runs from the person's shell in a BattalionOS window; then
#     `starbase tui` is typed, the first screen must draw, Down must move the selection, a resize must redraw.
# (a) with -Services: Services installs StarbaseCMS + PostgreSQL from -Catalog (in the sandbox engine's OWN Docker namespace,
#     bos-<ns>-*), then "Open in Starbase CLI": the TUI must open on that Starbase, no "no BattalionOS home" error, keys, resize.
#     The two test containers, their volumes and networks are removed at the end (by the exact namespace prefix), unless -Keep.
# Results: <DevRoot>\results: results.json (each check PASS/FAIL), screenshots of the OS's own pages (*.png), the raw PTY output
# of each terminal (*-pty.bin, and *-pty.txt without escape codes), the OS window list (windows.txt).
#
# Safety: the dev OS is scripts/bos-dev.ps1's (own identity, HOME/USERPROFILE/APPDATA/LOCALAPPDATA/BATTALION_HOME in -DevRoot,
# INFANTRY_*/AGENTHQ_*/BATTALION_* removed). It is driven through its OWN pages only: WebView2 remote debugging on a port the
# browser picks itself (loopback), SetWindowPos without activation on its own windows, UI Automation patterns on its own file
# dialog. No mouse, no keys to the desktop, no other browser, never the owner's BattalionOS or ports 18990/18994. -DevRoot must be
# on NTFS: the Starbase CLI accepts Services' client.json only when it is owner-only, which a FAT/exFAT drive cannot express.
#
# NOTE: the dev OS's own windows take the keyboard focus when they open (a terminal window, the Services window, its file
# dialog): run this when nobody is typing at this PC. The debugging port is an explicit free loopback port (BOS-TERM-3): with
# port 0, WebView2 opened no debugging server on a new NTFS sandbox (the cause of BOS-TERM-2's 'no port on NTFS').
param(
    [Parameter(Mandatory)][string]$Starbase,
    [string]$Services = '',
    [string]$Catalog = (Join-Path $env:USERPROFILE 'BattalionOS Files\Dev\local-repo\test-catalog\local\catalog.json'),
    [string]$DevRoot = (Join-Path $env:TEMP 'bos-term-e2e'),
    [string]$OsTargetDir = '',
    [string]$OsVersion = '0.2.18',
    [string]$Passphrase = '',
    [int]$WaitSec = 300,
    [switch]$Keep,
    [switch]$Fresh,
    # Another checkout's scripts/bos-dev.ps1: the dev OS is that checkout's (an older release, e.g. v0.2.18 for the console
    # fallback). Its bos-dev may lack -OsVersion: give -OsVersion '' then.
    [string]$BosDev = '',
    [switch]$SkipPath,          # no route (b) (an OS with no terminal has no Settings > Path terminal)
    [switch]$ConsoleFallback    # route (a) on an OS without bos.terminal: Services opens the CLI in a console window of its own
)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$repo = Split-Path $PSScriptRoot -Parent
$dev = if ($BosDev) { (Resolve-Path $BosDev).Path } else { Join-Path $PSScriptRoot 'bos-dev.ps1' }
$cdp = Join-Path $PSScriptRoot 'bos-term-e2e\cdp.mjs'
$win = Join-Path $PSScriptRoot 'bos-term-e2e\win.ps1'
$out = Join-Path $DevRoot 'results'
function Fail([string]$why) { Write-Host "bos-term-e2e: $why" -ForegroundColor Red; exit 1 }
function Say([string]$m) { Write-Host "bos-term-e2e: $m" }

$Starbase = (Resolve-Path $Starbase).Path
if ($Services) { $Services = (Resolve-Path $Services).Path; $Catalog = (Resolve-Path $Catalog).Path }
New-Item -ItemType Directory -Force $DevRoot, $out | Out-Null
$fs = (Get-Volume -FilePath $DevRoot -ErrorAction SilentlyContinue).FileSystemType
$ownerOnly = -not ($fs -and $fs -ne 'NTFS' -and $fs -ne 'ReFS')
if ($Services -and -not $ownerOnly) { Write-Warning "-DevRoot $DevRoot is on ${fs}: Services' client.json cannot be owner-only there, so the Starbase CLI will not reach Services (route (a) fails its 'reaches' check)" }
if (-not $Passphrase) { $Passphrase = 'sandbox-' + [Guid]::NewGuid().ToString('N').Substring(0, 12) }

$res = [ordered]@{ started = (Get-Date).ToString('o'); starbase = $Starbase; services = $Services; checks = [ordered]@{} }
$failed = 0
function Check([string]$name, [bool]$ok, [string]$detail = '') {
    $res.checks[$name] = [ordered]@{ result = $(if ($ok) { 'PASS' } else { 'FAIL' }); detail = $detail }
    if ($ok) { Write-Host "PASS $name $detail" -ForegroundColor Green } else { Write-Host "FAIL $name $detail" -ForegroundColor Red; $script:failed++ }
}
function Save { $res | ConvertTo-Json -Depth 6 | Set-Content (Join-Path $out 'results.json') -Encoding utf8NoBOM }
# bos-dev.ps1 with its output on pipes this script reads into bos-dev-<n>.log (one log per call). It waits for bos-dev itself, not
# for the end of its output: the dev OS and dev server it leaves running keep those pipes open. 
$script:devRun = 0
function Dev([string[]]$a) {
    $script:devRun++
    $log = Join-Path $out ("bos-dev-{0:d2}{1}.log" -f $script:devRun, $a[0])
    $common = @('-DevRoot', $DevRoot) + $(if ($OsTargetDir) { @('-OsTargetDir', $OsTargetDir) } else { @() })
    $psi = [Diagnostics.ProcessStartInfo]::new((Get-Process -Id $PID).Path)
    foreach ($x in @('-NoProfile', '-File', $dev) + $a + $common) { $psi.ArgumentList.Add($x) }
    $psi.UseShellExecute = $false; $psi.CreateNoWindow = $false   # this script's own console (no new window when it has one)
    $psi.RedirectStandardOutput = $true; $psi.RedirectStandardError = $true
    $p = [Diagnostics.Process]::Start($psi)
    # bos-dev shares this script's console and stdin (a terminal): started without a console, or with stdin at NUL, the dev OS's
    # WebView2 opened no remote debugging port on a new web data folder (seen every time); from a terminal it always did.
    # The pipes are copied into the logs as they fill (stdout to .log, stderr to .log.err), so bos-dev never blocks on them.
    $fo = [IO.File]::Open($log, 'Append', 'Write', 'ReadWrite'); $fe = [IO.File]::Open("$log.err", 'Append', 'Write', 'ReadWrite')
    [void]$p.StandardOutput.BaseStream.CopyToAsync($fo); [void]$p.StandardError.BaseStream.CopyToAsync($fe)
    while (-not $p.HasExited) { Start-Sleep -Milliseconds 300 }
    Start-Sleep -Milliseconds 500
    $fo.Flush(); $fe.Flush()
    $p.ExitCode
}
# A CDP call: eval/wait answers parsed JSON. FRAME: run inside the app frame whose url matches.
function Cdp([string[]]$a, [string]$frame = '') {
    $env:FRAME = $frame
    try { $o = & node $cdp $script:port @a 2>&1 } finally { Remove-Item Env:FRAME -ErrorAction SilentlyContinue }
    if ($LASTEXITCODE) { throw "cdp $($a[0]) $($a[1]): $($o -join ' ')" }
    $last = "$($o | Select-Object -Last 1)"
    if ($a[0] -in 'eval', 'wait') { $last | ConvertFrom-Json } else { $last }
}
$main = ''     # the desktop page (its url), set once the OS runs
function Main([string]$js) { Cdp @('eval', $main, $js) }
function Svc([string]$js) { Cdp @('eval', $main, $js) 'bos-app=services' }
function Shot([string]$match, [string]$name) { [void](Cdp @('shot', $match, (Join-Path $out "$name.png"))) }
$screen = 'return document.querySelector(".xterm-rows")?.innerText ?? ""'
function Screen { Cdp @('eval', 'terminal\.html', $screen) }
function Windows { & pwsh -NoProfile -File $win list -ProcId $script:osPid }
# Every visible top-level window (handle, class, size, title, program) and a PrintWindow capture of one (PW_RENDERFULLCONTENT,
# so a DirectX window such as Windows Terminal draws too). Used for the console fallback, whose window is not the OS's.
Add-Type -AssemblyName System.Drawing
if (-not ('E2eWin' -as [type])) {
    Add-Type @'
using System; using System.Runtime.InteropServices; using System.Text;
public static class E2eWin {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint p);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint f);
}
'@
}
function Top-Windows {
    $list = [Collections.Generic.List[object]]::new()
    [void][E2eWin]::EnumWindows({ param($h, $l)
        if ([E2eWin]::IsWindowVisible($h)) {
            $t = [Text.StringBuilder]::new(256); $c = [Text.StringBuilder]::new(256); $r = [E2eWin+RECT]::new(); $wp = [uint32]0
            [void][E2eWin]::GetWindowText($h, $t, 256); [void][E2eWin]::GetClassName($h, $c, 256); [void][E2eWin]::GetWindowRect($h, [ref]$r)
            [void][E2eWin]::GetWindowThreadProcessId($h, [ref]$wp)
            $list.Add([pscustomobject]@{ Handle = [int64]$h; Class = "$c"; Title = "$t"; Width = $r.R - $r.L; Height = $r.B - $r.T; Exe = (Get-Process -Id $wp -ErrorAction SilentlyContinue).ProcessName })
        }
        $true }, [IntPtr]::Zero)
    $list
}
function Shot-Window([int64]$handle, [string]$name) {
    $r = [E2eWin+RECT]::new(); [void][E2eWin]::GetWindowRect([IntPtr]$handle, [ref]$r)
    $bmp = [Drawing.Bitmap]::new([Math]::Max(1, $r.R - $r.L), [Math]::Max(1, $r.B - $r.T)); $g = [Drawing.Graphics]::FromImage($bmp); $dc = $g.GetHdc()
    [void][E2eWin]::PrintWindow([IntPtr]$handle, $dc, 2); $g.ReleaseHdc($dc); $g.Dispose()
    $bmp.Save((Join-Path $out "$name.png"), [Drawing.Imaging.ImageFormat]::Png); $bmp.Dispose()
}

# The PTY output of the open terminal window (its own session's backlog), raw and without escape codes.
function Save-Pty([string]$name) {
    $b64 = Cdp @('eval', 'terminal\.html', 'return (await window.__TAURI__.core.invoke("os_term_attach")).backlog')
    $bytes = [Convert]::FromBase64String($b64)
    [IO.File]::WriteAllBytes((Join-Path $out "$name-pty.bin"), $bytes)
    $text = [Text.Encoding]::UTF8.GetString($bytes) -replace "`e\[[0-9;?]*[ -/]*[@-~]", '' -replace "`e\][^`a]*`a", ''
    Set-Content (Join-Path $out "$name-pty.txt") $text -Encoding utf8NoBOM
    $bytes.Length
}
# The selected line of a Starbase list (its `›` marker).
function Selected { ((Screen) -split "`n" | Where-Object { $_ -match '›' } | Select-Object -First 1) -replace '^[\s│]+|[\s│]+$', '' }
function Size { Cdp @('eval', 'terminal\.html', 'const r=document.querySelector(".xterm-rows"); return r.children.length + "x" + Math.max(...r.innerText.split("\n").map(l=>l.length))') }

# The TUI on screen: Down moves the selection, a resize redraws it. $title: the terminal window's title.
function Drive-Tui([string]$tag, [string]$title, [string]$want) {
    $up = Cdp @('wait', 'terminal\.html', "return document.querySelector('.xterm-rows')?.innerText.includes('$want')", '30000')
    Check "($tag) the Starbase TUI draws its first screen" ([bool]$up) "'$want' on screen"
    $s = Screen
    Check "($tag) no 'no BattalionOS home' error" (-not ($s -match 'no BattalionOS home'))
    Shot 'terminal\.html' "$tag-1-first-screen"
    [void](Cdp @('eval', 'terminal\.html', 'document.querySelector(".xterm-helper-textarea").focus(); return true'))
    $before = Selected
    [void](Cdp @('key', 'terminal\.html', 'Down', '2')); Start-Sleep -Milliseconds 800
    $after = Selected
    Check "($tag) arrow keys move the selection" ($before -and $after -and $before -ne $after) "'$before' -> '$after'"
    Shot 'terminal\.html' "$tag-2-after-down"
    $was = Size
    & pwsh -NoProfile -File $win resize -ProcId $script:osPid -Title $title -Width 1300 -Height 820 | Out-Null
    Start-Sleep -Seconds 2
    $now = Size; $s = Screen
    Check "($tag) a resize redraws" ($now -ne $was -and $s.Contains($want)) "$was -> $now cells"
    Shot 'terminal\.html' "$tag-3-after-resize"
    $n = Save-Pty $tag
    Say "($tag) PTY output: $n bytes in $out\$tag-pty.bin"
}
function Close-Terminal { try { [void](Cdp @('eval', 'terminal\.html', 'window.__TAURI__.window.getCurrentWindow().close(); return true')) } catch {}; Start-Sleep -Seconds 1 }
# The window is the OS's own (a Tauri window of the OS process), never a console; the program runs on the OS's pseudo terminal.
function Check-Window([string]$tag, [string]$title, [string]$exeLike) {
    $w = @(Windows)
    $w | Set-Content (Join-Path $out "$tag-windows.txt")
    $mine = $w | Where-Object { ($_ -split "`t")[3] -eq $title }
    Check "($tag) a BattalionOS window opens" ([bool]($mine -and ($mine -split "`t")[1] -eq 'Tauri Window')) "$(($mine -split "`t")[1..3] -join ' ')"
    $prog = @(Get-CimInstance Win32_Process | Where-Object { $_.ParentProcessId -eq $script:osPid -and $_.CommandLine -like "*$exeLike*" })
    $consoles = @(foreach ($p in $prog) { Get-Process -Id $p.ProcessId -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne 0 } })
    $con = @(Get-CimInstance Win32_Process -Filter "Name='conhost.exe' OR Name='OpenConsole.exe' OR Name='WindowsTerminal.exe'" | Where-Object { $prog.ProcessId -contains $_.ParentProcessId } | ForEach-Object { Get-Process -Id $_.ProcessId -ErrorAction SilentlyContinue } | Where-Object { $_.MainWindowHandle -ne 0 })
    Check "($tag) not a Windows console" ($prog.Count -ge 1 -and $consoles.Count -eq 0 -and $con.Count -eq 0) "program pid(s) $($prog.ProcessId -join ','), a child of the OS; no console window"
}

$ns = $null
try {
    # 1. The sandboxed dev OS, remote debugging on a port of the browser's own choosing.
    Say "starting the sandboxed dev OS in $DevRoot (OS $OsVersion)..."
    # -Fresh: an empty sandbox (stop one left by -Keep, then empty the folder). Otherwise the sandbox of an earlier run is reused.
    if (Test-Path (Join-Path $DevRoot 'pids.json')) { [void](Dev @('-Stop')) }
    if ($Fresh) {
    $other = @(Get-ChildItem $DevRoot -Force | Where-Object { $_.Name -notin 'results', 'os', 'home', 'roaming', 'local', 'logs', 'run', 'tools', 'pids.json' })
    if ($other) { Fail "-DevRoot $DevRoot holds other files ($($other[0].Name), ...): give an empty folder or one this script made" }
    Get-ChildItem $DevRoot -Force | Where-Object { $_.Name -ne 'results' } | Remove-Item -Recurse -Force
    }
    Get-ChildItem $out -Force | Where-Object { $_.Name -notlike 'bos-dev-*' } | Remove-Item -Recurse -Force
    # BOS-TERM-3: an EXPLICIT free loopback port. With `--remote-debugging-port=0` (the browser picks) WebView2 started no
    # debugging server at all on a new sandbox on C: (NTFS): the flag was on its command line, but no listener and no
    # DevToolsActivePort, on both starts; the same sandbox with an explicit port listened at once. A port taken between the
    # pick and the start shows as no listener: one more start on another port.
    function Test-Cdp([int]$p) { try { [void](Invoke-RestMethod "http://127.0.0.1:$p/json/version" -TimeoutSec 2); $true } catch { $false } }
    $port = 0
    for ($start = 1; $start -le 2 -and -not $port; $start++) {
        if ($start -gt 1) { Say 'no debugging server on the first start; starting once more on another port'; [void](Dev @('-Stop')) }
        $l = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0); $l.Start(); $try = $l.LocalEndpoint.Port; $l.Stop()
        $code = Dev (@('-Quiet') + $(if ($OsVersion) { @('-OsVersion', $OsVersion) } else { @() }) + @('-TestUpdateEnv', "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=$try"))
        if ($code) { Fail "the dev OS did not start; see the bos-dev-*.log files in $out" }
        for ($i = 0; $i -lt 60 -and -not $port; $i++) { if (Test-Cdp $try) { $port = $try } else { Start-Sleep -Milliseconds 500 } }
    }
    if (-not $port) { Fail 'no remote debugging server on the dev OS''s WebView2' }
    $pids = Get-Content (Join-Path $DevRoot 'pids.json') -Raw | ConvertFrom-Json
    $main = "127\.0\.0\.1:$($pids.uiPort)/(\?.*)?$"
    $osPid = (Get-CimInstance Win32_Process -Filter "ParentProcessId=$($pids.os.id) AND Name='battalion-desktop.exe'").ProcessId
    [void](Cdp @('wait', $main, 'return document.readyState === "complete" && !!document.querySelector("button")', '60000'))
    Say "OS pid $osPid, debugging on 127.0.0.1:$port"

    # A package of another version than the one installed (from its file name, <id>-<version>-<platform>.bosapp) is an update.
    function Update-App([string]$id, [string]$pkg) {
        $cur = Join-Path $DevRoot "os\apps\$id\current.json"
        if ((Test-Path $cur) -and ($pkg -match '-(\d+\.\d+\.\d+)-[^\\/]*\.bosapp$') -and ((Get-Content $cur -Raw | ConvertFrom-Json).version -ne $Matches[1])) {
            $v = $Matches[1]
            if (Dev @('-Update', $pkg)) { Fail "$id did not update to $v; see the bos-dev-*.log files in $out" }
        }
    }
    # 2. The Starbase CLI: its package (installed as a tool app), or a bare exe in a folder added to the BattalionOS Path.
    $toolsJson = Join-Path $DevRoot 'os\etc\tools.json'
    $haveStarbase = (Test-Path $toolsJson) -and (Get-Content $toolsJson -Raw) -match '"starbase"'
    if ($Starbase -like '*.bosapp' -and -not $haveStarbase) {
        if (Dev @('-Install', $Starbase)) { Fail "the Starbase CLI package did not install; see the bos-dev-*.log files in $out" }
    } elseif ($Starbase -like '*.bosapp') {
        # A tools-only app cannot be updated in place: the OS's update tries to start the new version and fails with "the app has
        # no process part for this platform" (BOS-TERM-2 finding). Another version is removed and installed again.
        $sbCur = Join-Path $DevRoot 'os\apps\starbase-cli\current.json'
        if ((Test-Path $sbCur) -and ($Starbase -match '-(\d+\.\d+\.\d+)-[^\\/]*\.bosapp$') -and ((Get-Content $sbCur -Raw | ConvertFrom-Json).version -ne $Matches[1])) {
            if ((Dev @('-Uninstall', 'starbase-cli')) -or (Dev @('-Install', $Starbase))) { Fail "the Starbase CLI package did not reinstall; see the bos-dev-*.log files in $out" }
        }
    } elseif ($Starbase -notlike '*.bosapp') {
        $tools = Join-Path $DevRoot 'tools'; New-Item -ItemType Directory -Force $tools | Out-Null
        Copy-Item $Starbase (Join-Path $tools 'starbase.exe') -Force
        $folders = ConvertTo-Json @($tools) -Compress
        [void](Main "return await window.__TAURI__.core.invoke('os_path_set_folders', {folders: $folders})")
    }

    # 3. (b) Settings > Path > "Open starbase in a terminal".
    if (-not $SkipPath) {
    [void](Main 'const b=t=>[...document.querySelectorAll("button")].find(x=>x.textContent.trim()===t); b("Start").click(); await new Promise(r=>setTimeout(r,500)); b("Settings").click(); await new Promise(r=>setTimeout(r,800)); const o=document.querySelector("[data-path-open=starbase]"); o.scrollIntoView({block:"center"}); return !!o')
    Shot $main 'b-0-settings-path'
    [void](Main 'document.querySelector("[data-path-open=starbase]").click(); return true')
    # BOS-TERM-3: a bare `starbase` printed its usage up to 0.1.0 (then `starbase tui` is typed); from 0.1.1 it opens the TUI
    # itself, on the standalone picker. Either way it runs from the shell, which is back after `q`.
    $first = Cdp @('wait', 'terminal\.html', 'const t=document.querySelector(".xterm-rows")?.innerText ?? ""; return t.includes("Where are your models?") ? "tui" : (/Targets:|usage/i.test(t) && /> ?$/m.test(t.trimEnd() + " ")) ? "usage" : false', '30000')
    Check '(b) the tool runs from the shell in a BattalionOS terminal' ([bool]$first) "first screen: $first"
    Shot 'terminal\.html' 'b-0-shell'
    Check-Window 'b' 'starbase' 'cmd'
    [void](Cdp @('eval', 'terminal\.html', 'document.querySelector(".xterm-helper-textarea").focus(); return true'))
    if ($first -eq 'usage') { [void](Cdp @('type', 'terminal\.html', 'starbase tui')); [void](Cdp @('key', 'terminal\.html', 'Enter')) }
    # The TUI may open the shell's folder as a project (an Enter that reached its picker): Escape goes back to the picker.
    [void](Cdp @('wait', 'terminal\.html', 'return (document.querySelector(".xterm-rows")?.innerText ?? "").includes("q quit")', '30000'))
    if (-not (Screen).Contains('Where are your models?')) { [void](Cdp @('key', 'terminal\.html', 'Escape')); Start-Sleep -Milliseconds 800 }
    Drive-Tui 'b' 'starbase' 'Where are your models?'
    [void](Cdp @('key', 'terminal\.html', 'q'))
    $back = Cdp @('wait', 'terminal\.html', 'return /> ?$/.test(document.querySelector(".xterm-rows").innerText.trimEnd() + " ")', '10000')
    Check '(b) q ends the TUI and the shell is back' ([bool]$back)
    Close-Terminal
    [void](Cdp @('key', $main, 'Escape'))   # Settings closes
    }

    # 4. (a) Services > a Starbase service > "Open in Starbase CLI".
    if ($Services) {
        if (-not (Test-Path (Join-Path $DevRoot 'os\apps\services')) -and (Dev @('-Install', $Services))) { Fail "Services did not install; see the bos-dev-*.log files in $out" }
        Update-App 'services' $Services
        [void](Dev @('-Run', 'services'))
        [void](Cdp @('wait', $main, 'return !!document.querySelector("iframe[src*=\"bos-app=services\"]") || !!document.querySelector("[role=dialog] input[type=password]")', '60000'))
        # The page reaches its engine once the keystore is open: the OS asks for the passphrase (create on first use, else unlock;
        # a throwaway one, this sandbox only). A page that gave up first (preview) is loaded again.
        $pp = ConvertTo-Json $Passphrase
        $fillPass = "const ins=[...document.querySelectorAll('input[type=password]')]; if(!ins.length) return 'none'; const set=(el,v)=>{Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(el,v); el.dispatchEvent(new Event('input',{bubbles:true}))}; ins.forEach(i=>set(i,$pp)); await new Promise(r=>setTimeout(r,300)); const want=b=>/^(Create keystore|Unlock)$/.test(b.textContent.trim()); let box=ins[0].parentElement; while(box && ![...box.querySelectorAll('button')].some(want)) box=box.parentElement; const b=box ? [...box.querySelectorAll('button')].filter(want).pop() : null; b?.click(); await new Promise(r=>setTimeout(r,3000)); return b ? b.textContent.trim() : 'no button'"
        Start-Sleep -Seconds 3; [void](Main $fillPass)
        $real = $false
        for ($i = 0; $i -lt 6 -and -not $real; $i++) {
            $t = Cdp @('wait', $main, 'return document.body.innerText.includes("This PC") ? document.body.innerText.slice(0, 2000) : ""', '30000') 'bos-app=services'
            $real = -not $t.Contains('Preview: sample data')
            if (-not $real) { [void](Main $fillPass) }
            if (-not $real) { [void](Svc 'setTimeout(()=>location.reload(),50); return true'); Start-Sleep -Seconds 8 }
        }
        Check '(a) Services reaches its engine' $real
        $ns = (Get-Content (Join-Path $DevRoot 'os\data\services\services\local\manager.json') -Raw | ConvertFrom-Json).namespace
        if (-not $ns) { Fail 'the sandbox Services engine has no Docker namespace: refusing to install (its names would be the owner''s)' }
        # The catalog: Catalog tab; Add catalog... > Choose a file... (its own dialog, filled by UI Automation) > trust > add.
        [void](Svc 'const t=[...document.querySelectorAll("[role=tab]")].find(x=>x.textContent.trim().startsWith("Catalog")); t.dispatchEvent(new MouseEvent("mousedown",{bubbles:true})); t.click(); await new Promise(r=>setTimeout(r,800)); return true')
        $listed = Svc 'return document.querySelector("main").innerText.includes("StarbaseCMS")'
        if (-not $listed) {
            # What "Add catalog... > Choose a file... > Trust this signer and add" saves, written directly: the native file dialog
            # could not be filled reliably by UI Automation. The engine's own files under its data folder: trust/catalog-keys.json
            # (the catalog's signer) and os.json services.sources (the file: url). The engine reads both on every catalog load.
            $svcHome = Join-Path $DevRoot 'os\data\services'
            $cat = Get-Content $Catalog -Raw | ConvertFrom-Json
            $trustPath = Join-Path $svcHome 'trust\catalog-keys.json'
            New-Item -ItemType Directory -Force (Split-Path $trustPath) | Out-Null
            $trust = if (Test-Path $trustPath) { Get-Content $trustPath -Raw | ConvertFrom-Json } else { [pscustomobject]@{ schema = 1; keys = @() } }
            if (-not ($trust.keys | Where-Object { $_.publicKey -eq $cat.signer.publicKey })) { $trust.keys = @($trust.keys) + [pscustomobject]@{ label = $cat.signer.name; publicKey = $cat.signer.publicKey } }
            [IO.File]::WriteAllText($trustPath, ($trust | ConvertTo-Json -Depth 5))
            $osJson = Join-Path $svcHome 'os.json'
            $os = if (Test-Path $osJson) { Get-Content $osJson -Raw | ConvertFrom-Json } else { [pscustomobject]@{} }
            if (-not $os.services) { $os | Add-Member -NotePropertyName services -NotePropertyValue ([pscustomobject]@{}) -Force }
            $url = ([Uri]$Catalog).AbsoluteUri
            $os.services | Add-Member -NotePropertyName sources -NotePropertyValue @(@($os.services.sources | Where-Object { $_ -and $_ -ne $url }) + $url) -Force
            [IO.File]::WriteAllText($osJson, ($os | ConvertTo-Json -Depth 8))
            [void](Svc 'setTimeout(()=>location.reload(),50); return true'); Start-Sleep -Seconds 8
            [void](Cdp @('wait', $main, 'return document.body.innerText.includes("This PC")', '60000') 'bos-app=services')
            [void](Svc 'const t=[...document.querySelectorAll("[role=tab]")].find(x=>x.textContent.trim().startsWith("Catalog")); t.dispatchEvent(new MouseEvent("mousedown",{bubbles:true})); t.click(); await new Promise(r=>setTimeout(r,1500)); return true')
        }
        Check '(a) the catalog lists StarbaseCMS' ([bool](Svc 'return document.querySelector("main").innerText.includes("StarbaseCMS")'))
        $sbCard = 'const card=[...document.querySelectorAll("main *")].find(e=>e.textContent.trim()==="StarbaseCMS").closest("div:has(button)");'
        if (-not (Svc "$sbCard return card.innerText.includes('Installed')")) {
            [void](Svc "$sbCard [...card.querySelectorAll('button')].find(x=>x.textContent.trim()==='Install…').click(); await new Promise(r=>setTimeout(r,3000)); return true")
            Shot $main 'a-0-install-plan'
            [void](Svc '[...document.querySelector("[role=dialog]").querySelectorAll("button")].find(x=>x.textContent.trim()==="Allow and install").click(); return true')
            [void](Cdp @('wait', $main, "$sbCard return card.innerText.includes('Installed') || /failed|refused/i.test(card.innerText)", "$($WaitSec * 1000)") 'bos-app=services')
        }
        # The card says Installed when the install is accepted; the container is healthy some seconds later (its health start period).
        $until = (Get-Date).AddSeconds($WaitSec)
        do {
            $c = @(docker ps --format '{{.Names}} {{.Status}}' | Where-Object { $_ -like "bos-$ns-starbase *" })
            if ($c -and $c[0] -match '\(healthy\)') { break }
            Start-Sleep -Seconds 3
        } while ((Get-Date) -lt $until)
        Check '(a) StarbaseCMS runs in the sandbox namespace' ([bool]($c -and $c[0] -match 'healthy')) "$c"
        [void](Svc "$sbCard [...card.querySelectorAll('button')].find(x=>x.textContent.trim()==='Open').click(); await new Promise(r=>setTimeout(r,1500)); return true")
        Shot $main 'a-1-starbase-service'
        $before = @(Top-Windows | ForEach-Object { $_.Handle })
        [void](Svc 'const b=[...document.querySelectorAll("button")].find(x=>x.textContent.includes("Open in Starbase CLI")); b.click(); return true')
        if ($ConsoleFallback) {
            # No bos.terminal: Services starts `starbase tui --target ...` in a console window of its own (CREATE_NEW_CONSOLE, so a
            # classic console or the PC's default terminal app), with BOS_SERVICES_HOME set to its channel folder.
            $sb = $null
            for ($i = 0; $i -lt 60 -and -not $sb; $i++) {
                $sb = Get-CimInstance Win32_Process -Filter "Name='starbase.exe'" | Where-Object { $_.CommandLine -like '*tui --target services:this-pc/starbase*' } | Select-Object -First 1
                if (-not $sb) { Start-Sleep -Milliseconds 500 }
            }
            Check '(a) 0.2.18: Services starts the Starbase CLI (no bos.terminal)' ([bool]$sb) $(if ($sb) { "pid $($sb.ProcessId): $($sb.ExecutablePath)" } else { 'no starbase.exe with tui --target in 30 s' })
            Start-Sleep -Seconds 5
            $new = @(Top-Windows | Where-Object { $before -notcontains $_.Handle -and $_.Class -ne 'Tauri Window' -and $_.Width -gt 200 })
            $new | ForEach-Object { "$($_.Handle)`t$($_.Class)`t$($_.Width)x$($_.Height)`t$($_.Title)`t$($_.Exe)" } | Set-Content (Join-Path $out 'a-console-windows.txt')
            $cw = $new | Where-Object { $_.Class -in 'ConsoleWindowClass', 'CASCADIA_HOSTING_WINDOW_CLASS' } | Select-Object -First 1
            Check '(a) 0.2.18: it opens in a Windows console window' ([bool]$cw) $(if ($cw) { "$($cw.Class) '$($cw.Title)'" } else { "new windows: $(($new | ForEach-Object { $_.Class }) -join ', ')" })
            if ($cw) { Shot-Window $cw.Handle 'a-console-1-first-screen' }
        } else {
        $title = 'Starbase CLI - services:this-pc/starbase (services)'
        [void](Cdp @('wait', 'terminal\.html', 'return (document.querySelector(".xterm-rows")?.innerText ?? "").trim().length > 0', '30000'))
        Start-Sleep -Seconds 2
        Check-Window 'a' $title 'tui --target services:this-pc/starbase'
        # BOS-TERM-3: the argv the CLI got (Services sets BOS_SERVICES_HOME and BOS_SERVICES_TARGET beside it).
        @(Get-CimInstance Win32_Process | Where-Object { $_.ParentProcessId -eq $osPid -and $_.CommandLine -like '*tui --target*' } | ForEach-Object CommandLine) | Set-Content (Join-Path $out 'a-argv.txt')
        Drive-Tui 'a' $title 'starbase'
        $s = Screen
        Check '(a) the TUI reaches Services'' Starbase (its collections, not the picker)' ($s.Contains('Collections') -and -not $s.Contains('Where are your models?')) $(if ($ownerOnly) { '' } else { "(-DevRoot on $fs)" })
        Close-Terminal
        if (-not $ownerOnly) {
            # (a2) The connection itself, from a sandbox on a drive with no ACLs: the same client.json (Services' live url and key)
            # copied to an owner-only folder on NTFS, and the TUI on that target in a BattalionOS terminal window (Settings > Path).
            $cj = Join-Path $env:TEMP 'bos-term-e2e-client'
            New-Item -ItemType Directory -Force $cj | Out-Null
            Copy-Item (Join-Path $DevRoot 'os\data\services\client.json') (Join-Path $cj 'client.json') -Force
            & icacls.exe $cj /inheritance:r /grant:r "$($env:USERNAME):(OI)(CI)F" | Out-Null
            & icacls.exe (Join-Path $cj 'client.json') /inheritance:r /grant:r "$($env:USERNAME):F" | Out-Null
            [void](Main 'const b=t=>[...document.querySelectorAll("button")].find(x=>x.textContent.trim()===t); b("Start").click(); await new Promise(r=>setTimeout(r,500)); b("Settings").click(); await new Promise(r=>setTimeout(r,800)); document.querySelector("[data-path-open=starbase]").click(); return true')
            [void](Cdp @('wait', 'terminal\.html', 'return /> ?$/m.test((document.querySelector(".xterm-rows")?.innerText ?? "").trimEnd() + " ")', '30000'))
            [void](Cdp @('eval', 'terminal\.html', 'document.querySelector(".xterm-helper-textarea").focus(); return true'))
            [void](Cdp @('type', 'terminal\.html', "set BOS_SERVICES_HOME=$cj&& starbase tui --target services:this-pc/starbase"))
            [void](Cdp @('key', 'terminal\.html', 'Enter'))
            Start-Sleep -Seconds 6
            $s = Screen
            Shot 'terminal\.html' 'a2-1-connected'
            Check '(a2) the TUI reaches Services'' Starbase (its collections; owner-only client.json on NTFS)' ($s.Contains('Collections') -and -not $s.Contains('Where are your models?')) (($s -split "`n" | Where-Object { $_.Trim() } | Select-Object -First 3) -join ' / ')
            [void](Cdp @('key', 'terminal\.html', 'Down')); Start-Sleep -Milliseconds 800
            Shot 'terminal\.html' 'a2-2-after-down'
            [void](Save-Pty 'a2')
            Close-Terminal
            [void](Cdp @('key', $main, 'Escape'))
            Remove-Item -Recurse -Force $cj
        }
        }
    }
}
catch {
    Check 'the run finished' $false "$_"
}
finally {
    $res.ended = (Get-Date).ToString('o'); Save
    if (-not $Keep) {
        [void](Dev @('-Stop'))
        if ($ns) {
            # Only the sandbox engine's own objects: the exact bos-<ns>- prefix.
            docker ps -a --format '{{.Names}}' | Where-Object { $_ -like "bos-$ns-*" } | ForEach-Object { docker rm -f $_ | Out-Null }
            docker volume ls --format '{{.Name}}' | Where-Object { $_ -like "bos-$ns-*" } | ForEach-Object { docker volume rm $_ | Out-Null }
            docker network ls --format '{{.Name}}' | Where-Object { $_ -like "bos-$ns-*" } | ForEach-Object { docker network rm $_ | Out-Null }
        }
    }
}
Say "results: $out (results.json, screenshots, PTY output)"
if ($failed) { Write-Host "$failed check(s) failed" -ForegroundColor Red; exit 1 } else { Write-Host 'all passed' }
