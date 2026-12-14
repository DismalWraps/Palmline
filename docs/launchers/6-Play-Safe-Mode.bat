@echo off
setlocal
title Palmline - Safe Mode (Crash Recovery)
set "PALMLINE_ROOT=%~dp0"
if "%PALMLINE_ROOT:~-1%"=="\" set "PALMLINE_ROOT=%PALMLINE_ROOT:~0,-1%"

if not exist "%PALMLINE_ROOT%\game-dir.txt" (
    echo ERROR: game-dir.txt not found!
    echo Please run 1-Select-Game-Folder.bat first to choose your game folder.
    pause
    exit /b 1
)

set /p "PALMLINE_GAME_DIR="<"%PALMLINE_ROOT%\game-dir.txt"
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

if not exist "%PALMLINE_ROOT%\data" mkdir "%PALMLINE_ROOT%\data"
if not exist "%PALMLINE_ROOT%\logs" mkdir "%PALMLINE_ROOT%\logs"

if not defined PALMLINE_DATA_DIR set "PALMLINE_DATA_DIR=%PALMLINE_ROOT%\data"
set "PALMLINE_DLSS_PATH=%PALMLINE_ROOT%\bin\dlss"
set "PALMLINE_FSR_PATH=%PALMLINE_ROOT%\bin\fsr"
set "PALMLINE_SHADER_REPLACE=%PALMLINE_ROOT%\bin\shader-replace"
set "PALMLINE_DISPLAY_MODE=borderless"
set "PALMLINE_PRELOAD_THREADS=high"

rem Safe Mode suppresses palmline's mod loader and MFG Unlocker loader, not
rem every third-party DLL Windows can load: a winmm.dll proxy beside
rem palmline.exe can still be loaded by NVIDIA's API even with the mod loader
rem off. Remove that file if it is the suspect.
rem palmline also writes a crash marker before it starts the title; a forced
rem termination makes the next start of the same executable try Safe Mode
rem once. An updated executable clears the stale marker.
echo Starting Palmline normally first. If it exits with an error, it is started
echo once more in Safe Mode (no mods, no MFG Unlocker, no frame generation,
echo windowed, a separate pipeline cache, conservative budgets).
echo Game:     %PALMLINE_GAME_DIR%
echo Data:     %PALMLINE_DATA_DIR%
if defined PALMLINE_CACHE_DIR goto :palmline_show_cache
echo Cache:    resolved by palmline.exe; see logs\play.log
goto :palmline_cache_shown
:palmline_show_cache
echo Cache:    %PALMLINE_CACHE_DIR%
:palmline_cache_shown
echo Logs:     %PALMLINE_ROOT%\logs
echo.

pushd "%PALMLINE_ROOT%"
powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "$log = Join-Path (Join-Path $env:PALMLINE_ROOT 'logs') ('palmline-recovery-first-{0:yyyyMMdd-HHmmss}.log' -f (Get-Date)); Write-Host ('Log: ' + $log); & (Join-Path $env:PALMLINE_ROOT 'bin\palmline.exe') run $env:PALMLINE_GAME_EXE --execute 2>&1 | ForEach-Object { $_.ToString() } | Tee-Object -FilePath $log; exit $LASTEXITCODE"
set "RC=%ERRORLEVEL%"
popd

if "%RC%"=="0" goto done

echo.
echo Palmline exited with %RC%. Relaunching once in Safe Mode...
echo Use the SAFE MODE lines at the top of the log for the report.
echo.
set "PALMLINE_SAFE_MODE=1"
pushd "%PALMLINE_ROOT%"
powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "$log = Join-Path (Join-Path $env:PALMLINE_ROOT 'logs') ('palmline-recovery-safe-{0:yyyyMMdd-HHmmss}.log' -f (Get-Date)); Write-Host ('Safe Mode log: ' + $log); & (Join-Path $env:PALMLINE_ROOT 'bin\palmline.exe') run $env:PALMLINE_GAME_EXE --execute 2>&1 | ForEach-Object { $_.ToString() } | Tee-Object -FilePath $log; exit $LASTEXITCODE"
set "RC=%ERRORLEVEL%"
popd

if not "%RC%"=="0" (
    echo.
    echo Safe Mode also exited with %RC%.
    echo Logs are in: %PALMLINE_ROOT%\logs
    echo Report the first SAFE MODE lines and the crash address from:
    echo   %PALMLINE_DATA_DIR%\7952987A\crashes.log
    echo or run: bin\palmline.exe zip-logs
)

:done
if not "%RC%"=="0" pause
exit /b %RC%
