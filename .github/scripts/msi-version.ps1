# Maps an app version to the Windows Installer ProductVersion used for the MSI bundle.
# MSI versions are numeric only: `x.y.z-beta.N` becomes `x.y.z.N`, `x.y.z` stays `x.y.z`.
param(
    [Parameter(Mandatory = $true)]
    [string] $AppVersion
)

$ErrorActionPreference = 'Stop'

$version = [System.Management.Automation.SemanticVersion]::Parse($AppVersion)
if (-not $version.PreReleaseLabel) {
    return "$($version.Major).$($version.Minor).$($version.Patch)"
}
if ($version.PreReleaseLabel -notmatch '^beta\.(?<number>[1-9]\d*)$') {
    throw "MSI prerelease versions must use beta.N: $version"
}
$msiBuild = [int]$Matches.number
if ($msiBuild -gt 65534) {
    throw "MSI beta number must not exceed 65534: $msiBuild"
}
return "$($version.Major).$($version.Minor).$($version.Patch).$msiBuild"
