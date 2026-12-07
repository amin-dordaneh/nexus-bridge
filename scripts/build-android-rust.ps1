<#
.SYNOPSIS
    Cross-compiles crates/android-ffi for Android (arm64-v8a) and generates UniFFI Kotlin bindings.
#>
$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $RepoRoot

try {
    $AndroidHome = if ($env:ANDROID_HOME) { $env:ANDROID_HOME } elseif ($env:ANDROID_SDK_ROOT) { $env:ANDROID_SDK_ROOT } else { "D:\Android\Sdk" }
    $NdkRoot = Get-ChildItem (Join-Path $AndroidHome "ndk") -Directory | Sort-Object Name -Descending | Select-Object -First 1
    if (-not $NdkRoot) {
        throw "No Android NDK found under $AndroidHome\ndk"
    }

    $HostTag = "windows-x86_64"
    $ToolchainBin = Join-Path $NdkRoot.FullName "toolchains\llvm\prebuilt\$HostTag\bin"
    $ClangExe = Join-Path $ToolchainBin "clang.exe"
    $Clang = Join-Path $ToolchainBin "aarch64-linux-android28-clang.cmd"
    $Ar = Join-Path $ToolchainBin "llvm-ar.exe"

    if (-not (Test-Path $ClangExe)) {
        throw "NDK clang.exe not found at $ClangExe"
    }

    $JniOut = Join-Path $RepoRoot "apps\android\app\src\main\jniLibs\arm64-v8a"
    $KtOut  = Join-Path $RepoRoot "apps\android\app\src\main\java"
    New-Item -ItemType Directory -Force -Path $JniOut | Out-Null
    New-Item -ItemType Directory -Force -Path $KtOut  | Out-Null

    if (Get-Command cargo-ndk -ErrorAction SilentlyContinue) {
        Write-Host "Building with cargo-ndk (arm64-v8a)..."
        cargo ndk -t arm64-v8a -p 28 -o (Join-Path $RepoRoot "apps\android\app\src\main\jniLibs") build --release -p nexus-android-ffi
    } else {
        Write-Host "Building with NDK toolchain ($($NdkRoot.Name))..."
        $env:CC_aarch64_linux_android = $Clang
        $env:CXX_aarch64_linux_android = (Join-Path $ToolchainBin "aarch64-linux-android28-clang++.cmd")
        $env:AR_aarch64_linux_android = $Ar
        $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = $ClangExe
        $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS = "-C link-arg=--target=aarch64-linux-android28"
        cargo build --release --target aarch64-linux-android -p nexus-android-ffi
    }

    if ($LASTEXITCODE -ne 0) {
        throw "Rust Android cross-compilation failed"
    }

    $SoSrc = Join-Path $RepoRoot "target\aarch64-linux-android\release\libnexus_android_ffi.so"
    Copy-Item $SoSrc (Join-Path $JniOut "libnexus_android_ffi.so") -Force
    Write-Host "Copied libnexus_android_ffi.so -> $JniOut"

    Write-Host "Generating UniFFI Kotlin bindings..."
    cargo run -p nexus-android-ffi --bin uniffi-bindgen -- generate `
        --library $SoSrc `
        --language kotlin `
        --out-dir $KtOut

    if ($LASTEXITCODE -ne 0) {
        throw "UniFFI Kotlin binding generation failed"
    }

    Write-Host "Android Rust FFI build & Kotlin bindings complete!"
}
finally {
    Pop-Location
}
