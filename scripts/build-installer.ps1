<#
.SYNOPSIS
    Builds the single-file Windows Wizard Installer (`target\release\Velox-Setup.exe`)
    from `Velox.exe` using Inno Setup 6 (`ISCC.exe`).

.EXAMPLE
    .\scripts\build-installer.ps1
    .\scripts\build-installer.ps1 -SkipCargoBuild -Version 0.10.0
#>
[CmdletBinding()]
param(
    [string]$Version = "0.18.1",
    [switch]$SkipCargoBuild
)

$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$issPath = Join-Path $repoRoot "installer\velox.iss"
$veloxExe = Join-Path $repoRoot "target\release\Velox.exe"
$outSetup = Join-Path $repoRoot "target\release\Velox-Setup.exe"

if (-not $SkipCargoBuild) {
    $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:LOCALAPPDATA\Tools\llvm-mingw\bin;" + $env:PATH
    Write-Host "Building Velox.exe (release)..." -ForegroundColor Cyan
    Push-Location $repoRoot
    try {
        & cargo build --release -p velox-host-windows --bin Velox
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
}

if (-not (Test-Path -LiteralPath $veloxExe)) {
    throw "Release binary not found at '$veloxExe'. Run without -SkipCargoBuild first."
}

$isccCandidates = @(
    (Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6\ISCC.exe"),
    (Join-Path ${env:ProgramFiles(x86)} "Inno Setup 6\ISCC.exe"),
    (Join-Path $env:ProgramFiles "Inno Setup 6\ISCC.exe")
)
$iscc = $isccCandidates | Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -First 1
if (-not $iscc) {
    throw "Inno Setup 6 (ISCC.exe) not found. Install Inno Setup 6 first."
}

Write-Host "Compiling Velox-Setup.exe ($Version) via Inno Setup 6..." -ForegroundColor Cyan
& $iscc "/DVeloxVersion=$Version" $issPath
if ($LASTEXITCODE -ne 0) {
    throw "ISCC.exe failed with exit code $LASTEXITCODE"
}

if (-not (Test-Path -LiteralPath $outSetup)) {
    throw "Expected installer output not found at '$outSetup'."
}

$info = Get-Item -LiteralPath $outSetup
$hash = (Get-FileHash -LiteralPath $outSetup -Algorithm SHA256).Hash.ToLowerInvariant()
Write-Host ("Built {0} ({1:N2} MB) SHA-256: {2}" -f $info.FullName, ($info.Length / 1MB), $hash) -ForegroundColor Green
