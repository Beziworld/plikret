<#
.SYNOPSIS
Prepares the SSH server used by tests and prints its directory for PLIKRET_TEST_SSH.

.DESCRIPTION
Git for Windows contains sshd.exe only up to version 2.45. The portable edition
is unpacked into target, so nothing is installed in Windows. Tests use the server
only on 127.0.0.1.
#>
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$place = "$PSScriptRoot\..\target\ssh-server"
$hash = 'f4be1f923e9cc1ee0cb09e99f0e90cf254b530bb622d12064361563307e2f505'

if (-not (Test-Path "$place\usr\bin\sshd.exe")) {
    New-Item $place -ItemType Directory -Force | Out-Null
    $archive = "$place.exe"
    Invoke-WebRequest 'https://github.com/git-for-windows/git/releases/download/v2.45.1.windows.1/PortableGit-2.45.1-64-bit.7z.exe' -OutFile $archive
    if ((Get-FileHash $archive -Algorithm SHA256).Hash -ne $hash) {
        Remove-Item $archive
        throw 'The downloaded archive has an unexpected checksum'
    }
    # The archive is only read, not started. Paths such as /c/ need etc/fstab.
    & "$env:SystemRoot\System32\tar.exe" -xf $archive -C $place usr etc
    if ($LASTEXITCODE) { throw "Unpacking ended with code $LASTEXITCODE" }
    Remove-Item $archive
}
(Resolve-Path "$place\usr").Path
