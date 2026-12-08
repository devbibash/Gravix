# Builds release gravix-ui.exe (with embedded Windows icon) and packages Gravix-Setup-0.1.0.exe via NSIS.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

cargo build --release -p gravix-app-ui
if ($LASTEXITCODE -ne 0) { throw 'cargo build --release -p gravix-app-ui failed' }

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

Get-Item (Join-Path $root 'target\release\gravix-ui.exe'), (Join-Path $root 'target\release\Gravix-Setup-0.1.0.exe') |
    Select-Object FullName, Length, LastWriteTime
