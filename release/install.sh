#!/usr/bin/env bash
# Installs Yuva for the current user (no root needed):
#   ~/.local/bin/yuva, a menu entry, and the icon.
#
#   ./install.sh                install
#   ./install.sh --set-default  also make Yuva the default viewer for its image types
#
# Looks for the yuva binary beside this script, then in ../target/release.
set -euo pipefail

HERE="$(dirname "$(readlink -f "$0")")"

SET_DEFAULT=0
for arg in "$@"; do
    case "$arg" in
        --set-default) SET_DEFAULT=1 ;;
        *) echo "Unknown option: $arg" >&2; exit 1 ;;
    esac
done

SOURCE=""
for candidate in "$HERE/yuva" "$HERE/../target/release/yuva"; do
    if [ -f "$candidate" ]; then
        SOURCE="$candidate"
        break
    fi
done

if [ -z "$SOURCE" ]; then
    echo "ERROR: yuva was not found. Run build.sh first." >&2
    exit 1
fi

if pgrep -x yuva >/dev/null 2>&1; then
    echo "Please close Yuva before installing or upgrading."
    exit 1
fi

BIN_DIR="$HOME/.local/bin"
APP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
ICON_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/32x32/apps"
DESKTOP="$APP_DIR/yuva.desktop"

mkdir -p "$BIN_DIR" "$APP_DIR" "$ICON_DIR"

install -m 755 "$SOURCE" "$BIN_DIR/yuva"
install -m 644 "$HERE/yuva.png" "$ICON_DIR/yuva.png"
install -m 644 "$HERE/yuva.desktop" "$DESKTOP"

# Use the full path, so the menu entry works even if ~/.local/bin isn't on PATH.
sed -i "s|^Exec=yuva |Exec=$BIN_DIR/yuva |; s|^TryExec=yuva$|TryExec=$BIN_DIR/yuva|" "$DESKTOP"

# A video build links libmpv; only then is Yuva offered for video files.
VIDEO_TYPES="video/mp4;video/x-matroska;video/webm;video/quicktime;video/x-msvideo;video/x-m4v;video/x-ms-wmv;video/x-flv;video/mpeg;video/mp2t;"
# Sound files open Music mode (also needs libmpv).
AUDIO_TYPES="audio/mpeg;audio/flac;audio/x-flac;audio/wav;audio/x-wav;audio/ogg;audio/x-vorbis+ogg;audio/opus;audio/x-opus+ogg;audio/mp4;audio/x-m4a;audio/aac;audio/x-ms-wma;audio/x-aiff;audio/x-ape;audio/x-wavpack;audio/x-matroska;"
HAS_VIDEO=0
if command -v ldd >/dev/null 2>&1 && ldd "$BIN_DIR/yuva" 2>/dev/null | grep -q 'libmpv'; then
    HAS_VIDEO=1
    sed -i "s|^MimeType=.*|&$VIDEO_TYPES$AUDIO_TYPES|" "$DESKTOP"
fi

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t "${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor" >/dev/null 2>&1 || true
fi

if [ "$SET_DEFAULT" -eq 1 ]; then
    if command -v xdg-mime >/dev/null 2>&1; then
        MIMES=$(grep '^MimeType=' "$DESKTOP" | cut -d= -f2 | tr ';' ' ')
        for mime in $MIMES; do
            xdg-mime default yuva.desktop "$mime"
        done
        echo "Yuva is now the default for its image types$([ "$HAS_VIDEO" -eq 1 ] && echo ', video and audio types')."
    else
        echo "xdg-mime was not found, so the default viewer was not changed." >&2
    fi
fi

echo
echo "Yuva was installed to $BIN_DIR/yuva"
case ":$PATH:" in
    *":$BIN_DIR:"*) ;;
    *) echo "Note: $BIN_DIR is not on your PATH (the menu entry still works)." ;;
esac
echo "Open a file with: yuva /path/to/image.png"
[ "$SET_DEFAULT" -eq 1 ] || echo "To make it your default viewer, run: $0 --set-default"
