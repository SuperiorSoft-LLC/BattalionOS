# SPDX-License-Identifier: MPL-2.0
# CM-C1L: the same as scripts/image-publish.sh (which holds the logic), run with Git Bash. See docs/image-pipeline.md.
# Git Bash on purpose: a bare "bash" can resolve to WSL's, which talks to another Docker and other paths.
$bash = Join-Path ${env:ProgramFiles} "Git\bin\bash.exe"
if (-not (Test-Path $bash)) { $bash = Join-Path ${env:ProgramFiles} "Git\usr\bin\bash.exe" }
if (-not (Test-Path $bash)) { Write-Error "Git Bash not found under ${env:ProgramFiles}\Git"; exit 1 }
& $bash (Join-Path $PSScriptRoot "image-publish.sh") @args
exit $LASTEXITCODE
