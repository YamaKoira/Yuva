
@echo off
setlocal
title Yuva Installer

rem Installs Yuva for you only: your own profile and HKCU. No administrator needed.
set "INSTALL_DIR=%LOCALAPPDATA%\Programs\Yuva"
set "OLD_DIR=%ProgramFiles%\Yuva"
set "SOURCE_DIR=%~dp0"
set "SOURCE_EXE=%SOURCE_DIR%yuva.exe"
set "SOURCE_DLL=%SOURCE_DIR%libmpv-2.dll"

if not exist "%SOURCE_EXE%" (
    echo ERROR: yuva.exe must be beside install.bat.
    pause
    exit /b 1
)

rem Never closed by force: there may be many windows open.
call :is_running
if errorlevel 1 goto closed
echo Yuva is open. Close all its windows and the installation goes on by itself.
:wait_closed
ping -n 2 127.0.0.1 >nul
call :is_running
if not errorlevel 1 goto wait_closed
:closed

rem Versions before 0.7.49 were installed for everyone, in Program Files.
if not exist "%OLD_DIR%\yuva.exe" goto old_gone
if not exist "%OLD_DIR%\uninstall.bat" goto old_stays
echo.
echo An older Yuva is installed in "%OLD_DIR%".
echo Removing it asks for administrator rights, one last time. Your settings stay.
choice /C YN /M "Remove the old one now"
if errorlevel 2 goto old_stays
call "%OLD_DIR%\uninstall.bat"
if errorlevel 1 goto old_stays
echo Waiting for the old uninstaller (answer Y in its window)...
set /a OLD_WAIT=0
:wait_old
if not exist "%OLD_DIR%\yuva.exe" goto old_gone
set /a OLD_WAIT+=1
if %OLD_WAIT% GEQ 90 goto old_stays
ping -n 2 127.0.0.1 >nul
goto wait_old
:old_stays
echo.
echo NOTE: the old Yuva is still in "%OLD_DIR%". The new one works beside it;
echo run uninstall.bat in that folder to remove the old one.
echo.
:old_gone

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
reg add "HKCU\%CAPS%" /v ApplicationName /t REG_SZ /d "Yuva" /f >nul
reg add "HKCU\%CAPS%" /v ApplicationDescription /t REG_SZ /d "Yuva image viewer" /f >nul
reg add "HKCU\%CAPS%" /v ApplicationIcon /t REG_SZ /d "%INSTALL_DIR%\yuva.exe,0" /f >nul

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
reg add "HKCU\Software\Classes\Applications\yuva.exe" /v FriendlyAppName /t REG_SZ /d "Yuva" /f >nul
reg add "HKCU\Software\Classes\Applications\yuva.exe\shell\open\command" /ve /t REG_SZ /d "\"%INSTALL_DIR%\yuva.exe\" \"%%1\"" /f >nul

:: Advertise Yuva to Windows' default-app interface.
reg add "HKCU\Software\RegisteredApplications" /v Yuva /t REG_SZ /d "%CAPS%" /f >nul

:: Create Start Menu shortcut.
powershell -NoProfile -ExecutionPolicy Bypass -Command ^
 "$s=(New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Yuva.lnk')); $s.TargetPath='%INSTALL_DIR%\yuva.exe'; $s.WorkingDirectory='%INSTALL_DIR%'; $s.Description='yuva image viewer'; $s.IconLocation='%INSTALL_DIR%\yuva.exe,0'; $s.Save()"

if errorlevel 1 goto failed

echo.
echo Yuva was installed in "%INSTALL_DIR%".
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

reg add "HKCU\Software\Classes\%PROGID%" /ve /t REG_SZ /d "%LABEL%" /f >nul
reg add "HKCU\Software\Classes\%PROGID%\DefaultIcon" /ve /t REG_SZ /d "%INSTALL_DIR%\yuva.exe,0" /f >nul
reg add "HKCU\Software\Classes\%PROGID%\shell\open\command" /ve /t REG_SZ /d "\"%INSTALL_DIR%\yuva.exe\" \"%%1\"" /f >nul

reg add "HKCU\%CAPS%\FileAssociations" /v ".%EXT%" /t REG_SZ /d "%PROGID%" /f >nul
reg add "HKCU\Software\Classes\Applications\yuva.exe\SupportedTypes" /v ".%EXT%" /t REG_SZ /d "" /f >nul
reg add "HKCU\Software\Classes\.%EXT%\OpenWithProgids" /v "%PROGID%" /t REG_NONE /f >nul
exit /b 0

rem errorlevel 0 = a Yuva is running
:is_running
tasklist /NH /FI "IMAGENAME eq yuva.exe" 2>nul | "%SystemRoot%\System32\find.exe" /I "yuva.exe" >nul
exit /b %errorlevel%

:failed
echo.
echo ERROR: Installation did not complete successfully.
echo Check permissions and try again.
pause
exit /b 1
