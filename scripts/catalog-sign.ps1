# SPDX-License-Identifier: MPL-2.0
# Sign a services catalog (CM-C4): the same as scripts/catalog-sign. See docs/services-catalog.md.
Set-Location (Join-Path $PSScriptRoot "..")
cargo run -q -j 1 -p battalion-services --bin catalog-sign -- @args
exit $LASTEXITCODE
