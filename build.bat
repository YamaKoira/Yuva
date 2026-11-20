@echo off
setlocal
title Yuva - Build

cd /d "%~dp0"

rem Read the version from Cargo.toml so the banner never goes stale.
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
    pause
    exit /b 1
)

echo Building release version...
echo.

cargo build --release
if errorlevel 1 (
    echo.
    echo BUILD FAILED.
    pause
    exit /b 1
)

echo.
echo BUILD SUCCESSFUL
echo Output: "%~dp0target\release\yuva.exe"
echo.
pause
