
@echo off
setlocal
title Yuva Installer

set "INSTALL_DIR=%ProgramFiles%\Yuva"
set "SOURCE_DIR=%~dp0"
set "SOURCE_EXE=%SOURCE_DIR%Yuva.exe"
set "SOURCE_DLL=%SOURCE_DIR%libmpv-2.dll"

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

:: tasklist's default table has PID and memory columns, so an exact-line
:: match never finds the process. CSV makes the exe name a stable first field.
set "YUVA_RUNNING="
for /f "tokens=1 delims=," %%A in ('tasklist /FI "IMAGENAME eq yuva.exe" /FO CSV /NH') do (
    if /I "%%~A"=="yuva.exe" set "YUVA_RUNNING=1"
)
if defined YUVA_RUNNING (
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

:: The video build needs libmpv-2.dll next to yuva.exe; the standard build does not.
if exist "%SOURCE_DLL%" (
    copy /Y "%SOURCE_DLL%" "%INSTALL_DIR%\libmpv-2.dll" >nul
    if errorlevel 1 goto failed
) else (
    echo NOTE: libmpv-2.dll was not found beside install.bat. That is fine for the
    echo standard build, but a video build will not start without it.
)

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

:: Sound files open Music mode. Registered under their own ProgIDs
:: (Yuva.Audio.*), so Yuva can be chosen as the default music player.
call :register_audio mp3  "MP3 File"
call :register_audio flac "FLAC File"
call :register_audio wav  "WAV File"
call :register_audio ogg  "OGG File"
call :register_audio oga  "OGA File"
call :register_audio opus "OPUS File"
call :register_audio m4a  "M4A File"
call :register_audio aac  "AAC File"
call :register_audio wma  "WMA File"
call :register_audio aiff "AIFF File"
call :register_audio aif  "AIF File"
call :register_audio ape  "APE File"
call :register_audio wv   "WV File"
call :register_audio mka  "MKA File"

:: Videos. Their own ProgIDs (Yuva.Video.*), so Yuva can be the default video player.
call :register_video mp4  "MP4 File"
call :register_video mkv  "MKV File"
call :register_video webm "WEBM File"
call :register_video mov  "MOV File"
call :register_video avi  "AVI File"
call :register_video m4v  "M4V File"
call :register_video wmv  "WMV File"
call :register_video flv  "FLV File"
call :register_video ts   "TS File"
call :register_video mts  "MTS File"
call :register_video m2ts "M2TS File"
call :register_video mpg  "MPG File"
call :register_video mpeg "MPEG File"
call :register_video ogv  "OGV File"
call :register_video 3gp  "3GP File"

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
set "PROGID=Yuva.Image.%~1"
goto register_body

:register_audio
set "PROGID=Yuva.Audio.%~1"
goto register_body

:register_video
set "PROGID=Yuva.Video.%~1"
goto register_body

:register_body
set "EXT=%~1"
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
