#!/bin/bash
# Install Almari into the current user's local prefixes (~/.local, or XDG dirs).
# Usage: packaging/install-local.sh [path-to-binary-dir (target/release|debug)]
set -euo pipefail

BIN_SRC="${1:-target/release}"
BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"

if [ ! -x "${BIN_SRC}/almari-gui" ]; then
  echo "error: build the workspace first (cargo build --release) or pass the binary dir" >&2
  exit 1
fi

install -Dm755 "${BIN_SRC}/almari"     "${BIN_DIR}/almari"
install -Dm755 "${BIN_SRC}/almari-tui" "${BIN_DIR}/almari-tui"
install -Dm755 "${BIN_SRC}/almari-gui" "${BIN_DIR}/almari-gui"

install -Dm644 packaging/almari.desktop \
        "${DATA_DIR}/applications/almari.desktop"
install -Dm644 packaging/io.github.almari.Almari.metainfo.xml \
        "${DATA_DIR}/metainfo/io.github.almari.Almari.metainfo.xml"
install -Dm644 packaging/almari.svg \
        "${DATA_DIR}/icons/hicolor/scalable/apps/almari.svg"

update-desktop-database "${DATA_DIR}/applications" 2>/dev/null || true
gtk-update-icon-cache -q -t -f "${DATA_DIR}/icons/hicolor" 2>/dev/null || true

echo "Installed to ${BIN_DIR} and ${DATA_DIR}. Run with: almari-gui"
