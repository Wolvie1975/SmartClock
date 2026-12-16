# Build Smart Clock in release mode and package it as a Windows installer in releases\.
# Needs Inno Setup 6:  winget install JRSoftware.InnoSetup
# and the voice build tools listed in windows-build-env.ps1 (MSVC, CMake, LLVM).
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
. (Join-Path $PSScriptRoot 'windows-build-env.ps1')

$iscc = @(
    (Get-Command iscc -ErrorAction SilentlyContinue).Source,
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
if (-not $iscc) {
    Write-Error "Inno Setup 6 is not installed. Install it with: winget install JRSoftware.InnoSetup"
}

$version = (Select-String -Path crates\app\Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' |
    Select-Object -First 1).Matches[0].Groups[1].Value

# cargo and ISCC write progress to stderr; Windows PowerShell treats that as an error under
# 'Stop', so check their exit codes instead.
$ErrorActionPreference = 'Continue'

Write-Host "Building release binary ($version)..."
cargo build --release -p smart-clock
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "Packaging installer..."
New-Item -ItemType Directory -Force releases | Out-Null
& $iscc "/DAppVersion=$version" installer\smart-clock.iss
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Get-Item "releases\smart-clock-$version-setup.exe"
