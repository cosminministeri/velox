$ErrorActionPreference = "Continue"
$repoRoot = Split-Path -Parent $PSScriptRoot
$androidDir = Join-Path $repoRoot "client-android"

# Resolve ANDROID_HOME / ANDROID_NDK_HOME from environment or client-android/local.properties
if (-not $env:ANDROID_HOME) {
    $localProps = Join-Path $androidDir "local.properties"
    if (Test-Path $localProps) {
        $sdkLine = Get-Content $localProps | Where-Object { $_ -match '^sdk\.dir=(.+)$' } | Select-Object -First 1
        if ($sdkLine -match '^sdk\.dir=(.+)$') {
            $env:ANDROID_HOME = ($Matches[1] -replace '\\:', ':' -replace '\\\\', '\')
        }
    }
}
if (-not $env:ANDROID_HOME -and (Test-Path "$env:LOCALAPPDATA\Android\Sdk")) {
    $env:ANDROID_HOME = "$env:LOCALAPPDATA\Android\Sdk"
}
if (-not $env:ANDROID_NDK_HOME -and $env:ANDROID_HOME) {
    $pinnedNdk = Join-Path $env:ANDROID_HOME "ndk\27.2.12479018"
    if (Test-Path $pinnedNdk) {
        $env:ANDROID_NDK_HOME = $pinnedNdk
    }
}

if (-not $env:ANDROID_NDK_HOME -or -not (Test-Path $env:ANDROID_NDK_HOME)) {
    Write-Error "ANDROID_NDK_HOME not found. Install Android NDK 27.2.12479018 or set ANDROID_NDK_HOME."
    exit 1
}

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Error "cargo not found in PATH. Install Rustup or restart shell."
    exit 1
}

Push-Location $repoRoot
try {
    cargo ndk -t arm64-v8a -P 26 -o client-android/app/src/main/jniLibs build -p velox-core-ffi --release
    if (-not $? -or $LASTEXITCODE -ne 0) { exit 1 }

    cargo run -p velox-core-ffi --features cli --bin uniffi-bindgen -- generate `
        --library client-android/app/src/main/jniLibs/arm64-v8a/libvelox_core_ffi.so `
        --language kotlin `
        --out-dir client-android/app/src/main/java `
        --config crates/core-ffi/uniffi.toml
    if (-not $? -or $LASTEXITCODE -ne 0) { exit 1 }
} finally {
    Pop-Location
}
