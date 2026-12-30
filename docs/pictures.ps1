<#
.SYNOPSIS
Creates the pictures for the documentation from generated data.

.DESCRIPTION
The local project gets a temporary drive letter and the test server its own
/srv/www, so the pictures contain no names or paths from this computer.
#>
param([string]$Drive = 'W:', [string]$Out = "$PSScriptRoot\images")
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$PSNativeCommandUseErrorActionPreference = $true
Set-Location "$PSScriptRoot\.."
if (Test-Path "$Drive\") { throw "The drive $Drive is in use, choose another one with -Drive" }

$env:PLIKRET_TEST_SSH = ./.github/ssh-server.ps1
$server = Split-Path $env:PLIKRET_TEST_SSH
$local = "$PWD\target\docs-local"
$raw = "$PWD\target\docs-pictures"
cargo build -q -p plikret-app --features screenshots
cargo test -q -p plikret-net --test pictures --no-run

$env:PLIKRET_APP = "$PWD\target\debug\plikret-app.exe"
$env:PLIKRET_PICTURES = $raw
$env:PLIKRET_DOCS_LOCAL = "$Drive\acme\shop"
$env:PLIKRET_DOCS_REMOTE = "$server\srv\www\acme\shop"
$env:PLIKRET_DOCS_PATH = '/srv/www/acme/shop'
New-Item $local, $Out -ItemType Directory -Force | Out-Null
subst $Drive $local
try {
    foreach ($language in 'pl', 'en') {
        foreach ($directory in "$local\acme", "$server\srv", $raw) {
            if (Test-Path $directory) { Remove-Item $directory -Recurse -Force }
        }
        New-Item $env:PLIKRET_DOCS_LOCAL, $env:PLIKRET_DOCS_REMOTE, $raw -ItemType Directory -Force | Out-Null
        $env:PLIKRET_DOCS = $language
        cargo test -q -p plikret-net --test pictures -- --ignored
        foreach ($name in 'window-dark', 'window-light', 'plan', 'terminal', 'network') {
            Copy-Item "$raw\$name.png" "$Out\$name.$language.png"
        }
        # Only the window with the plan, so its text stays readable in the README.
        $whole = [System.Drawing.Bitmap]::new("$raw\plan.png")
        $part = $whole.Clone([System.Drawing.Rectangle]::new(344, 342, 1354, 592), $whole.PixelFormat)
        $part.Save("$Out\plan.$language.png")
        $part.Dispose()
        $whole.Dispose()
    }
}
finally {
    subst $Drive /D
}
