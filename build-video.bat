@echo off
setlocal
title Yuva - Build with video

cd /d "%~dp0"

set "VER=?"
for /f "tokens=3 delims= " %%v in ('findstr /b /c:"version" Cargo.toml') do (
    if "%VER%"=="?" set "VER=%%~v"
)

echo ========================================
echo        Yuva %VER% (with video)
echo ========================================
echo.

where cargo >nul 2>&1
if errorlevel 1 (
    echo ERROR: Cargo was not found.
    echo Install Rust from https://rustup.rs/
    pause
    exit /b 1
)

if not exist "libmpv\mpv.lib" (
    echo ERROR: libmpv\mpv.lib is missing.
    echo See libmpv\README.txt for the one-time setup.
    pause
    exit /b 1
)

if not exist "libmpv\libmpv-2.dll" (
    echo ERROR: libmpv\libmpv-2.dll is missing.
    echo See libmpv\README.txt for the one-time setup.
    pause
    exit /b 1
)

echo Building release version with video...
echo.

cargo build --release --features video
if errorlevel 1 (
    echo.
    echo BUILD FAILED.
    pause
    exit /b 1
)

copy /Y "libmpv\libmpv-2.dll" "target\release\libmpv-2.dll" >nul

echo.
echo BUILD SUCCESSFUL
echo Output: "%~dp0target\release\yuva.exe"
echo libmpv-2.dll was copied next to it.
echo.
pause
