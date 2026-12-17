#!/usr/bin/env bash
# Install Narwhal for this user into ~/.local (no root). `./install.sh
# --uninstall` removes it again; your mail store and sign-in stay.
# `--menu-only` writes only the icon and menu entry: the app's updater runs it
# after replacing the binary itself.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
bin=$HOME/.local/bin
apps=${XDG_DATA_HOME:-$HOME/.local/share}/applications
icons=${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/256x256/apps

if [ "${1:-}" = --uninstall ]; then
    rm -f "$bin/narwhal" "$apps/at.narwhal.Narwhal.desktop" "$icons/at.narwhal.Narwhal.png"
    echo "Narwhal removed."
    exit 0
fi

[ "${1:-}" = --menu-only ] || install -Dm 0755 "$here/narwhal" "$bin/narwhal"
install -Dm 0644 "$here/at.narwhal.Narwhal.png" "$icons/at.narwhal.Narwhal.png"
# The menu entry runs the installed binary by its full path, so it works
# even where ~/.local/bin isn't on the launcher's PATH.
mkdir -p "$apps"
sed "s|^Exec=narwhal|Exec=$bin/narwhal|" "$here/at.narwhal.Narwhal.desktop" > "$apps/at.narwhal.Narwhal.desktop"
command -v update-desktop-database >/dev/null && update-desktop-database "$apps" 2>/dev/null || true
echo "Narwhal installed: $bin/narwhal, and in your app menu."
