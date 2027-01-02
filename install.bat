@echo off
setlocal
title Yuva - Build and install
cd /d "%~dp0"

rem Builds Yuva (the fast build) and installs it for you only. No administrator needed.
rem To install the full build instead: build.bat, then release\install.bat.

call "%~dp0build-fast.bat" /nopause
if errorlevel 2 (
    echo.
    echo Nothing was installed: the new build is not in release\ yet.
    echo Close the Yuva that runs from there and try again.
    pause
    exit /b 1
)
if errorlevel 1 (
    echo.
    echo Nothing was installed.
    pause
    exit /b 1
)

call "%~dp0release\install.bat"
exit /b %errorlevel%
