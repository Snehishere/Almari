#!/usr/bin/env sh
# One-line installer for Almari (GUI, TUI and CLI) on any Linux distribution.
# Usage: curl -fsSL https://github.com/Snehishere/Almari/releases/latest/download/install.sh | sh
set -eu

REPO="Snehishere/Almari"
BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"
APP_DIR="$DATA_DIR/applications"
ICON_DIR="$DATA_DIR/icons/hicolor/scalable/apps"
METAINFO_DIR="$DATA_DIR/metainfo"

if [ "$(uname -s)" != "Linux" ]; then
  echo "Error: Almari is only available for Linux." >&2
  exit 1
fi

ARCH="$(uname -m)"
case "$ARCH" in
  x86_64|amd64) ARCH_TAG="x86_64" ;;
  aarch64|arm64) ARCH_TAG="aarch64" ;;
  *)
    echo "Error: Unsupported architecture: $ARCH (supported: x86_64, aarch64)" >&2
    exit 1
    ;;
esac

if [ -f /etc/alpine-release ] || (ldd --version 2>&1 || true) | grep -qi musl; then
  LIBC="musl"
else
  LIBC="gnu"
fi
TARGET="${ARCH_TAG}-unknown-linux-${LIBC}"

mkdir -p "$BIN_DIR" "$APP_DIR" "$ICON_DIR" "$METAINFO_DIR"

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

ARCHIVE_NAME="almari-${TARGET}.tar.gz"
URL="https://github.com/${REPO}/releases/latest/download/${ARCHIVE_NAME}"

echo "Downloading Almari for ${ARCH} (${LIBC})..."
if command -v curl >/dev/null 2>&1; then
  curl -fsSL "$URL" -o "$TMP_DIR/$ARCHIVE_NAME"
elif command -v wget >/dev/null 2>&1; then
  wget -qO "$TMP_DIR/$ARCHIVE_NAME" "$URL"
else
  echo "Error: curl or wget is required." >&2
  exit 1
fi

echo "Extracting..."
tar -xzf "$TMP_DIR/$ARCHIVE_NAME" -C "$TMP_DIR"

for bin in almari almari-tui almari-gui; do
  if [ ! -f "$TMP_DIR/$bin" ]; then
    echo "Error: archive is missing $bin." >&2
    exit 1
  fi
done
for asset in almari.desktop almari.svg; do
  if [ ! -f "$TMP_DIR/$asset" ]; then
    echo "Error: archive is missing $asset." >&2
    exit 1
  fi
done

for bin in almari almari-tui almari-gui; do
  install -m 755 "$TMP_DIR/$bin" "$BIN_DIR/$bin"
done

# Point the desktop entry at the actual install location (XDG_BIN_HOME may be
# custom). The executable path is quoted per the Desktop Entry Exec rules.
escaped_bin_dir=$(printf '%s' "$BIN_DIR" | sed 's/\\/\\\\/g; s/"/\\"/g; s/|/\\|/g; s/&/\\&/g')
sed "s|^Exec=almari-gui.*|Exec=\"${escaped_bin_dir}/almari-gui\"|" \
  "$TMP_DIR/almari.desktop" > "$TMP_DIR/almari.desktop.installed"
install -m 644 "$TMP_DIR/almari.desktop.installed" "$APP_DIR/almari.desktop"
install -m 644 "$TMP_DIR/almari.svg" "$ICON_DIR/almari.svg"

if [ -f "$TMP_DIR/io.github.almari.Almari.metainfo.xml" ]; then
  install -m 644 "$TMP_DIR/io.github.almari.Almari.metainfo.xml" \
    "$METAINFO_DIR/io.github.almari.Almari.metainfo.xml"
fi

command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -f -t "$DATA_DIR/icons/hicolor" >/dev/null 2>&1 || true

echo ""
echo "Almari installed successfully!"
echo "  • GUI: Search for 'Almari' in your app launcher."
echo "  • CLI: ${BIN_DIR}/almari"
echo "  • TUI: ${BIN_DIR}/almari-tui"
if [ "$LIBC" = "musl" ]; then
  echo "  • GUI libraries: install GTK 4.12+ and libadwaita 1.5+ (Alpine: apk add gtk4.0 libadwaita)."
fi
echo "  • Note: Make sure ${BIN_DIR} is in your PATH."
