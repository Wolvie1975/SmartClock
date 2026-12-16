# Set up the current PowerShell session for building Smart Clock on Windows.
#
# The voice crate compiles whisper.cpp, which needs CMake and the MSVC compiler,
# and generates its Rust bindings with libclang (LLVM). Dot-source this once per
# terminal, then use cargo as usual:
#
#   . .\scripts\windows-build-env.ps1
#   cargo build -p smart-clock
#
# Needs (build machine only; the finished app needs none of them):
#   Visual Studio 2022 Build Tools with "Desktop development with C++"
#   winget install Kitware.CMake
#   winget install LLVM.LLVM

$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
if (-not (Test-Path $vswhere)) {
    throw "Visual Studio Build Tools not found. Install them with the 'Desktop development with C++' workload."
}
$vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (-not $vs) { throw "No Visual Studio install with the C++ x64 tools was found." }
$vcvars = Join-Path $vs 'VC\Auxiliary\Build\vcvars64.bat'

# Run vcvars64 in cmd and copy the environment it sets into this session.
cmd /c "`"$vcvars`" >nul 2>&1 && set" | ForEach-Object {
    if ($_ -match '^([^=]+)=(.*)$') { Set-Item -Path "env:$($matches[1])" -Value $matches[2] }
}

$cmake = @("$env:ProgramFiles\CMake\bin", (Split-Path (Get-Command cmake -ErrorAction SilentlyContinue).Source -ErrorAction SilentlyContinue)) |
    Where-Object { $_ -and (Test-Path (Join-Path $_ 'cmake.exe')) } | Select-Object -First 1
if (-not $cmake) { throw "CMake not found. Install it with: winget install Kitware.CMake" }

$llvm = @($env:LIBCLANG_PATH, "$env:ProgramFiles\LLVM\bin") |
    Where-Object { $_ -and (Test-Path (Join-Path $_ 'libclang.dll')) } | Select-Object -First 1
if (-not $llvm) { throw "libclang not found. Install LLVM with: winget install LLVM.LLVM" }

$env:PATH = "$env:PATH;$cmake;$llvm"
$env:LIBCLANG_PATH = $llvm

# The cmake crate gives whisper.cpp release flags with no optimisation level for
# MSVC, which leaves speech-to-text about 10x slower. whisper-rs-sys forwards
# CMAKE_* variables to CMake, and the cmake crate keeps flags that are already set.
# After changing these, run: cargo clean -p whisper-rs-sys (and with --release)
$env:CMAKE_C_FLAGS_RELEASE = "/O2 /Ob2 /DNDEBUG"
$env:CMAKE_CXX_FLAGS_RELEASE = "/O2 /Ob2 /DNDEBUG"
Write-Host "Build environment ready (MSVC: $vs; CMake: $cmake; LLVM: $llvm)"
