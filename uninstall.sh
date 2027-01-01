#!/usr/bin/env sh
# Uninstall Almari installed by install.sh (or installed into ~/.local).
# Usage: curl -fsSL https://github.com/Snehishere/Almari/releases/latest/download/uninstall.sh | sh
set -eu

BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"
APP_DIR="$DATA_DIR/applications"
ICON_DIR="$DATA_DIR/icons/hicolor/scalable/apps"
METAINFO_DIR="$DATA_DIR/metainfo"

removed=0
remove_file() {
  if [ -e "$1" ] || [ -L "$1" ]; then
    rm -f -- "$1"
    removed=1
  fi
}

for bin in almari almari-tui almari-gui; do
  remove_file "$BIN_DIR/$bin"
done
remove_file "$APP_DIR/almari.desktop"
remove_file "$ICON_DIR/almari.svg"
remove_file "$METAINFO_DIR/io.github.almari.Almari.metainfo.xml"

command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -f -t "$DATA_DIR/icons/hicolor" >/dev/null 2>&1 || true

if [ "$removed" -eq 1 ]; then
  echo "Almari was uninstalled from ${BIN_DIR} and ${DATA_DIR}."
else
  echo "Almari was not installed in ${BIN_DIR} and ${DATA_DIR}."
fi
