<#
.SYNOPSIS
Builds the installer, the package for updates and, with the private key, the signed description of the release.

.DESCRIPTION
Everything lands in dist. The package is also the portable version of the program:
it can be unpacked anywhere and changes nothing in Windows.

The key comes from the variable PLIKRET_SIGNING_KEY or from the file given in -Key.

Windows shows the publisher when the files have an Authenticode signature. It is made when
PLIKRET_CERTIFICATE contains the SHA-1 thumbprint of a code signing certificate available in the
store of the current user, which includes certificates on hardware keys and in cloud services with
a Windows driver. PLIKRET_TIMESTAMP changes the timestamp server.
#>
param(
    [string]$Key = "$PSScriptRoot\..\.signing\update-key.txt",
    [string[]]$Features = @(),
    [string]$Dist = "$PSScriptRoot\..\dist",
    [string]$Target = "$PSScriptRoot\..\target\package"
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location "$PSScriptRoot\.."

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$triple = 'x86_64-pc-windows-msvc'
# The program must also start on computers without the Visual C++ package.
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = '-C target-feature=+crt-static'
$options = @('build', '--release', '--locked', '--target', $triple, '--target-dir', $Target, '-p', 'plikret-app', '-p', 'plikret-cli', '-p', 'plikret-release')
if ($Features) { $options += @('--features', ($Features -join ',')) }
cargo @options
$built = "$Target\$triple\release"

$stage = "$Dist\stage"
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item $stage -ItemType Directory -Force | Out-Null
Copy-Item "$built\plikret-app.exe", "$built\plikret.exe" $stage
Copy-Item LICENSE "$stage\LICENSE.txt"
& "$built\plikret-release.exe" licences "$stage\THIRD-PARTY.txt" --extra crates/app/assets/inter-LICENSE.txt --extra crates/app/assets/lucide-LICENSE.txt

$installer = @('/Q', "/DVersion=$version", "/O$Dist", "/DStage=$stage")
if ($env:PLIKRET_CERTIFICATE) {
    if ($env:PLIKRET_CERTIFICATE -notmatch '^[0-9A-Fa-f]{40}$') { throw 'PLIKRET_CERTIFICATE must be a SHA-1 thumbprint' }
    $signtool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*\x64\signtool.exe" -ErrorAction SilentlyContinue |
        Sort-Object { [version]$_.Directory.Parent.Name } | Select-Object -Last 1 -ExpandProperty FullName
    if (-not $signtool) { throw 'signtool.exe from the Windows SDK is required to sign the files' }
    $server = if ($env:PLIKRET_TIMESTAMP) { $env:PLIKRET_TIMESTAMP } else { 'http://timestamp.digicert.com' }
    $signature = @('sign', '/sha1', $env:PLIKRET_CERTIFICATE, '/fd', 'sha256', '/tr', $server, '/td', 'sha256', '/d', 'Plikret')
    # The files are signed before packing, so the checksums of the release describe the signed ones.
    & $signtool @signature "$stage\plikret-app.exe" "$stage\plikret.exe"
    $installer += @('/DSigned', "/Sauthenticode=`$q$signtool`$q $($signature -join ' ') `$f")
}
else {
    Write-Warning 'There is no certificate, so SmartScreen may warn about the files.'
}

$package = "Plikret-$version-windows-x86_64.zip"
& "$built\plikret-release.exe" pack "$Dist\$package" (Get-ChildItem $stage -File).FullName

$compiler = @("$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe", "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $compiler) { throw 'Inno Setup 6 is required: https://jrsoftware.org/isdl.php' }
& $compiler @installer packaging\plikret.iss

if ($env:PLIKRET_SIGNING_KEY -or (Test-Path $Key)) {
    $sign = @('sign', '--version', $version, '--dir', $Dist, '--package', "windows-x86_64=$package")
    foreach ($language in 'pl', 'en') {
        $notes = "packaging\notes\$version.$language.txt"
        if (Test-Path $notes) { $sign += @('--notes', "$language=$notes") }
    }
    if (-not $env:PLIKRET_SIGNING_KEY) { $sign += @('--key', $Key) }
    & "$built\plikret-release.exe" @sign
}
else {
    Write-Warning 'There is no signing key, so programs will not accept this release as an update.'
}
Get-ChildItem $Dist -File | Format-Table Name, Length
