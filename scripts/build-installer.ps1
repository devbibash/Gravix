# Builds release gravix-ui.exe (with embedded Windows icon), packages target\release\Gravix-Setup.exe via NSIS,
# and zips the browser extension as target\release\Gravix-Extension.zip.
#
# Code signing (optional): put your code-signing certificate in the Windows certificate store
# (or plug in its USB token), then set its thumbprint before running this script:
#   $env:GRAVIX_SIGN_THUMBPRINT = '<40-hex-char thumbprint>'
# Both gravix-ui.exe and Gravix-Setup.exe are then signed with SHA-256 and an RFC 3161 timestamp.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$thumb = $env:GRAVIX_SIGN_THUMBPRINT
$signtool = $null
if ($thumb) {
    $signtool = Get-Command signtool.exe -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source
    if (-not $signtool) {
        $signtool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" -ErrorAction SilentlyContinue |
            Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
    }
    if (-not $signtool) { throw 'GRAVIX_SIGN_THUMBPRINT is set but signtool.exe was not found; install the Windows SDK.' }
}

function Invoke-Sign([string]$file) {
    if (-not $signtool) { Write-Warning "Not signing $file (GRAVIX_SIGN_THUMBPRINT not set)"; return }
    & $signtool sign /sha1 $thumb /fd sha256 /tr http://timestamp.digicert.com /td sha256 /d 'Gravix Downloader' $file
    if ($LASTEXITCODE -ne 0) { throw "signing $file failed" }
}

cargo build --release -p gravix-app-ui
if ($LASTEXITCODE -ne 0) { throw 'cargo build --release -p gravix-app-ui failed' }
Invoke-Sign (Join-Path $root 'target\release\gravix-ui.exe')

$makensis = Get-Command makensis.exe -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source
if (-not $makensis) {
    $makensis = @(
        "$env:LOCALAPPDATA\tauri\NSIS\makensis.exe",
        "$env:LOCALAPPDATA\tauri\NSIS-3.13\makensis.exe",
        "${env:ProgramFiles(x86)}\NSIS\makensis.exe"
    ) | Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $makensis) { throw 'makensis.exe not found; install NSIS or ensure it is on PATH.' }

Write-Host "Packaging installer with $makensis..."
& $makensis (Join-Path $root 'installer\gravix.nsi')
if ($LASTEXITCODE -ne 0) { throw 'makensis failed' }

$setup = Join-Path $root 'target\release\Gravix-Setup.exe'
Invoke-Sign $setup

# Browser extension, zipped for the release page (users unzip it and load it unpacked).
$extZip = Join-Path $root 'target\release\Gravix-Extension.zip'
Compress-Archive -Path (Join-Path $root 'extension\*') -DestinationPath $extZip -Force

Get-Item (Join-Path $root 'target\release\gravix-ui.exe'), $setup, $extZip | Select-Object FullName, Length, LastWriteTime
Write-Host "SHA-256: $((Get-FileHash $setup -Algorithm SHA256).Hash)"
