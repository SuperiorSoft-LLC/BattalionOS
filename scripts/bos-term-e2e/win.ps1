# SPDX-License-Identifier: MPL-2.0
# BOS-TERM-2: window helpers for scripts/bos-term-e2e.ps1, on the sandboxed dev OS's OWN windows only (found by its pid). No mouse,
# no keys, no focus change: SetWindowPos with SWP_NOACTIVATE, and UI Automation patterns (else window messages) for its own file dialog.
#
#   win.ps1 list   -ProcId <pid>                                 every visible top-level window: handle, class, size, title
#   win.ps1 resize -ProcId <pid> -Title <exact> -Width W -Height H
#   win.ps1 pick   -ProcId <pid> -Title <dialog title> -File <path>   fill its file dialog (name box, then Open)
param(
    [Parameter(Position = 0, Mandatory)][ValidateSet('list', 'resize', 'pick')][string]$Command,
    [Parameter(Mandatory)][int]$ProcId,
    [string]$Title = '',
    [int]$Width = 0,
    [int]$Height = 0,
    [string]$File = ''
)
$ErrorActionPreference = 'Stop'
Add-Type @'
using System; using System.Runtime.InteropServices; using System.Text; using System.Collections.Generic;
public static class BosWin {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint p);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr a, int x, int y, int cx, int cy, uint f);
  public static List<string> List(uint pid) {
    var l = new List<string>();
    EnumWindows((h, x) => { uint p; GetWindowThreadProcessId(h, out p); if (p == pid && IsWindowVisible(h)) { var t = new StringBuilder(512); GetWindowText(h, t, 512); var c = new StringBuilder(256); GetClassName(h, c, 256); RECT r; GetWindowRect(h, out r); l.Add(h + "\t" + c + "\t" + (r.R - r.L) + "x" + (r.B - r.T) + "\t" + t); } return true; }, IntPtr.Zero);
    return l;
  }
  [DllImport("user32.dll")] static extern IntPtr GetDlgItem(IntPtr d, int id);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr FindWindowEx(IntPtr p, IntPtr after, string cls, string title);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr SendMessage(IntPtr h, uint m, IntPtr w, string l);
  // BOS-TERM-3: a file dialog filled by window messages to its own controls (no focus, no input): the name box's Edit gets
  // WM_SETTEXT, the dialog gets WM_COMMAND IDOK (its Open). For where UI Automation shows the controls without patterns.
  public static string Pick(IntPtr dlg, string file) {
    IntPtr cbx = GetDlgItem(dlg, 1148); if (cbx == IntPtr.Zero) return "no name box (1148)";
    IntPtr cb = FindWindowEx(cbx, IntPtr.Zero, "ComboBox", null);
    IntPtr ed = FindWindowEx(cb != IntPtr.Zero ? cb : cbx, IntPtr.Zero, "Edit", null); if (ed == IntPtr.Zero) return "no Edit in the name box";
    SendMessage(ed, 0x000C, IntPtr.Zero, file);            // WM_SETTEXT
    SendMessage(dlg, 0x0111, (IntPtr)1, null);             // WM_COMMAND IDOK
    return "";
  }
  public static IntPtr Find(uint pid, string title) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, x) => { uint p; GetWindowThreadProcessId(h, out p); var t = new StringBuilder(512); GetWindowText(h, t, 512); if (p == pid && IsWindowVisible(h) && t.ToString() == title) { found = h; return false; } return true; }, IntPtr.Zero);
    return found;
  }
}
'@
switch ($Command) {
    'list' { [BosWin]::List([uint32]$ProcId) }
    'resize' {
        $hwnd = [BosWin]::Find([uint32]$ProcId, $Title)
        if ($hwnd -eq [IntPtr]::Zero) { Write-Error "no window '$Title' of pid $ProcId" }
        # SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE
        [void][BosWin]::SetWindowPos($hwnd, [IntPtr]::Zero, 0, 0, $Width, $Height, 0x16)
        "resized '$Title' to ${Width}x$Height"
    }
    'pick' {
        Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
        $A = [Windows.Automation.AutomationElement]
        $root = $A::RootElement
        $byPid = New-Object Windows.Automation.PropertyCondition ($A::ProcessIdProperty, $ProcId)
        $byName = New-Object Windows.Automation.PropertyCondition ($A::NameProperty, $Title)
        $dlg = $null
        for ($i = 0; $i -lt 40 -and -not $dlg; $i++) {
            # The dialog is owned by the OS window: a child of it in the automation tree.
            foreach ($w in $root.FindAll([Windows.Automation.TreeScope]::Children, $byPid)) { $dlg = $w.FindFirst([Windows.Automation.TreeScope]::Children, $byName); if ($dlg) { break } }
            if (-not $dlg) { Start-Sleep -Milliseconds 250 }
        }
        if (-not $dlg) { Write-Error "no dialog '$Title' of pid $ProcId" }
        # BOS-TERM-3: the Edit inside the name ComboBox (both have id 1148; the ComboBox has no ValuePattern on Windows 11 26300).
        $isEdit = New-Object Windows.Automation.PropertyCondition ($A::ControlTypeProperty, [Windows.Automation.ControlType]::Edit)
        $id1148 = New-Object Windows.Automation.PropertyCondition ($A::AutomationIdProperty, '1148')
        $edit = $dlg.FindFirst([Windows.Automation.TreeScope]::Descendants, (New-Object Windows.Automation.AndCondition ($id1148, $isEdit)))
        $open = $dlg.FindFirst([Windows.Automation.TreeScope]::Children, (New-Object Windows.Automation.PropertyCondition ($A::AutomationIdProperty, '1')))
        $vp = $null; $ip = $null
        if ($edit -and $open) { [void]$edit.TryGetCurrentPattern([Windows.Automation.ValuePattern]::Pattern, [ref]$vp); [void]$open.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$ip) }
        if ($vp -and $ip) { $vp.SetValue($File); $ip.Invoke() }
        else {
            # BOS-TERM-3: no patterns (seen on Windows 11 26300: the name box and Open show as plain panes): window messages.
            $why = [BosWin]::Pick([IntPtr]$dlg.Current.NativeWindowHandle, $File)
            if ($why) { Write-Error "not a file dialog ($why)" }
        }
        "picked $File"
    }
}
