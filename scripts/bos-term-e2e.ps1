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
# port 0 WebView2 opened no debugging server on a new NTFS sandbox, which is why route (a) could not run on NTFS before.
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
    [switch]$Fresh
)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$repo = Split-Path $PSScriptRoot -Parent
$dev = Join-Path $PSScriptRoot 'bos-dev.ps1'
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
    # debugging server at all on a new sandbox on C: (NTFS): no listener, no DevToolsActivePort, on both starts; the same sandbox
    # with an explicit port listened at once. A port taken between the pick and the start shows as no listener: one more try.
    function Test-Cdp([int]$p) { try { [void](Invoke-RestMethod "http://127.0.0.1:$p/json/version" -TimeoutSec 2); $true } catch { $false } }
    $port = 0
    for ($start = 1; $start -le 2 -and -not $port; $start++) {
        if ($start -gt 1) { Say 'no debugging server on the first start; starting once more on another port'; [void](Dev @('-Stop')) }
        $l = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0); $l.Start(); $try = $l.LocalEndpoint.Port; $l.Stop()
        $code = Dev @('-Quiet', '-OsVersion', $OsVersion, '-TestUpdateEnv', "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=$try")
        if ($code) { Fail "the dev OS did not start; see the bos-dev-*.log files in $out" }
        for ($i = 0; $i -lt 60 -and -not $port; $i++) { if (Test-Cdp $try) { $port = $try } else { Start-Sleep -Milliseconds 500 } }
    }
    if (-not $port) { Fail 'no remote debugging server on the dev OS''s WebView2' }
    $pids = Get-Content (Join-Path $DevRoot 'pids.json') -Raw | ConvertFrom-Json
    $main = "127\.0\.0\.1:$($pids.uiPort)/(\?.*)?$"
    $osPid = (Get-CimInstance Win32_Process -Filter "ParentProcessId=$($pids.os.id) AND Name='battalion-desktop.exe'").ProcessId
    [void](Cdp @('wait', $main, 'return document.readyState === "complete" && !!document.querySelector("button")', '60000'))
    Say "OS pid $osPid, debugging on 127.0.0.1:$port"

    # 2. The Starbase CLI: its package (installed as a tool app), or a bare exe in a folder added to the BattalionOS Path.
    $toolsJson = Join-Path $DevRoot 'os\etc\tools.json'
    $haveStarbase = (Test-Path $toolsJson) -and (Get-Content $toolsJson -Raw) -match '"starbase"'
    if ($Starbase -like '*.bosapp' -and -not $haveStarbase) {
        if (Dev @('-Install', $Starbase)) { Fail "the Starbase CLI package did not install; see the bos-dev-*.log files in $out" }
    } elseif ($Starbase -notlike '*.bosapp') {
        $tools = Join-Path $DevRoot 'tools'; New-Item -ItemType Directory -Force $tools | Out-Null
        Copy-Item $Starbase (Join-Path $tools 'starbase.exe') -Force
        $folders = ConvertTo-Json @($tools) -Compress
        [void](Main "return await window.__TAURI__.core.invoke('os_path_set_folders', {folders: $folders})")
    }

    # 3. (b) Settings > Path > "Open starbase in a terminal".
    [void](Main 'const b=t=>[...document.querySelectorAll("button")].find(x=>x.textContent.trim()===t); b("Start").click(); await new Promise(r=>setTimeout(r,500)); b("Settings").click(); await new Promise(r=>setTimeout(r,800)); const o=document.querySelector("[data-path-open=starbase]"); o.scrollIntoView({block:"center"}); return !!o')
    Shot $main 'b-0-settings-path'
    [void](Main 'document.querySelector("[data-path-open=starbase]").click(); return true')
    # A bare `starbase` printed its usage up to 0.1.0 (then `starbase tui` is typed); from 0.1.1 it opens the TUI itself, on the
    # standalone picker. Either way it runs from the shell, which is back after `q`.
    $first = Cdp @('wait', 'terminal\.html', 'const t=document.querySelector(".xterm-rows")?.innerText ?? ""; return t.includes("Where are your models?") ? "tui" : (/Targets:|usage/i.test(t) && /> ?$/m.test(t.trimEnd() + " ")) ? "usage" : false', '30000')
    Check '(b) the tool runs from the shell in a BattalionOS terminal' ([bool]$first) "first screen: $first"
    Shot 'terminal\.html' 'b-0-shell'
    Check-Window 'b' 'starbase' 'cmd'
    [void](Cdp @('eval', 'terminal\.html', 'document.querySelector(".xterm-helper-textarea").focus(); return true'))
    if ($first -eq 'usage') { [void](Cdp @('type', 'terminal\.html', 'starbase tui')); [void](Cdp @('key', 'terminal\.html', 'Enter')) }
    Drive-Tui 'b' 'starbase' 'Where are your models?'
    [void](Cdp @('key', 'terminal\.html', 'q'))
    $back = Cdp @('wait', 'terminal\.html', 'return /> ?$/.test(document.querySelector(".xterm-rows").innerText.trimEnd() + " ")', '10000')
    Check '(b) q ends the TUI and the shell is back' ([bool]$back)
    Close-Terminal
    [void](Cdp @('key', $main, 'Escape'))   # Settings closes

    # 4. (a) Services > a Starbase service > "Open in Starbase CLI".
    if ($Services) {
        if (-not (Test-Path (Join-Path $DevRoot 'os\apps\services')) -and (Dev @('-Install', $Services))) { Fail "Services did not install; see the bos-dev-*.log files in $out" }
        [void](Dev @('-Run', 'services'))
        [void](Cdp @('wait', $main, 'return !!document.querySelector("iframe[src*=\"bos-app=services\"]") || !!document.querySelector("[role=dialog] input[type=password]")', '60000'))
        # The page reaches its engine once the keystore is open: the OS asks for the passphrase (create on first use, else unlock;
        # a throwaway one, this sandbox only). A page that gave up first (preview) is loaded again.
        $pp = ConvertTo-Json $Passphrase
        $fillPass = "const ins=[...document.querySelectorAll('input[type=password]')]; if(!ins.length) return 'none'; const set=(el,v)=>{Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(el,v); el.dispatchEvent(new Event('input',{bubbles:true}))}; ins.forEach(i=>set(i,$pp)); await new Promise(r=>setTimeout(r,300)); const box=ins[0].closest('[role=dialog],[role=alertdialog]') ?? ins[0].closest('form,section') ?? document; const b=[...box.querySelectorAll('button')].reverse().find(b=>/^(Create keystore|Unlock)$/.test(b.textContent.trim())); b?.click(); await new Promise(r=>setTimeout(r,3000)); return b ? b.textContent.trim() : 'no button'"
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
            # Each button is waited for (up to 10 s): right after the keystore opens, the tab and its dialog draw late.
            [void](Svc 'const until=async f=>{for(let i=0;i<50;i++){const v=f(); if(v) return v; await new Promise(r=>setTimeout(r,200))} throw new Error("not drawn")}; const btn=(root,t)=>[...root.querySelectorAll("button")].find(x=>x.textContent.trim()===t); (await until(()=>btn(document,"Add catalog…"))).click(); (await until(()=>{const d=document.querySelector("[role=dialog]"); return d && btn(d,"Choose a file…")})).click(); return true')
            & pwsh -NoProfile -File $win pick -ProcId $osPid -Title 'Add a services catalog (catalog.json)' -File $Catalog | Out-Null
            [void](Cdp @('wait', $main, 'return /Trust this signer and add|Add catalog$/m.test(document.querySelector("[role=dialog]")?.innerText ?? "")', '30000') 'bos-app=services')
            [void](Svc 'const b=[...document.querySelector("[role=dialog]").querySelectorAll("button")].find(x=>/^(Trust this signer and add|Add)$/.test(x.textContent.trim())); b.click(); await new Promise(r=>setTimeout(r,4000)); return true')
        }
        Check '(a) the catalog lists StarbaseCMS' ([bool](Svc 'return document.querySelector("main").innerText.includes("StarbaseCMS")'))
        $sbCard = 'const card=[...document.querySelectorAll("main *")].find(e=>e.textContent.trim()==="StarbaseCMS").closest("div:has(button)");'
        if (-not (Svc "$sbCard return card.innerText.includes('Installed')")) {
            [void](Svc "$sbCard [...card.querySelectorAll('button')].find(x=>x.textContent.trim()==='Install…').click(); await new Promise(r=>setTimeout(r,3000)); return true")
            Shot $main 'a-0-install-plan'
            [void](Svc '[...document.querySelector("[role=dialog]").querySelectorAll("button")].find(x=>x.textContent.trim()==="Allow and install").click(); return true')
            [void](Cdp @('wait', $main, "$sbCard return card.innerText.includes('Installed') || /failed|refused/i.test(card.innerText)", "$($WaitSec * 1000)") 'bos-app=services')
        }
        $c = @(docker ps --format '{{.Names}} {{.Status}}' | Where-Object { $_ -like "bos-$ns-starbase *" })
        Check '(a) StarbaseCMS runs in the sandbox namespace' ([bool]($c -and $c[0] -match 'healthy')) "$c"
        [void](Svc "$sbCard [...card.querySelectorAll('button')].find(x=>x.textContent.trim()==='Open').click(); await new Promise(r=>setTimeout(r,1500)); return true")
        Shot $main 'a-1-starbase-service'
        [void](Svc 'const b=[...document.querySelectorAll("button")].find(x=>x.textContent.includes("Open in Starbase CLI")); b.click(); return true')
        $title = 'Starbase CLI - services:this-pc/starbase (services)'
        [void](Cdp @('wait', 'terminal\.html', 'return (document.querySelector(".xterm-rows")?.innerText ?? "").trim().length > 0', '30000'))
        Start-Sleep -Seconds 2
        Check-Window 'a' $title 'tui --target services:this-pc/starbase'
        # BOS-TERM-3: the argv the CLI got (the env is set beside it: BOS_SERVICES_HOME, BOS_SERVICES_TARGET), and it opens straight
        # into that instance: never the standalone picker ("Where are your models").
        $cli = @(Get-CimInstance Win32_Process | Where-Object { $_.ParentProcessId -eq $osPid -and $_.CommandLine -like '*tui --target*' } | ForEach-Object CommandLine)
        $cli | Set-Content (Join-Path $out 'a-argv.txt')
        Start-Sleep -Seconds 4
        $s = Screen
        Check '(a) opens straight into the instance (no "Where are your models" picker)' (-not ($s -match 'Where are your models|This folder|Add a server')) "argv: $($cli -join ' | ')"
        Shot 'terminal\.html' 'a-0-opened'
        Drive-Tui 'a' $title 'starbase'
        $s = Screen
        Check '(a) the TUI reaches Services'' Starbase' (-not ($s -match 'Services is not running|services_not_running')) $(if ($ownerOnly) { '' } else { "(-DevRoot on $fs)" })
        # (3) open the selected model.
        [void](Cdp @('key', 'terminal\.html', 'Enter')); Start-Sleep -Seconds 2
        Shot 'terminal\.html' 'a-4-model-open'
        [void](Save-Pty 'a-model')
        Close-Terminal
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
