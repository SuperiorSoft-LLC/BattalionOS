# SPDX-License-Identifier: MPL-2.0
# OS-UPDATE-0222: is this BattalionOS program (an .exe, or the MSI that carries it) a TEST build?
#
# A test build (cargo feature `test-update`, release-os.ps1 -TestBuild) reads the variables below: they open a DevTools port and
# replace the update feed and its key. A release build has no code that names them, so the names are not in the program. 0.2.22-dev.1
# was a test build and went to a real desktop; release-os.ps1 and scripts/local-os-repo.ps1 ask here before they sign or publish.
#
#   . packaging/test-doors.ps1
#   Get-OsTestDoors <BattalionOS.msi | battalion-desktop.exe>   -> the names found (none = a release build)
#   Assert-NoTestDoors <file> 'what is refused'                 -> throws for a test build, and for a file it cannot read
# Nothing is installed or run: the program is read out of the MSI's cabinet (Windows only, as the MSI build is).
$OsTestDoors = 'BOS_QA_CDP_PORT', 'BATTALION_OS_UPDATE_FEED', 'BATTALION_OS_UPDATE_PUBKEY', 'BATTALION_OS_UPDATE_POLL_SECS', 'BATTALION_OS_UPDATE_PRERELEASE_LIST', 'BOS_QA_NO_SIGN_IN'
# In every build of the OS. A file without it is not the OS program, and "no test door found" would prove nothing.
$OsProgramMark = 'BATTALION_HOME'

function Expand-OsMsi([string]$Msi, [string]$Out) {
    if (-not ('BosMsi' -as [type])) {
        Add-Type -TypeDefinition @'
using System; using System.IO; using System.Runtime.InteropServices;
public static class BosMsi {
  [DllImport("msi.dll", CharSet = CharSet.Unicode)] static extern uint MsiOpenDatabaseW(string path, IntPtr persist, out IntPtr db);
  [DllImport("msi.dll", CharSet = CharSet.Unicode)] static extern uint MsiDatabaseOpenViewW(IntPtr db, string sql, out IntPtr view);
  [DllImport("msi.dll")] static extern uint MsiViewExecute(IntPtr view, IntPtr rec);
  [DllImport("msi.dll")] static extern uint MsiViewFetch(IntPtr view, out IntPtr rec);
  [DllImport("msi.dll")] static extern uint MsiRecordReadStream(IntPtr rec, uint field, byte[] buf, ref uint len);
  [DllImport("msi.dll")] static extern uint MsiCloseHandle(IntPtr h);
  static void Ok(uint e, string what) { if (e != 0) throw new IOException(what + ": Windows Installer error " + e); }
  public static void SaveStream(string msi, string name, string file) {
    IntPtr db = IntPtr.Zero, v = IntPtr.Zero, r = IntPtr.Zero;
    try {
      Ok(MsiOpenDatabaseW(msi, IntPtr.Zero, out db), "open " + msi);
      Ok(MsiDatabaseOpenViewW(db, "SELECT `Data` FROM `_Streams` WHERE `Name` = '" + name + "'", out v), "query");
      Ok(MsiViewExecute(v, IntPtr.Zero), "query");
      Ok(MsiViewFetch(v, out r), "no stream " + name);
      using (var f = File.Create(file)) { var b = new byte[1 << 20]; for (;;) { uint n = (uint)b.Length; Ok(MsiRecordReadStream(r, 1, b, ref n), "read " + name); if (n == 0) break; f.Write(b, 0, (int)n); } }
    } finally { if (r != IntPtr.Zero) MsiCloseHandle(r); if (v != IntPtr.Zero) MsiCloseHandle(v); if (db != IntPtr.Zero) MsiCloseHandle(db); }
  }
}
'@
    }
    $wi = New-Object -ComObject WindowsInstaller.Installer
    $db = $wi.OpenDatabase($Msi, 0)
    $v = $db.OpenView('SELECT `File`, `FileName` FROM `File`'); [void]$v.Execute()
    $id = $null; while ($r = $v.Fetch()) { if ($r.StringData(2) -match '(^|\|)battalion-desktop\.exe$') { $id = $r.StringData(1) } }; [void]$v.Close()
    $v = $db.OpenView('SELECT `Cabinet` FROM `Media`'); [void]$v.Execute()
    $cabs = @(); while ($r = $v.Fetch()) { $cabs += $r.StringData(1) }; [void]$v.Close()
    foreach ($o in $v, $db, $wi) { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($o) }
    if (-not $id) { throw "$Msi carries no battalion-desktop.exe" }
    foreach ($c in $cabs | Where-Object { $_ -like '#*' }) {
        $cab = Join-Path $Out 'os.cab'
        [BosMsi]::SaveStream($Msi, $c.Substring(1), $cab)
        # A folder of its own: expand names the file after the cabinet when the cabinet holds only one.
        $one = Join-Path $Out 'program'; New-Item -ItemType Directory -Force $one | Out-Null
        & (Join-Path $env:SystemRoot 'System32\expand.exe') $cab "-F:$id" $one | Out-Null
        Remove-Item -LiteralPath $cab
        $got = @(Get-ChildItem -LiteralPath $one -File)
        if ($got.Count -eq 1) { return $got[0].FullName }
    }
    throw "could not read battalion-desktop.exe out of $Msi"
}

