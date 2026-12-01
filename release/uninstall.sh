#!/usr/bin/env bash
# Removes what install.sh put in place. Your settings and logs are left alone
# (~/.local/share/yuva and ~/.local/state/yuva), and so are your default-app
# choices: the desktop environment forgets Yuva once its menu entry is gone.
set -euo pipefail

DATA="${XDG_DATA_HOME:-$HOME/.local/share}"

if pgrep -x yuva >/dev/null 2>&1; then
    echo "Please close Yuva before uninstalling."
    exit 1
fi

rm -f "$HOME/.local/bin/yuva" \
      "$DATA/applications/yuva.desktop" \
      "$DATA/icons/hicolor/32x32/apps/yuva.png"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$DATA/applications" >/dev/null 2>&1 || true
fi

echo "Yuva was uninstalled."
