# SPDX-License-Identifier: MPL-2.0
# UNIFY-7: the latest.json the OS reads to update itself, built in ONE place (release-os.ps1 dot-sources this file).
#
# The platform keys are ADDITIVE (docs/unify.md 8.4): every OS build already out there (0.2.21-dev.9 included) reads this file
# forever with the parser it shipped with. That parser (BOS-30) reads `platforms.<key>-msi`, then `platforms.<key>`, and it needs a
# string `url` AND `signature` in EVERY entry: one entry without them fails the whole feed for every old client. So:
#   - `windows-x86_64` stays exactly as before; `windows-x86_64-msi` (the Tauri updater's installer-named key) carries the same entry;
#   - other platforms (darwin-universal, linux-x86_64, android-aarch64) come only from -Platforms, each with url and signature;
#   - a Windows key can never be replaced from -Platforms, and an unknown key is refused (a typo would publish a dead key forever).
# Test: pwsh packaging/tests/latest-feed.test.ps1

# PEER-UPDATE-1: linux-x86_64-server is the server bundle (packaging/server/make-bundle.sh); linux-x86_64 is the Linux desktop.
$script:LatestFeedKeys = @('windows-x86_64', 'darwin-universal', 'linux-x86_64', 'linux-x86_64-server', 'android-aarch64')

function Test-LatestFeed($latest) {
    # What would stop an old client (the same rule as battalion_host::osupdate::feed_compat_problems). Empty = safe to publish.
    $out = @()
    if (-not ($latest.version -is [string]) -or -not $latest.version) { $out += 'no string version' }
    $p = $latest.platforms
    if ($null -eq $p) { return $out + 'no platforms' }
    $keys = if ($p -is [System.Collections.IDictionary]) { @($p.Keys) } else { @($p.PSObject.Properties.Name) }
    if ($keys -notcontains 'windows-x86_64') { $out += 'no windows-x86_64 entry: every released Windows client reads it' }
    foreach ($k in $keys) {
        $e = $p.$k
        foreach ($f in 'url', 'signature') {
            $v = if ($e -is [System.Collections.IDictionary]) { $e[$f] } else { $e.$f }
            if (-not ($v -is [string]) -or -not $v) { $out += "platforms.$k has no string $f`: an old client fails to read the whole feed" }
        }
    }
    $out
}

function New-LatestFeed {
    param(
        [Parameter(Mandatory)][string]$Version,
        [string]$Notes = '',
        [Parameter(Mandatory)][string]$Signature,
        [Parameter(Mandatory)][string]$Url,
        # A JSON file: { "<platform key>": { "url": "...", "signature": "<base64 minisign>" }, ... } for the other OS builds.
        [string]$Platforms
    )
    $win = [ordered]@{ signature = $Signature; url = $Url }
    $plat = [ordered]@{ 'windows-x86_64' = $win; 'windows-x86_64-msi' = $win }
    if ($Platforms) {
        if (-not (Test-Path -LiteralPath $Platforms -PathType Leaf)) { throw "-Platforms: no such file: $Platforms" }
        $extra = Get-Content -LiteralPath $Platforms -Raw | ConvertFrom-Json
        foreach ($k in $extra.PSObject.Properties.Name) {
            if ($k -like 'windows-x86_64*') { throw "-Platforms: $k is the Windows entry; it comes from the MSI this script signs, never from a file" }
            if ($script:LatestFeedKeys -notcontains $k) { throw "-Platforms: unknown platform key '$k' (known: $($script:LatestFeedKeys -join ', '))" }
            $e = $extra.$k
            $plat[$k] = [ordered]@{ signature = [string]$e.signature; url = [string]$e.url }
            if ($e.sha256) { $plat[$k].sha256 = [string]$e.sha256 }
            if ($e.size) { $plat[$k].size = [long]$e.size }   # SERVER-KIT-2: shown before the download
        }
    }
    $latest = [ordered]@{
        version   = $Version
        notes     = $Notes
        pub_date  = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
        platforms = $plat
    }
    $problems = @(Test-LatestFeed $latest)
    if ($problems.Count) { throw "latest.json would break old clients: $($problems -join '; ')" }
    $latest
}
