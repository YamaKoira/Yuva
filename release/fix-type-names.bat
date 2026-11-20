@echo off
setlocal
title Yuva - Fix file type names

:: Request administrator privileges.
net session >nul 2>&1
if errorlevel 1 (
    powershell -NoProfile -Command "Start-Process -FilePath '%ComSpec%' -ArgumentList '/c """"%~f0""""' -Verb RunAs"
    exit /b
)

echo This restores the normal type names ("JPG File", "PNG File", ...)
echo that Explorer shows in the Type column, instead of "Yuva jpg image".
echo Your file associations and Yuva itself are left untouched.
echo.

call :fix png  "PNG File"
call :fix jpg  "JPG File"
call :fix jpeg "JPEG File"
call :fix gif  "GIF File"
call :fix webp "WEBP File"

echo.
echo Done. Explorer may need a restart to refresh its Type column.
choice /C YN /M "Restart Explorer now (taskbar will flicker briefly)"
if errorlevel 2 goto end

taskkill /f /im explorer.exe >nul 2>&1
start "" explorer.exe

:end
echo.
pause
exit /b 0

:fix
reg query "HKLM\Software\Classes\Yuva.Image.%~1" >nul 2>&1
if errorlevel 1 (
    echo   .%~1: not registered, skipped
    exit /b 0
)
reg add "HKLM\Software\Classes\Yuva.Image.%~1" /ve /t REG_SZ /d "%~2" /f >nul
echo   .%~1: now "%~2"
exit /b 0
