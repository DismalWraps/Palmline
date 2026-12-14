@echo off
setlocal
title Palmline - Optional: exclude the pipeline cache from Windows Defender (Run as Administrator)
set "PALMLINE_ROOT=%~dp0"
if "%PALMLINE_ROOT:~-1%"=="\" set "PALMLINE_ROOT=%PALMLINE_ROOT:~0,-1%"
rem game-dir.txt (written by 1-Select-Game-Folder.bat) and palmline.exe's output are UTF-8: read both with
rem code page 65001, then restore, so a non-ASCII game folder or pipeline cache path is not mangled.
set "PALMLINE_OLD_CP="
for /f "tokens=2 delims=:." %%c in ('chcp') do set /a "PALMLINE_OLD_CP=%%c"
chcp 65001 >nul
if not defined PALMLINE_GAME_DIR if exist "%PALMLINE_ROOT%\game-dir.txt" set /p "PALMLINE_GAME_DIR="<"%PALMLINE_ROOT%\game-dir.txt"
set "PALMLINE_GAME_DIR=%PALMLINE_GAME_DIR:"=%"
if not defined PALMLINE_DATA_DIR if exist "%PALMLINE_ROOT%\data" set "PALMLINE_DATA_DIR=%PALMLINE_ROOT%\data"
rem PIPELINES is shown with delayed expansion and read by PowerShell from its environment, never
rem pasted into a command line: a folder name with spaces, quotes or command characters stays one path.
rem Ask palmline.exe to resolve the active pipeline folder (`PALMLINE_PIPELINE_CACHE_DIR`, settings.ini
rem `pipeline_cache_dir`, `PALMLINE_CACHE_DIR`, junctions, and read-only fallback).
set "PIPELINES="
for /f "delims=" %%A in ('"%PALMLINE_ROOT%\bin\palmline.exe" config --get pipelines 2^>nul') do set "PIPELINES=%%A"
if defined PALMLINE_OLD_CP chcp %PALMLINE_OLD_CP% >nul
if not defined PIPELINES (
    echo ERROR: Could not resolve Palmline's pipeline cache directory.
    echo Check that "%PALMLINE_ROOT%\bin\palmline.exe" exists and that the configured paths are valid.
    pause
    exit /b 1
)
if /i "%PIPELINES:~0,8%"=="\\?\UNC\" set "PIPELINES=\\%PIPELINES:~8%"
if /i "%PIPELINES:~0,4%"=="\\?\" set "PIPELINES=%PIPELINES:~4%"
if not exist "%PIPELINES%" (
    echo ERROR: Pipeline cache folder not found:
    setlocal EnableDelayedExpansion
    echo(  !PIPELINES!
    endlocal
    echo Launch Palmline once normally before adding a Defender exclusion.
    pause
    exit /b 1
)

net session >nul 2>&1
if errorlevel 1 (
    echo ====================================================================
    echo  ERROR: Please right-click this file and choose:
    echo         "Run as administrator"
    echo ====================================================================
    echo.
    pause
    exit /b 1
)

echo ====================================================================
echo  OPTIONAL: Windows Defender exclusion for the compiled pipeline cache
echo ====================================================================
echo.
echo  The first start writes about 75,000 small files (2.5 GB) to:
setlocal EnableDelayedExpansion
echo(   !PIPELINES!
endlocal
echo  Defender's real-time protection scans each one. Measured on a
echo  6-core PC it used about 4.5%% of all processor time during that
echo  first compilation, so expect a few percent at most.
echo.
echo  Only this one folder is excluded. It holds compiled shader data,
echo  no programs.
echo.
echo    [1] Add the exclusion
echo    [2] Remove the exclusion
echo    [3] Cancel
echo.
choice /c 123 /n /m "Press 1, 2 or 3: "
if errorlevel 3 exit /b 0
if errorlevel 2 (
    powershell -NoProfile -Command "Remove-MpPreference -ExclusionPath $env:PIPELINES"
    echo Removed.
) else (
    powershell -NoProfile -Command "Add-MpPreference -ExclusionPath $env:PIPELINES"
    echo Added.
)
echo.
pause
