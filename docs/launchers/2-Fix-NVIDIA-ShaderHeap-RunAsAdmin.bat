@echo off
setlocal
title Palmline - Step 2: NVIDIA Shader Heap back to default (Run as Administrator)
set "PALMLINE_ROOT=%~dp0"
if "%PALMLINE_ROOT:~-1%"=="\" set "PALMLINE_ROOT=%PALMLINE_ROOT:~0,-1%"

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
echo  STEP 2: NVIDIA shader heap back to the driver default for palmline.exe
echo ====================================================================
echo.
echo  Older copies of this file raised the heap to 1024 or 2048 MiB. On RTX 40
echo  cards a heap raised to 2048 MiB lost the device in every test run; the
echo  driver's default of 512 MiB is the size to keep. This removes palmline's
echo  NVIDIA profile, which brings the default back.
echo.
"%PALMLINE_ROOT%\bin\palmline.exe" nv-profile --remove
echo.
echo Verifying current status:
"%PALMLINE_ROOT%\bin\palmline.exe" nv-profile
echo.
echo Done! Now launch one of the Play .bat files normally (NOT as administrator).
echo.
pause