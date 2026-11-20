@echo off
setlocal
title Yuva - make mpv.lib

cd /d "%~dp0"

if not exist "libmpv-2.dll" (
    echo ERROR: put libmpv-2.dll in this folder first.
    pause
    exit /b 1
)

rem Best method: build the import library from the DLL's own export list.
rem Needs dumpbin and lib, which exist in the "x64 Native Tools Command Prompt for VS".
where dumpbin >nul 2>&1
if errorlevel 1 goto fallback
where lib >nul 2>&1
if errorlevel 1 goto fallback

powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0make-def.ps1"
if errorlevel 1 goto fallback

lib /def:mpv.def /name:libmpv-2.dll /out:mpv.lib /machine:x64 >nul
if errorlevel 1 goto fallback

echo.
echo mpv.lib was created from the DLL's exports.
goto done

:fallback
rem Fallback: a MinGW import library (libmpv.dll.a) usually also works with
rem the Rust MSVC linker when simply named mpv.lib.
if exist "libmpv.dll.a" (
    copy /Y "libmpv.dll.a" "mpv.lib" >nul
    echo.
    echo Used libmpv.dll.a as mpv.lib. This usually works.
    echo For the exact method, run this script again from the
    echo "x64 Native Tools Command Prompt for VS".
    goto done
)

echo.
echo ERROR: could not create mpv.lib. Neither dumpbin/lib nor libmpv.dll.a was available.
pause
exit /b 1

:done
echo.
pause
exit /b 0
