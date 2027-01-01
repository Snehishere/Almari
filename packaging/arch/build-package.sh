#!/bin/sh
# Build an Arch Linux binary package (.pkg.tar.zst) from staged release files.
# Usage: packaging/arch/build-package.sh <version> <arch> <stage-dir> <output>
#   version    release version without leading "v" (e.g. 0.3.0)
#   arch       x86_64 or aarch64
#   stage-dir  directory containing almari, almari-tui, almari-gui,
#              almari.desktop, almari.svg, io.github.almari.Almari.metainfo.xml
#              and LICENSE at its root
#   output     path of the .pkg.tar.zst to create
set -eu

if [ "$#" -ne 4 ]; then
  echo "usage: $0 <version> <arch> <stage-dir> <output>" >&2
  exit 2
fi

VERSION="$1"
ARCH="$2"
STAGE="$3"
OUTPUT="$4"

case "$ARCH" in
  x86_64|aarch64) ;;
  *)
    echo "error: unsupported Arch architecture: $ARCH" >&2
    exit 1
    ;;
esac

if ! command -v bsdtar >/dev/null 2>&1; then
  echo "error: bsdtar (libarchive-tools) is required to build Arch packages" >&2
  exit 1
fi

for file in almari almari-tui almari-gui almari.desktop almari.svg \
  io.github.almari.Almari.metainfo.xml LICENSE; do
  if [ ! -f "$STAGE/$file" ]; then
    echo "error: missing staged file: $STAGE/$file" >&2
    exit 1
  fi
done

ROOT="$(mktemp -d)"
trap 'rm -rf "$ROOT"' EXIT

install -Dm755 "$STAGE/almari" "$ROOT/usr/bin/almari"
install -Dm755 "$STAGE/almari-tui" "$ROOT/usr/bin/almari-tui"
install -Dm755 "$STAGE/almari-gui" "$ROOT/usr/bin/almari-gui"
install -Dm644 "$STAGE/almari.desktop" "$ROOT/usr/share/applications/almari.desktop"
install -Dm644 "$STAGE/almari.svg" \
  "$ROOT/usr/share/icons/hicolor/scalable/apps/almari.svg"
install -Dm644 "$STAGE/io.github.almari.Almari.metainfo.xml" \
  "$ROOT/usr/share/metainfo/io.github.almari.Almari.metainfo.xml"
install -Dm644 "$STAGE/LICENSE" "$ROOT/usr/share/licenses/almari/LICENSE"

INSTALLED_SIZE="$(find "$ROOT/usr" -type f -printf '%s\n' | awk '{ total += $1 } END { print total + 0 }')"
BUILD_DATE="$(date +%s)"

cat > "$ROOT/.PKGINFO" <<EOF
pkgname = almari
pkgbase = almari
pkgver = ${VERSION}-1
pkgdesc = Universal Linux installed apps inventory (GUI, CLI, TUI)
url = https://github.com/Snehishere/Almari
builddate = ${BUILD_DATE}
packager = Snehishere <snehishere@users.noreply.github.com>
size = ${INSTALLED_SIZE}
arch = ${ARCH}
license = MIT
depend = gtk4>=4.12
depend = libadwaita>=1.5
depend = glibc
depend = gcc-libs
optdepend = flatpak: Flatpak discovery and removal
optdepend = snapd: Snap discovery and removal
optdepend = distrobox: Distrobox containers and exported apps
optdepend = nix: Nix profile packages
optdepend = mise: mise global toolchains
provides = almari
conflict = almari-bin
EOF

mkdir -p "$(dirname "$OUTPUT")"
bsdtar --zstd -cf "$OUTPUT" -C "$ROOT" .PKGINFO usr
echo "Built $OUTPUT"
