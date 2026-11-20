
@echo off
setlocal
title Yuva Installer

set "INSTALL_DIR=%ProgramFiles%\Yuva"
set "SOURCE_DIR=%~dp0"
set "SOURCE_EXE=%SOURCE_DIR%Yuva.exe"

:: Request administrator privileges.
net session >nul 2>&1
if errorlevel 1 (
    powershell -NoProfile -Command "Start-Process -FilePath '%ComSpec%' -ArgumentList '/c """"%~f0""""' -Verb RunAs"
    exit /b
)

if not exist "%SOURCE_EXE%" (
    echo ERROR: yuva.exe must be beside install.bat.
    pause
    exit /b 1
)

tasklist /FI "IMAGENAME eq yuva.exe" /NH | findstr /I /X "yuva.exe" >nul
if not errorlevel 1 (
    echo Please close yuva before installing or upgrading.
    pause
    exit /b 1
)

if not exist "%INSTALL_DIR%" (
    mkdir "%INSTALL_DIR%"
    if errorlevel 1 goto failed
)

copy /Y "%SOURCE_EXE%" "%INSTALL_DIR%\yuva.exe" >nul
if errorlevel 1 goto failed

copy /Y "%SOURCE_DIR%install.bat" "%INSTALL_DIR%\install.bat" >nul
if errorlevel 1 goto failed

if exist "%SOURCE_DIR%uninstall.bat" (
    copy /Y "%SOURCE_DIR%uninstall.bat" "%INSTALL_DIR%\uninstall.bat" >nul
    if errorlevel 1 goto failed
)

:: Register Yuva's application capabilities.
set "CAPS=Software\Yuva\Capabilities"
reg add "HKLM\%CAPS%" /v ApplicationName /t REG_SZ /d "Yuva" /f >nul
reg add "HKLM\%CAPS%" /v ApplicationDescription /t REG_SZ /d "Yuva image viewer" /f >nul
reg add "HKLM\%CAPS%" /v ApplicationIcon /t REG_SZ /d "%INSTALL_DIR%\yuva.exe,0" /f >nul

:: Register each supported image format.
:: Second argument is the name Explorer shows in the "Type" column.
:: These match Windows' own names so sorting/grouping stays unchanged.
call :register png  "PNG File"
call :register jpg  "JPG File"
call :register jpeg "JPEG File"
call :register gif  "GIF File"
call :register webp "WEBP File"
call :register apng "APNG File"
call :register jpe  "JPE File"
call :register jfif "JFIF File"
call :register bmp  "BMP File"
call :register tif  "TIF File"
call :register tiff "TIFF File"
call :register ico  "ICO File"
call :register tga  "TGA File"
call :register qoi  "QOI File"

:: Let the "Open with" list launch Yuva properly.
reg add "HKLM\Software\Classes\Applications\yuva.exe" /v FriendlyAppName /t REG_SZ /d "Yuva" /f >nul
reg add "HKLM\Software\Classes\Applications\yuva.exe\shell\open\command" /ve /t REG_SZ /d "\"%INSTALL_DIR%\yuva.exe\" \"%%1\"" /f >nul

:: Advertise Yuva to Windows' default-app interface.
reg add "HKLM\Software\RegisteredApplications" /v Yuva /t REG_SZ /d "%CAPS%" /f >nul

:: Create Start Menu shortcut.
powershell -NoProfile -ExecutionPolicy Bypass -Command ^
 "$s=(New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path $env:ProgramData 'Microsoft\Windows\Start Menu\Programs\Yuva.lnk')); $s.TargetPath='%INSTALL_DIR%\yuva.exe'; $s.WorkingDirectory='%INSTALL_DIR%'; $s.Description='yuva image viewer'; $s.IconLocation='%INSTALL_DIR%\yuva.exe,0'; $s.Save()"

if errorlevel 1 goto failed

echo.
echo Yuva was installed successfully.
echo Open Start and search for Yuva.
echo To select it as your default viewer, open Windows Default apps settings.
echo.
pause
exit /b 0

:register
set "EXT=%~1"
set "PROGID=Yuva.Image.%~1"
set "LABEL=%~2"

reg add "HKLM\Software\Classes\%PROGID%" /ve /t REG_SZ /d "%LABEL%" /f >nul
reg add "HKLM\Software\Classes\%PROGID%\DefaultIcon" /ve /t REG_SZ /d "%INSTALL_DIR%\yuva.exe,0" /f >nul
reg add "HKLM\Software\Classes\%PROGID%\shell\open\command" /ve /t REG_SZ /d "\"%INSTALL_DIR%\yuva.exe\" \"%%1\"" /f >nul

reg add "HKLM\%CAPS%\FileAssociations" /v ".%EXT%" /t REG_SZ /d "%PROGID%" /f >nul
reg add "HKLM\Software\Classes\Applications\yuva.exe\SupportedTypes" /v ".%EXT%" /t REG_SZ /d "" /f >nul
reg add "HKLM\Software\Classes\.%EXT%\OpenWithProgids" /v "%PROGID%" /t REG_NONE /f >nul
exit /b 0

:failed
echo.
echo ERROR: Installation did not complete successfully.
echo Check permissions and try again.
pause
exit /b 1
