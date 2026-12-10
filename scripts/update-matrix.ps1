# SPDX-License-Identifier: MPL-2.0
# UPDATE-CHANNELS-2: Windows entry of the update matrix; hands the same arguments to scripts/update-matrix.sh (Git Bash).
# Nothing here runs an installer: see the isolation notes in update-matrix.sh.
param([string]$Armory = '')
$sh = Join-Path $PSScriptRoot 'update-matrix.sh'
$args2 = @($sh); if ($Armory) { $args2 += @('--armory', $Armory) }
& bash @args2
exit $LASTEXITCODE
