<#
.SYNOPSIS
Builds Palmline and puts a ready program folder together, in one go.
.DESCRIPTION
1. builds palmline.exe and the replacement shaders (cargo build --release);
2. builds the built-in mod menu (scripts\build-raxu-menu.ps1) and the built-in mods
   (scripts\build-builtin-mods.ps1: mods\<id>\, each off until switched on in F1);
3. downloads Microsoft's Agility SDK 1.620.2 from NuGet once and takes its D3D12Core.dll;
4. copies everything into -Out: palmline.exe, shader-replace\, builtin\raxu-menu\, D3D12\.
Run it from anywhere; it finds the repository by its own place.
.PARAMETER Out
The program folder to make or update. Default: Palmline in your user folder.
.EXAMPLE
powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1
.EXAMPLE
powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1 -Out D:\Palmline
#>
param([string]$Out = (Join-Path $HOME 'Palmline'))
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
$agility = '1.620.2'

function Step($n, $text) { Write-Host ''; Write-Host "[$n/4] $text" -ForegroundColor Cyan }
function Fail($text) { Write-Host ''; Write-Host $text -ForegroundColor Red; exit 1 }

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Fail 'cargo was not found. Install Rust from https://rustup.rs, then open a NEW PowerShell window and run this again.'
}
if ($repo -match ' ') {
    Write-Host "Note: the repository's path has a space in it ($repo); if the build fails, move it to a path without spaces." -ForegroundColor Yellow
}

Step 1 'Building palmline.exe and the replacement shaders (the first time takes a while)'
Push-Location $repo
try {
    # cargo writes its progress to stderr; that is no error here.
    $ErrorActionPreference = 'Continue'
    cargo build --release --locked -p palmline
    if ($LASTEXITCODE -ne 0) { Fail 'The build failed (see above). Is "Desktop development with C++" of the Visual Studio Build Tools installed?' }
} finally { Pop-Location; $ErrorActionPreference = 'Stop' }
$exe = Join-Path $repo 'target\release\palmline.exe'
$shaders = Join-Path $repo 'target\shader-replace'
if (-not (Test-Path $exe)) { Fail "No $exe after the build." }

New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path

Step 2 'Building the mod menu (F2) and the built-in mods'
$ErrorActionPreference = 'Continue'
& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'build-raxu-menu.ps1') -Out (Join-Path $Out 'builtin\raxu-menu')
if ($LASTEXITCODE -ne 0) { Fail 'The mod menu did not build (see above).' }
& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'build-builtin-mods.ps1') -Out (Join-Path $Out 'mods')
if ($LASTEXITCODE -ne 0) { Fail 'The built-in mods did not build (see above).' }
$ErrorActionPreference = 'Stop'

Step 3 "Microsoft's Agility SDK $agility (D3D12Core.dll)"
$d3d12 = Join-Path $Out 'D3D12'
$core = Join-Path $d3d12 'D3D12Core.dll'
if ((Test-Path $core) -and ((Get-Item $core).VersionInfo.FileVersion -like "$agility.*")) {
    Write-Host "already there: $core"
} else {
    $tmp = Join-Path ([IO.Path]::GetTempPath()) "palmline-agility-$agility"
    $zip = "$tmp.zip"
    Write-Host "downloading https://www.nuget.org/api/v2/package/Microsoft.Direct3D.D3D12/$agility"
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    Invoke-WebRequest "https://www.nuget.org/api/v2/package/Microsoft.Direct3D.D3D12/$agility" -OutFile $zip -UseBasicParsing
    if (Test-Path $tmp) { Remove-Item $tmp -Recurse -Force }
    Expand-Archive $zip $tmp -Force
    New-Item -ItemType Directory -Force $d3d12 | Out-Null
    Copy-Item (Join-Path $tmp 'build\native\bin\x64\D3D12Core.dll') $d3d12 -Force
    $licence = Get-ChildItem $tmp -File | Where-Object { $_.Name -match '^LICENSE' } | Select-Object -First 1
    if ($licence) { Copy-Item $licence.FullName (Join-Path $Out 'LICENSE-Microsoft-Agility-SDK.txt') -Force }
    Remove-Item $tmp -Recurse -Force
    Remove-Item $zip -Force
}

Step 4 "Copying into $Out"
Copy-Item $exe $Out -Force
# (The runtime beside the built program too: a launcher that starts target\release\palmline.exe
# of this checkout needs it there. Without it Windows' own Direct3D 12 is taken, which before
# Windows 11 24H2 has no enhanced barriers, and no card can run palmline: exit 78.)
$builtD3d12 = Join-Path (Split-Path $exe) 'D3D12'
New-Item -ItemType Directory -Force $builtD3d12 | Out-Null
Copy-Item $core $builtD3d12 -Force
# (The mod menu (F2) and the built-in mods beside it as well: without builtin\raxu-menu\ there
# F2 opened Palmline's own mod menu instead of the menu by Raxu.)
$built = Split-Path $exe
$builtMenu = Join-Path $built 'builtin\raxu-menu'
New-Item -ItemType Directory -Force $builtMenu | Out-Null
Copy-Item (Join-Path $Out 'builtin\raxu-menu\*') $builtMenu -Recurse -Force
$builtMods = Join-Path $built 'mods'
New-Item -ItemType Directory -Force $builtMods | Out-Null
Copy-Item (Join-Path $Out 'mods\*') $builtMods -Recurse -Force
$shaderOut = Join-Path $Out 'shader-replace'
if (Test-Path $shaderOut) { Remove-Item $shaderOut -Recurse -Force }
if (Test-Path $shaders) { Copy-Item $shaders $shaderOut -Recurse -Force }
foreach ($f in 'LICENSE', 'NOTICE.md') { Copy-Item (Join-Path $repo $f) $Out -Force }

Write-Host ''
Write-Host "Done: $Out" -ForegroundColor Green
Write-Host 'Next (once):'
Write-Host "  cd `"$Out`""
Write-Host '  .\palmline.exe shaders "<game folder>"'
Write-Host '  .\palmline.exe warm'
Write-Host 'Then, every time:'
Write-Host '  .\palmline.exe run "<game folder>\game_scarlett_master.exe" --execute'
