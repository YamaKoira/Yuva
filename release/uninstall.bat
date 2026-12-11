
@echo off
setlocal
title Yuva Uninstaller

set "INSTALL_DIR=%ProgramFiles%\Yuva"
set "CAPS=Software\Yuva\Capabilities"

:: Request administrator privileges.
net session >nul 2>&1
if errorlevel 1 (
    powershell -NoProfile -Command "Start-Process -FilePath '%ComSpec%' -ArgumentList '/c """"%~f0""""' -Verb RunAs"
    exit /b
)

if not exist "%INSTALL_DIR%\yuva.exe" (
    echo Yuva installation was not found.
    pause
    exit /b 1
)

:: tasklist's default table has PID and memory columns, so an exact-line
:: match never finds the process. CSV makes the exe name a stable first field.
set "YUVA_RUNNING="
for /f "tokens=1 delims=," %%A in ('tasklist /FI "IMAGENAME eq yuva.exe" /FO CSV /NH') do (
    if /I "%%~A"=="yuva.exe" set "YUVA_RUNNING=1"
)
if defined YUVA_RUNNING (
    echo Please close Yuva before uninstalling.
    pause
    exit /b 1
)

echo.
echo This will remove Yuva from:
echo %INSTALL_DIR%
echo.
choice /C YN /M "Uninstall Yuva"
if errorlevel 2 exit /b 0

:: Remove the application registration.
reg delete "HKLM\Software\RegisteredApplications" /v Yuva /f >nul 2>&1
reg delete "HKLM\Software\Yuva" /f >nul 2>&1

for %%E in (png apng jpg jpeg jpe jfif gif webp bmp tif tiff ico tga qoi) do call :unregister "%%E"
for %%E in (mp3 flac wav ogg oga opus m4a aac wma aiff aif ape wv mka) do call :unregister_audio "%%E"
for %%E in (mp4 mkv webm mov avi m4v wmv flv ts mts m2ts mpg mpeg ogv 3gp) do call :unregister_video "%%E"

reg delete "HKLM\Software\Classes\Applications\yuva.exe" /f >nul 2>&1

del /f /q "%ProgramData%\Microsoft\Windows\Start Menu\Programs\Yuva.lnk" >nul 2>&1

:: Use a separate process to remove the installation directory,
:: including this running script.
set "CLEANUP=%TEMP%\YuvaCleanup-%RANDOM%.bat"
(
    echo @echo off
    echo timeout /t 2 /nobreak ^>nul
    echo del /f /q "%INSTALL_DIR%\yuva.exe"
    echo del /f /q "%INSTALL_DIR%\libmpv-2.dll"
    echo del /f /q "%INSTALL_DIR%\install.bat"
    echo del /f /q "%INSTALL_DIR%\uninstall.bat"
    echo cd /d "%TEMP%"
    echo rmdir "%INSTALL_DIR%" 2^>nul
    echo del /f /q "%%~f0"
) > "%CLEANUP%"

start "" /b "%ComSpec%" /c ""%CLEANUP%""

echo.
echo Yuva has been unregistered and removal has started.
echo.
exit /b 0

:unregister
set "PROGID=Yuva.Image.%~1"
goto unregister_body

:unregister_audio
set "PROGID=Yuva.Audio.%~1"
goto unregister_body

:unregister_video
set "PROGID=Yuva.Video.%~1"
goto unregister_body

:unregister_body
set "EXT=%~1"
reg delete "HKLM\Software\Classes\%PROGID%" /f >nul 2>&1
reg delete "HKLM\Software\Classes\.%EXT%\OpenWithProgids" /v "%PROGID%" /f >nul 2>&1
exit /b 0
