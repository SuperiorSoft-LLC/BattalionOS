# SPDX-License-Identifier: MPL-2.0
# INTEG-13: the OS version -> MSI ProductVersion mapping (packaging/msi-version.ps1) orders dev builds before their release
# under Windows Installer's compare (first three numeric fields only), and every one is above the plain 0.2.19.
#   pwsh packaging/tests/msi-version.test.ps1
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot '..\msi-version.ps1')
$script:fail = 0
function Assert($ok, $what) { if ($ok) { "PASS $what" } else { "FAIL $what"; $script:fail++ } }
function Msi3([string]$v) { $p = $v.Split('.'); [version]::new([int]$p[0], [int]$p[1], [int]$p[2]) }   # what MSI compares
function Throws([scriptblock]$b) { try { & $b | Out-Null; $false } catch { $true } }

Assert ((ConvertTo-MsiVersion '0.2.20-dev.1') -eq '0.2.2001') '0.2.20-dev.1 -> 0.2.2001'
Assert ((ConvertTo-MsiVersion '0.2.20-dev.2') -eq '0.2.2002') '0.2.20-dev.2 -> 0.2.2002'
Assert ((ConvertTo-MsiVersion '0.2.20') -eq '0.2.2099') '0.2.20 -> 0.2.2099'
Assert ((ConvertTo-MsiVersion '0.3.0-dev.1') -eq '0.3.1') '0.3.0-dev.1 -> 0.3.1'

$order = @('0.2.20-dev.1', '0.2.20-dev.2', '0.2.20-dev.9', '0.2.20-dev.10', '0.2.20-dev.98', '0.2.20', '0.2.21-dev.1', '0.2.21', '0.3.0-dev.1', '0.3.0', '1.0.0-dev.1')
$installed = Msi3 '0.2.19'   # the plain MSI version of the last release before the mapping
for ($i = 0; $i -lt $order.Count; $i++) {
    $m = Msi3 (ConvertTo-MsiVersion $order[$i])
    Assert ($m -gt $installed) "$($order[$i]) ($m) upgrades over the installed 0.2.19"
    if ($i) { $prev = Msi3 (ConvertTo-MsiVersion $order[$i - 1]); Assert ($m -gt $prev) "$($order[$i]) ($m) > $($order[$i - 1]) ($prev)" }
}

Assert (Throws { ConvertTo-MsiVersion '0.2.20-dev.0' }) 'dev.0 refused'
Assert (Throws { ConvertTo-MsiVersion '0.2.20-dev.99' }) 'dev.99 refused (99 is the release)'
Assert (Throws { ConvertTo-MsiVersion '0.2.20-rc.1' }) 'a tag other than dev.N refused'
Assert (Throws { ConvertTo-MsiVersion '0.2.655' }) 'patch above 654 refused'
Assert (Throws { ConvertTo-MsiVersion '256.0.0' }) 'major above 255 refused'

if ($script:fail) { "$($script:fail) failed"; exit 1 } else { 'all passed'; exit 0 }