function Get-OsTestDoors([Parameter(Mandatory)][string]$Path) {
    $file = (Resolve-Path -LiteralPath $Path -ErrorAction Stop).Path
    $tmp = $null
    try {
        if ($file -like '*.msi') {
            $tmp = Join-Path ([IO.Path]::GetTempPath()) "bos-doors-$([guid]::NewGuid().ToString('N'))"
            New-Item -ItemType Directory $tmp | Out-Null
            $file = Expand-OsMsi $file $tmp
        }
        $text = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($file))
        if (-not $text.Contains($OsProgramMark)) { throw "$Path is not a BattalionOS program (it never names $OsProgramMark), so it cannot be checked for test doors" }
        @($OsTestDoors | Where-Object { $text.Contains($_) })
    } finally { if ($tmp) { Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue } }
}

function Assert-NoTestDoors([Parameter(Mandatory)][string]$Path, [string]$What = 'a release') {
    $d = @(Get-OsTestDoors $Path)
    if ($d) { throw "refused: $(Split-Path $Path -Leaf) is a TEST build (it reads $($d -join ', ')); $What takes a release build only (release-os.ps1 without -TestBuild)" }
}

# The minisign key id (16 upper-case hex digits) of a signature or public key: its text, or the base64 of it (a Tauri .sig, tauri.conf.json).
function Get-MinisignKeyId([string]$Text) {
    if ($Text -and $Text -notmatch 'comment:') { try { $Text = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($Text.Trim())) } catch { return $null } }
    $line = @($Text -split "`r?`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ -and $_ -notmatch '^(untrusted|trusted) comment' })[0]
    if (-not $line) { return $null }
    try { $b = [Convert]::FromBase64String($line) } catch { return $null }
    if ($b.Length -lt 10) { return $null }
    $id = $b[2..9]; [array]::Reverse($id)
    ($id | ForEach-Object { $_.ToString('X2') }) -join ''
}

# A test build signed with the key installed copies trust would be taken as an update by every one of them.
function Assert-NotReleaseKey([Parameter(Mandatory)][string]$Signature, [Parameter(Mandatory)][string]$ReleasePublicKey) {
    $s = Get-MinisignKeyId $Signature; $r = Get-MinisignKeyId $ReleasePublicKey
    if (-not $s -or -not $r) { throw 'refused: cannot read which key signed this test build' }
    if ($s -eq $r) { throw "refused: a TEST build signed with the release key ($r); sign it with a throwaway key" }
}
