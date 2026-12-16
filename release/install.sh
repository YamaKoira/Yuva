#!/usr/bin/env bash
# Installs Yuva for the current user (no root needed):
#   ~/.local/bin/yuva, a menu entry, and the icon.
#
#   ./install.sh                install, then ask whether Yuva should be the default app
#   ./install.sh --set-default  install and make Yuva the default (no questions)
#   ./install.sh --no-default   install only (no questions)
#
# Looks for the yuva binary beside this script, then in ../target/fast and
# ../target/release (the newest one wins).
set -euo pipefail

HERE="$(dirname "$(readlink -f "$0")")"

DEFAULT=ask
for arg in "$@"; do
    case "$arg" in
        --set-default) DEFAULT=yes ;;
        --no-default) DEFAULT=no ;;
        *) echo "Unknown option: $arg" >&2; exit 1 ;;
    esac
done

SOURCE=""
for candidate in "$HERE/yuva" "$HERE/../target/fast/yuva" "$HERE/../target/release/yuva"; do
    if [ -f "$candidate" ] && { [ -z "$SOURCE" ] || [ "$candidate" -nt "$SOURCE" ]; }; then
        SOURCE="$candidate"
    fi
done

if [ -z "$SOURCE" ]; then
    echo "ERROR: yuva was not found. Run build.sh or build-fast.sh first." >&2
    exit 1
fi

if pgrep -x yuva >/dev/null 2>&1; then
    echo "Please close Yuva before installing or upgrading."
    exit 1
fi

BIN_DIR="$HOME/.local/bin"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
APP_DIR="$DATA/applications"
ICON_DIR="$DATA/icons/hicolor/32x32/apps"
DESKTOP="$APP_DIR/yuva.desktop"

mkdir -p "$BIN_DIR" "$APP_DIR" "$ICON_DIR"

echo "Installing $(readlink -f "$SOURCE")"
install -m 755 "$SOURCE" "$BIN_DIR/yuva"
install -m 644 "$HERE/yuva.png" "$ICON_DIR/yuva.png"
install -m 644 "$HERE/yuva.desktop" "$DESKTOP"

# Use the full path, so the menu entry works even if ~/.local/bin isn't on PATH.
sed -i "s|^Exec=yuva |Exec=$BIN_DIR/yuva |; s|^TryExec=yuva$|TryExec=$BIN_DIR/yuva|" "$DESKTOP"

IMAGE_TYPES=$(grep '^MimeType=' "$DESKTOP" | cut -d= -f2)
# A video build links libmpv; only then is Yuva offered for video and sound files.
VIDEO_TYPES="video/mp4;video/x-matroska;video/webm;video/quicktime;video/x-msvideo;video/x-m4v;video/x-ms-wmv;video/x-flv;video/mpeg;video/mp2t;"
# Sound files open Music mode.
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
    gtk-update-icon-cache -q -t "$DATA/icons/hicolor" >/dev/null 2>&1 || true
fi

# Makes yuva.desktop the default for the given types (";"-separated), in
# ~/.config/mimeapps.list. Done by hand: xdg-mime needs qtpaths on Plasma,
# which Plasma 6 doesn't ship under that name.
set_defaults() {
    local list="${XDG_CONFIG_HOME:-$HOME/.config}/mimeapps.list"
    mkdir -p "$(dirname "$list")"
    touch "$list"
    local tmp
    tmp=$(mktemp)
    awk -v types="$1" -v app="yuva.desktop" '
        BEGIN { n = split(types, t, ";"); for (i = 1; i <= n; i++) if (t[i] != "") want[t[i]] = 1 }
        function put() { for (m in want) print m "=" app ";"; done = 1 }
        /^\[/ { section = $0; print; if (section == "[Default Applications]") put(); next }
        section == "[Default Applications]" { split($0, kv, "="); if (kv[1] in want) next }
        { print }
        END { if (!done) { print ""; print "[Default Applications]"; put() } }
    ' "$list" > "$tmp" && mv "$tmp" "$list"
}

ask() {
    local answer
    read -r -p "$1 [y/N] " answer || true
    case "$answer" in
        y|Y|yes|Yes) return 0 ;;
        *) return 1 ;;
    esac
}

DEFAULT_TYPES=""
case "$DEFAULT" in
    yes)
        DEFAULT_TYPES="$IMAGE_TYPES"
        [ "$HAS_VIDEO" -eq 1 ] && DEFAULT_TYPES="$DEFAULT_TYPES$VIDEO_TYPES$AUDIO_TYPES"
        ;;
    ask)
        if [ -t 0 ]; then
            echo
            ask "Make Yuva the default app for pictures?" && DEFAULT_TYPES="$IMAGE_TYPES"
            if [ "$HAS_VIDEO" -eq 1 ]; then
                ask "Make Yuva the default app for videos?" && DEFAULT_TYPES="$DEFAULT_TYPES$VIDEO_TYPES"
                ask "Make Yuva the default app for music?" && DEFAULT_TYPES="$DEFAULT_TYPES$AUDIO_TYPES"
            fi
        fi
        ;;
esac

if [ -n "$DEFAULT_TYPES" ]; then
    set_defaults "$DEFAULT_TYPES"
    # Plasma reads the defaults from its cache; refresh it.
    if command -v kbuildsycoca6 >/dev/null 2>&1; then
        kbuildsycoca6 >/dev/null 2>&1 || true
    fi
    echo "Yuva is now the default app for those file types."
fi

echo
echo "Yuva was installed to $BIN_DIR/yuva"
case ":$PATH:" in
    *":$BIN_DIR:"*) ;;
    *) echo "Note: $BIN_DIR is not on your PATH (the menu entry still works)." ;;
esac
echo "Open a file with: yuva /path/to/image.png"
