# SPDX-License-Identifier: MPL-2.0
# INTEG-13: the OS version -> the MSI ProductVersion (docs/local-repo.md, "Dev builds and the MSI version").
#
# An OS version is <major>.<minor>.<patch> (a release) or <major>.<minor>.<patch>-dev.<N> (a local QA build of the NEXT
# release). The MSI ProductVersion is numeric only and Windows Installer compares only its first three fields
# (major <= 255, minor <= 255, build <= 65535; a 4th field is ignored), so dev.1 < dev.2 < ... < the release must live in
# the third field:
#
#   <major>.<minor>.<patch>-dev.<N>  ->  <major>.<minor>.<patch * 100 + N>     N = 1..98
#   <major>.<minor>.<patch>          ->  <major>.<minor>.<patch * 100 + 99>
#
# so 0.2.20-dev.1 = 0.2.2001 < 0.2.20-dev.2 = 0.2.2002 < ... < 0.2.20 = 0.2.2099 < 0.2.21-dev.1 = 0.2.2101, and every one of
# them is above the last plain release 0.2.19 (MSI 0.2.19). One way only: once a release used this mapping, no later build
# may go back to a plain x.y.z MSI version (it would read as a downgrade). patch <= 654.
#
#   . packaging/msi-version.ps1; ConvertTo-MsiVersion '0.2.20-dev.1'   # -> 0.2.2001

$script:OsVersionPattern = '^\d+\.\d+\.\d+(-dev\.\d+)?$'

function ConvertTo-MsiVersion([Parameter(Mandatory)][string]$Version) {
    if ($Version -notmatch '^(\d+)\.(\d+)\.(\d+)(?:-dev\.(\d+))?$') { throw "version '$Version' is not <major>.<minor>.<patch> or <major>.<minor>.<patch>-dev.<N>" }
    $maj = [int]$Matches[1]; $min = [int]$Matches[2]; $pat = [int]$Matches[3]
    $k = if ($Matches[4]) { [int]$Matches[4] } else { 99 }
    if ($Matches[4] -and ($k -lt 1 -or $k -gt 98)) { throw "version '$Version': the dev number must be 1..98 (99 is the release itself)" }
    if ($maj -gt 255 -or $min -gt 255) { throw "version '$Version': MSI major and minor are at most 255" }
    $build = $pat * 100 + $k
    if ($build -gt 65535) { throw "version '$Version': patch $pat is too large for the MSI version (at most 654)" }
    "$maj.$min.$build"
}
