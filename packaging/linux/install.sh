#!/bin/sh
# Installs cevirgec for the current user only: no root, nothing outside your
# home folder. Run it from the unpacked folder:   ./install.sh
# Remove again with:                               ./install.sh --uninstall
# Your cards and texts live in ~/.local/share/cevirgec and are never touched.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
bin="$HOME/.local/bin"
apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
icons="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/256x256/apps"

if [ "${1:-}" = "--uninstall" ]; then
  rm -f "$bin/cevirgec" "$apps/cevirgec.desktop" "$icons/cevirgec.png"
  echo "cevirgec removed. Your data in ~/.local/share/cevirgec was kept."
  exit 0
fi

mkdir -p "$bin" "$apps" "$icons"
install -m 755 "$here/cevirgec" "$bin/cevirgec"
install -m 644 "$here/cevirgec.png" "$icons/cevirgec.png"
# An absolute path: ~/.local/bin is not on every desktop session's PATH.
sed "s|^Exec=.*|Exec=$bin/cevirgec|" "$here/cevirgec.desktop" > "$apps/cevirgec.desktop"
chmod 644 "$apps/cevirgec.desktop"
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$apps" >/dev/null 2>&1 || true
echo "cevirgec installed: find it in your applications menu, or run $bin/cevirgec"
