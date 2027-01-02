@echo off
setlocal
title Yuva - Fast build

cd /d "%~dp0"

rem install.bat runs this with /nopause. Exit code: 0 = built, 1 = failed, 2 = built but not copied to release\.
set "NOPAUSE="
if /I "%~1"=="/nopause" set "NOPAUSE=1"

set "VER=?"
for /f "tokens=3 delims= " %%v in ('findstr /b /c:"version" Cargo.toml') do (
    if "%VER%"=="?" set "VER=%%~v"
)

echo ========================================
echo             Yuva %VER%
echo ========================================
echo.

where cargo >nul 2>&1
if errorlevel 1 (
    echo ERROR: Cargo was not found.
    echo Install Rust from https://rustup.rs/
    if not defined NOPAUSE pause
    exit /b 1
)

if not exist "libmpv\mpv.lib" (
    echo ERROR: libmpv\mpv.lib is missing.
    echo See libmpv\README.txt for the one-time setup.
    if not defined NOPAUSE pause
    exit /b 1
)

if not exist "libmpv\libmpv-2.dll" (
    echo ERROR: libmpv\libmpv-2.dll is missing.
    echo See libmpv\README.txt for the one-time setup.
    if not defined NOPAUSE pause
    exit /b 1
)

rem The first build has no Yut in Cargo.lock yet: cargo fetches it then by itself.
findstr /c:"name = \"yut\"" Cargo.lock >nul 2>&1
if not errorlevel 1 (
    echo Getting the latest Yut...
    cargo update -p yut
    if errorlevel 1 (
        echo NOTE: Could not update Yut ^(offline?^), building with the one in Cargo.lock.
    )
    echo.
)

echo Building (fast profile: thin LTO, quicker to build)...
echo.

cargo build --profile fast
if errorlevel 1 (
    echo.
    echo BUILD FAILED.
    if not defined NOPAUSE pause
    exit /b 1
)

set "RESULT=0"
copy /Y "libmpv\libmpv-2.dll" "target\fast\libmpv-2.dll" >nul

rem release\ always holds whichever build was made last, ready for release\install.bat.
copy /Y "target\fast\yuva.exe" "release\yuva.exe" >nul
if errorlevel 1 set "RESULT=2"
copy /Y "libmpv\libmpv-2.dll" "release\libmpv-2.dll" >nul
if errorlevel 1 set "RESULT=2"

echo.
echo BUILD SUCCESSFUL
echo Output: "%~dp0target\fast\yuva.exe"
if "%RESULT%"=="0" (
    echo It was copied to release\ too, with libmpv-2.dll.
) else (
    echo WARNING: it could not be copied to release\. Is the Yuva there still open?
)
echo.
if not defined NOPAUSE pause
exit /b %RESULT%
