<#
.SYNOPSIS
Creates the manifest of a published release for the winget repository.

.DESCRIPTION
The files land in dist\winget and are checked with "winget validate". Sending them to
https://github.com/microsoft/winget-pkgs is a separate decision and needs a public release,
because winget downloads the installer from GitHub.
#>
param([string]$Dist = "$PSScriptRoot\..\dist")
$ErrorActionPreference = 'Stop'

$cargo = "$PSScriptRoot\..\Cargo.toml"
$version = (Select-String -Path $cargo -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$installer = "$Dist\Plikret-$version-setup.exe"
if (-not (Test-Path $installer)) { throw "Build the installer first: $installer" }
$sum = (Get-FileHash $installer -Algorithm SHA256).Hash
# Without the name of the entry in Windows winget does not recognise an installed program.
$id = (Select-String -Path "$PSScriptRoot\plikret.iss" -Pattern '#define Id "(\{.+\})"').Matches[0].Groups[1].Value
$site = 'https://github.com/Beziworld/plikret'
$out = "$Dist\winget"
New-Item $out -ItemType Directory -Force | Out-Null

function Write-Manifest([string]$Suffix, [string]$Type, [string]$Body) {
    $text = @"
# yaml-language-server: `$schema=https://aka.ms/winget-manifest.$Type.1.28.0.schema.json
PackageIdentifier: Beziworld.Plikret
PackageVersion: $version
$Body
ManifestType: $Type
ManifestVersion: 1.28.0
"@
    Set-Content "$out\Beziworld.Plikret$Suffix.yaml" $text -Encoding utf8
}

Write-Manifest '' 'version' 'DefaultLocale: en-US'
Write-Manifest '.installer' 'installer' @"
Platform: [Windows.Desktop]
MinimumOSVersion: 10.0.17763.0
InstallerType: inno
Scope: user
UpgradeBehavior: install
ProductCode: '${id}_is1'
ReleaseDate: $(Get-Date -Format 'yyyy-MM-dd')
Installers:
- Architecture: x64
  InstallerUrl: $site/releases/download/v$version/Plikret-$version-setup.exe
  InstallerSha256: $sum
"@
Write-Manifest '.locale.en-US' 'defaultLocale' @"
PackageLocale: en-US
Publisher: Beziworld
PublisherUrl: https://github.com/Beziworld
PublisherSupportUrl: $site/issues
PackageName: Plikret
PackageUrl: $site
License: MIT
LicenseUrl: $site/blob/master/LICENSE
ShortDescription: SFTP, FTP, WebDAV and S3 client that shows a plan before it replaces or deletes files on a server.
Tags: [deployment, file-transfer, ftp, ftps, s3, sftp, ssh, webdav]
ReleaseNotesUrl: $site/releases/tag/v$version
"@
Write-Manifest '.locale.pl-PL' 'locale' @"
PackageLocale: pl-PL
Publisher: Beziworld
PackageName: Plikret
License: MIT
ShortDescription: Klient SFTP, FTP, WebDAV i S3, który pokazuje plan, zanim zastąpi lub usunie pliki na serwerze.
"@

winget validate --manifest $out
if ($LASTEXITCODE) { throw 'The manifest is not valid' }
