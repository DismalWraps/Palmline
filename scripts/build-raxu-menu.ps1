<#
.SYNOPSIS
Builds the built-in mod menu by Raxu (third_party\raxu-menu) and puts it into a package folder.

.DESCRIPTION
The menu is Palmline by Raxu (https://github.com/Raxu14/palmline), based on worldsmith by
worldsmithh (https://github.com/worldsmithh/WorldSmithTrainerVI), GPL-3.0-or-later with the
attribution term of its NOTICE.md. It is a cargo workspace of its own (third_party\raxu-menu\
UPSTREAM.md). This script runs `cargo build --release --locked` in it, with the paths of the
build machine remapped and the symbols stripped, and copies into -Out:

  raxu_menu.dll       the loader, which the runtime loads (apps\palmline\src\raxu_menu.rs)
  raxu_menu_core.dll  the menu, which the loader loads
  LICENSE, NOTICE.md  its licence and attribution term
  CREDITS.md          its credits

In a package these go into builtin\raxu-menu\ beside palmline.exe. The menu's lists of models are
no part of it (docs\modding.md, "The built-in mod menu by Raxu"). Windows with the MSVC toolchain
only: the menu is a Windows DLL.

.PARAMETER Out
The folder the files go to; made when missing. Default: target\raxu-menu\builtin\raxu-menu under
the repository.

.PARAMETER Target
Cargo's target folder for the build. Default: target\raxu-menu-build under the repository.

.PARAMETER Source
The menu's source. Default: third_party\raxu-menu under the repository.

.EXAMPLE
scripts\build-raxu-menu.ps1 -Out D:\package\builtin\raxu-menu
#>
param(
    [string]$Out = '',
    [string]$Target = '',
    [string]$Source = ''
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
if (-not $Source) { $Source = Join-Path $repo 'third_party\raxu-menu' }
if (-not $Target) { $Target = Join-Path $repo 'target\raxu-menu-build' }
if (-not $Out) { $Out = Join-Path $repo 'target\raxu-menu\builtin\raxu-menu' }
if (-not (Test-Path (Join-Path $Source 'Cargo.toml'))) { throw "no menu source in $Source" }
New-Item -ItemType Directory -Force $Target, $Out | Out-Null
$Source = (Resolve-Path $Source).Path
$Target = (Resolve-Path $Target).Path
$Out = (Resolve-Path $Out).Path

$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE '.rustup' }
# Flags given to cargo replace the rustflags of the menu's .cargo\config.toml, so its static C
# runtime is named again. The encoded form keeps paths with spaces whole (0x1F between flags).
$flags = @(
    '-C', 'target-feature=+crt-static',
    "--remap-path-prefix=$cargoHome=cargo",
    "--remap-path-prefix=$rustupHome=rustup",
    "--remap-path-prefix=$Source=raxu-menu",
    "--remap-path-prefix=$Target=target"
)
$names = 'CARGO_ENCODED_RUSTFLAGS', 'RUSTFLAGS', 'CARGO_TARGET_DIR', 'CARGO_PROFILE_RELEASE_STRIP', 'CARGO_PROFILE_RELEASE_DEBUG'
$saved = @{}
foreach ($n in $names) { $saved[$n] = [Environment]::GetEnvironmentVariable($n, 'Process') }
try {
    $env:RUSTFLAGS = $null
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1F
    $env:CARGO_TARGET_DIR = $Target
    $env:CARGO_PROFILE_RELEASE_STRIP = 'true'
    $env:CARGO_PROFILE_RELEASE_DEBUG = 'false'
    Push-Location $Source
    try {
        & cargo build --release --locked
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed (exit $LASTEXITCODE)" }
    } finally {
        Pop-Location
    }
} finally {
    foreach ($n in $names) { [Environment]::SetEnvironmentVariable($n, $saved[$n], 'Process') }
}

$release = Join-Path $Target 'release'
$files = @(
    @((Join-Path $release 'raxu_menu.dll'), 'raxu_menu.dll'),
    @((Join-Path $release 'raxu_menu_core.dll'), 'raxu_menu_core.dll'),
    @((Join-Path $Source 'LICENSE'), 'LICENSE'),
    @((Join-Path $Source 'NOTICE.md'), 'NOTICE.md'),
    @((Join-Path $Source 'assets\CREDITS.md'), 'CREDITS.md')
)
foreach ($f in $files) {
    if (-not (Test-Path $f[0])) { throw "missing after the build: $($f[0])" }
    Copy-Item -LiteralPath $f[0] -Destination (Join-Path $Out $f[1]) -Force
}
foreach ($f in $files) {
    $p = Join-Path $Out $f[1]
    '{0,-20} {1}' -f $f[1], (Get-FileHash $p -Algorithm SHA256).Hash
}
"Mod menu by Raxu built into $Out"
