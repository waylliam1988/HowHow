#Requires -Version 5.1
[CmdletBinding()]
param(
    [string]$ToolsDir,
    [ValidateNotNullOrEmpty()]
    [string]$OutputDir = 'release',
    [switch]$Offline
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot

if ($PSBoundParameters.ContainsKey('ToolsDir') -and [string]::IsNullOrWhiteSpace($ToolsDir)) {
    throw '-ToolsDir must name a portable toolchain directory.'
}
if (-not $ToolsDir) {
    $ToolsDir = $env:HOWHOW_TOOLS_DIR
}
if ([string]::IsNullOrWhiteSpace($ToolsDir)) {
    $localToolsDir = Join-Path $repo 'desktop-build'
    $ToolsDir = if (Test-Path -LiteralPath $localToolsDir -PathType Container) { $localToolsDir }
}
if ($ToolsDir) {
    $ToolsDir = (Resolve-Path -LiteralPath $ToolsDir).ProviderPath
}

$rustup = Get-Command rustup.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
$rustupPath = if ($rustup) { $rustup.Source } else { Join-Path $env:USERPROFILE '.cargo\bin\rustup.exe' }
if (-not (Test-Path -LiteralPath $rustupPath -PathType Leaf)) {
    throw 'Install Rust through rustup to build HowHow Desktop.'
}

$target = 'x86_64-pc-windows-msvc'
$toolchain = "stable-$target"
$buildEnvironment = @{
    CARGO_ENCODED_RUSTFLAGS = "-C$([char]31)target-feature=+crt-static"
}

if ($ToolsDir) {
    $llvm = @(Get-ChildItem -LiteralPath $ToolsDir -Directory -Filter 'llvm-mingw-*')
    if ($llvm.Count -ne 1) {
        throw "Expected one llvm-mingw-* directory in $ToolsDir."
    }
    $bin = Join-Path $llvm[0].FullName 'bin'
    $sdk = Join-Path $ToolsDir 'sdk\xwin'
    $include = @('crt\include', 'sdk\include\ucrt', 'sdk\include\shared', 'sdk\include\um', 'sdk\include\winrt') |
        ForEach-Object { Join-Path $sdk $_ }
    $lib = @('crt\lib\x86_64', 'sdk\lib\ucrt\x86_64', 'sdk\lib\um\x86_64') |
        ForEach-Object { Join-Path $sdk $_ }

    $sysroot = & $rustupPath run $toolchain rustc --print sysroot
    if ($LASTEXITCODE -ne 0) {
        throw "Install the Rust toolchain with: rustup toolchain install $toolchain"
    }
    $linker = Join-Path $sysroot "lib\rustlib\$target\bin\rust-lld.exe"
    $clang = Join-Path $bin 'clang-cl.exe'
    $rc = Join-Path $bin 'llvm-rc.exe'
    $ar = Join-Path $bin 'llvm-lib.exe'
    foreach ($path in $include + $lib + @($linker, $clang, $rc, $ar)) {
        if (-not (Test-Path -LiteralPath $path)) {
            throw "Missing portable build dependency: $path"
        }
    }

    $buildEnvironment.Path = "$bin;$env:Path"
    $buildEnvironment.INCLUDE = $include -join ';'
    $buildEnvironment.LIB = $lib -join ';'
    $buildEnvironment.LIBPATH = $buildEnvironment.LIB
    $buildEnvironment.CC = $clang
    $buildEnvironment.CXX = $clang
    $buildEnvironment.CFLAGS = "--target=$target --no-default-config"
    $buildEnvironment.CXXFLAGS = $buildEnvironment.CFLAGS
    $buildEnvironment.AR = $ar
    $buildEnvironment.RC = $rc
    $buildEnvironment.CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = $linker
    Write-Host "Using portable desktop tools in $ToolsDir"
} else {
    Write-Host 'Using the system MSVC Build Tools and Windows SDK.'
}

$previousEnvironment = @{}
Push-Location -LiteralPath $repo
try {
    foreach ($key in $buildEnvironment.Keys) {
        $previousEnvironment[$key] = [Environment]::GetEnvironmentVariable($key, 'Process')
        [Environment]::SetEnvironmentVariable($key, $buildEnvironment[$key], 'Process')
    }
    $targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repo 'target' }
    $cargoArgs = @('build', '--locked', '--release', '--target', $target, '--target-dir', $targetDir, '-p', 'howhow-desktop')
    if ($Offline) {
        $cargoArgs += '--offline'
    }
    & $rustupPath run $toolchain cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) {
        throw "Desktop build failed with exit code $LASTEXITCODE."
    }

    $binary = Join-Path $targetDir "$target\release\howhow-desktop.exe"
    $output = (New-Item -ItemType Directory -Path $OutputDir -Force).FullName
    $exe = Join-Path $output 'HowHow.exe'
    $staged = Join-Path $output ("HowHow." + [guid]::NewGuid().ToString('N') + '.tmp')
    try {
        Copy-Item -LiteralPath $binary -Destination $staged
        if (Test-Path -LiteralPath $exe) {
            [IO.File]::Replace($staged, $exe, [NullString]::Value)
        } else {
            [IO.File]::Move($staged, $exe)
        }
    } finally {
        if (Test-Path -LiteralPath $staged) {
            Remove-Item -LiteralPath $staged
        }
    }
    Write-Host "Built $exe"
} finally {
    foreach ($key in $previousEnvironment.Keys) {
        $value = $previousEnvironment[$key]
        if ($null -eq $value) { $value = [NullString]::Value }
        [Environment]::SetEnvironmentVariable($key, $value, 'Process')
    }
    Pop-Location
}
