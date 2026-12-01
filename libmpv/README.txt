Linux: nothing to set up in this folder
---------------------------------------
The rest of this file is for Windows. On Linux, install libmpv with your
package manager and run build-video.sh in the project folder:
    Arch:           sudo pacman -S mpv   (libmpv.so is part of this package)
    Debian/Ubuntu:  sudo apt install libmpv-dev
    Fedora:         sudo dnf install mpv-devel
libmpv is linked dynamically, so there is no DLL to copy.

Yuva video support - one-time setup (Windows, 64-bit)
=====================================================

Video needs libmpv. Normal builds (build.bat) do NOT need any of this and
behave exactly as before. Only build-video.bat uses it.

You need two files in THIS folder:
    libmpv-2.dll   (the library itself, ships next to yuva.exe)
    mpv.lib        (a small "import library" the linker needs)

1. Download the libmpv "dev" package for 64-bit Windows, for example from
   https://github.com/shinchiro/mpv-winbuild-cmake/releases
   (file name looks like mpv-dev-x86_64-YYYYMMDD-git-xxxxxxx.7z; use the
   plain x86_64 one). Extract it.

2. Copy libmpv-2.dll into this folder. If the package also has
   libmpv.dll.a, copy that too. You do NOT need the include folder or mpv.def.
   (If the DLL is called mpv-2.dll instead, rename it to libmpv-2.dll.)

3. Run make-mpv-lib.bat in this folder.
   - Best: open "x64 Native Tools Command Prompt for VS" (installed with the
     Visual Studio Build Tools that Rust needs), go to this folder and run
     make-mpv-lib.bat there. It reads the DLL and builds mpv.lib properly.
   - From a normal prompt (double-click) it falls back to using
     libmpv.dll.a as mpv.lib, which usually works too.

4. Go back to the project folder and run build-video.bat.
   It builds with video enabled and copies libmpv-2.dll next to yuva.exe.

For debug builds (cargo run), copy libmpv-2.dll into target\debug yourself.

Licensing note: libmpv2 (the Rust bindings) is LGPL-2.1 and mpv itself is
GPL/LGPL depending on the build. Fine for publishing the source; read the
terms before handing out binaries.
