<#
.SYNOPSIS
Builds Palmline's built-in mods (mods\*) and puts each into a package's mods folder.

.DESCRIPTION
Each folder under mods\ with a mod.toml is an SDK mod of the package: lightbar, open-interiors,
flying-cars, speedometer. This script runs `cargo build --release --locked` for them, with the paths of the
build machine remapped and the symbols stripped, and copies into -Out\<id>\:

  <entry>.dll         the mod, as mod.toml's `entry` names it
  mod.toml            its manifest (settings, actions, licence, source)
  LICENSE, NOTICE.md  its licence and where it comes from
  src\                its source (Palmline loads no mod without its source)

Nothing else in -Out\<id>\ is touched: the settings a player chose (settings.toml) stay. Every
built-in mod but the dashboard (speedometer) is off until switched on in F1 > Mod settings. Windows with the MSVC toolchain.

.PARAMETER Out
The package's mods folder; made when missing. Default: target\builtin-mods\mods under the
repository.

.PARAMETER Target
Cargo's target folder for the build. Default: target\builtin-mods-build under the repository.

.EXAMPLE
scripts\build-builtin-mods.ps1 -Out D:\package\mods
#>
param(
    [string]$Out = '',
    [string]$Target = ''
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
if (-not $Target) { $Target = Join-Path $repo 'target\builtin-mods-build' }
if (-not $Out) { $Out = Join-Path $repo 'target\builtin-mods\mods' }
New-Item -ItemType Directory -Force $Target, $Out | Out-Null
$Target = (Resolve-Path $Target).Path
$Out = (Resolve-Path $Out).Path

# The mods: every mods\<id>\ with a mod.toml and a Cargo.toml; the package name from Cargo.toml,
# the DLL from mod.toml's entry.
$mods = @()
foreach ($dir in Get-ChildItem (Join-Path $repo 'mods') -Directory) {
    $manifest = Join-Path $dir.FullName 'mod.toml'
    $cargo = Join-Path $dir.FullName 'Cargo.toml'
    if (-not ((Test-Path $manifest) -and (Test-Path $cargo))) { continue }
    $id = (Select-String -Path $manifest -Pattern '^id\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
    $entry = (Select-String -Path $manifest -Pattern '^entry\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
    $package = (Select-String -Path $cargo -Pattern '^name\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
    if ($id -ne $dir.Name) { throw "mods\$($dir.Name): its mod.toml says id = $id" }
    $mods += [pscustomobject]@{ Id = $id; Entry = $entry; Package = $package; Dir = $dir.FullName }
}
if (-not $mods) { throw 'no built-in mods under mods\' }

$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE '.rustup' }
$flags = @(
    "--remap-path-prefix=$cargoHome=cargo",
    "--remap-path-prefix=$rustupHome=rustup",
    "--remap-path-prefix=$repo=palmline",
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
    Push-Location $repo
    try {
        $packages = @(); foreach ($m in $mods) { $packages += '-p'; $packages += $m.Package }
        # cargo writes its progress to stderr; that is no error here.
        $ErrorActionPreference = 'Continue'
        & cargo build --release --locked @packages
        $code = $LASTEXITCODE
        $ErrorActionPreference = 'Stop'
        if ($code -ne 0) { throw "cargo build failed (exit $code)" }
    } finally {
        Pop-Location
    }
} finally {
    foreach ($n in $names) { [Environment]::SetEnvironmentVariable($n, $saved[$n], 'Process') }
}

foreach ($m in $mods) {
    $to = Join-Path $Out $m.Id
    New-Item -ItemType Directory -Force $to | Out-Null
    $dll = Join-Path $Target "release\$($m.Entry)"
    if (-not (Test-Path $dll)) { throw "missing after the build: $dll" }
    Copy-Item -LiteralPath $dll -Destination (Join-Path $to $m.Entry) -Force
    foreach ($f in 'mod.toml', 'LICENSE', 'NOTICE.md') { Copy-Item -LiteralPath (Join-Path $m.Dir $f) -Destination (Join-Path $to $f) -Force }
    $src = Join-Path $to 'src'
    if (Test-Path $src) { Remove-Item $src -Recurse -Force }
    Copy-Item -LiteralPath (Join-Path $m.Dir 'src') -Destination $src -Recurse -Force
    Copy-Item -LiteralPath (Join-Path $m.Dir 'Cargo.toml') -Destination (Join-Path $src 'Cargo.toml') -Force
    '{0,-16} {1,-22} {2}' -f $m.Id, $m.Entry, (Get-FileHash (Join-Path $to $m.Entry) -Algorithm SHA256).Hash
}
"Built-in mods built into $Out"
