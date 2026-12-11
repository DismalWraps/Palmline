@echo off
setlocal
title Palmline - Series X (Keyboard + Mouse)
set "PALMLINE_ROOT=%~dp0"
if "%PALMLINE_ROOT:~-1%"=="\" set "PALMLINE_ROOT=%PALMLINE_ROOT:~0,-1%"

if not exist "%PALMLINE_ROOT%\game-dir.txt" (
    echo ERROR: game-dir.txt not found!
    echo Please run 1-Select-Game-Folder.bat first to choose your game folder.
    pause
    exit /b 1
)

rem game-dir.txt is UTF-8 (written by 1-Select-Game-Folder.bat): read it with code page 65001, then restore.
set "PALMLINE_OLD_CP="
for /f "tokens=2 delims=:." %%c in ('chcp') do set /a "PALMLINE_OLD_CP=%%c"
chcp 65001 >nul
set /p "PALMLINE_GAME_DIR="<"%PALMLINE_ROOT%\game-dir.txt"
if defined PALMLINE_OLD_CP chcp %PALMLINE_OLD_CP% >nul
set "PALMLINE_GAME_DIR=%PALMLINE_GAME_DIR:"=%"
if "%PALMLINE_GAME_DIR:~-1%"=="\" set "PALMLINE_GAME_DIR=%PALMLINE_GAME_DIR:~0,-1%"
set "PALMLINE_GAME_EXE=%PALMLINE_GAME_DIR%\game_scarlett_master.exe"

if not exist "%PALMLINE_GAME_EXE%" (
    echo ERROR: game_scarlett_master.exe not found at:
    echo   %PALMLINE_GAME_EXE%
    echo Please re-run 1-Select-Game-Folder.bat and pick the correct folder.
    pause
    exit /b 1
)

if not exist "%PALMLINE_ROOT%\cache" mkdir "%PALMLINE_ROOT%\cache"
if not exist "%PALMLINE_ROOT%\data" mkdir "%PALMLINE_ROOT%\data"
if not exist "%PALMLINE_ROOT%\logs" mkdir "%PALMLINE_ROOT%\logs"
if not exist "%PALMLINE_ROOT%\mods" mkdir "%PALMLINE_ROOT%\mods"

set "PALMLINE_CACHE_DIR=%PALMLINE_ROOT%\cache"
set "PALMLINE_DATA_DIR=%PALMLINE_ROOT%\data"
set "PALMLINE_DLSS_PATH=%PALMLINE_ROOT%\bin\dlss"
set "PALMLINE_FSR_PATH=%PALMLINE_ROOT%\bin\fsr"
set "PALMLINE_SHADER_REPLACE=%PALMLINE_ROOT%\bin\shader-replace"
set "PALMLINE_CONTROLS=mnk"
set "PALMLINE_CONTROLS_INI=%PALMLINE_ROOT%\controls.ini"
set "PALMLINE_PROMPTS=keys"
set "PALMLINE_MOUSE_CAMERA=direct"
set "PALMLINE_KEYBOARD_DRIVING=1"
set "PALMLINE_VEHICLE_AUTO_CENTER=0"
set "PALMLINE_DISPLAY_MODE=borderless"
set "PALMLINE_PRELOAD_THREADS=high"

echo Starting Palmline (Series X, Keyboard + Mouse)...
echo Game:     %PALMLINE_GAME_DIR%
echo Mode:     Keyboard + Mouse (PC key prompts, direct 1:1 mouse, keyboard driving)
echo Data:     %PALMLINE_DATA_DIR%
echo Cache:    %PALMLINE_CACHE_DIR%
echo In-game:  F10 = Settings, F9 = Overlay, F7 = 1st-Person, Alt+Enter = Fullscreen
echo.

pushd "%PALMLINE_ROOT%"
powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "$log = Join-Path (Join-Path $env:PALMLINE_ROOT 'logs') ('palmline-seriesx-kbm-{0:yyyyMMdd-HHmmss}.log' -f (Get-Date)); Write-Host ('Log: ' + $log); & (Join-Path $env:PALMLINE_ROOT 'bin\palmline.exe') run $env:PALMLINE_GAME_EXE --console series-x --execute 2>&1 | Tee-Object -LiteralPath $log; exit $LASTEXITCODE"
set "RC=%ERRORLEVEL%"
popd
if not "%RC%"=="0" (
    echo.
    echo Palmline ended with code %RC%. Bundling the logs for a bug report:
    "%PALMLINE_ROOT%\bin\palmline.exe" zip-logs
    echo Attach the zip named above to your report. Review it for personal information first.
    pause
)
exit /b %RC%