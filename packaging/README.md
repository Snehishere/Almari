# Almari packaging

Almari ships three binaries and desktop integration assets. The GUI application
ID is `io.github.almari.Almari`, while the user-facing desktop entry and icon
use the generic names `almari.desktop` and `almari.svg` so the one-line
installer, AUR, COPR/RPM and nFPM packages share one set of assets.

| File | Purpose |
| --- | --- |
| `almari.desktop` | XDG desktop entry (`Exec=almari-gui`, `Icon=almari`) |
| `almari.svg` | Scalable app icon (copy of the icon embedded in the GUI) |
| `io.github.almari.Almari.metainfo.xml` | AppStream metadata (launchable `almari.desktop`) |
| `../crates/gui/assets/io.github.almari.Almari.svg` | Icon embedded into the GUI binary |

Build-time baseline (see the root README): Rust 1.92+, GTK 4.12+, libadwaita
1.5+.

## Universal one-line installer

```bash
curl -fsSL https://raw.githubusercontent.com/Snehishere/Almari/main/install.sh | sh
```

`install.sh` detects `x86_64`/`aarch64`, downloads
`https://github.com/Snehishere/Almari/releases/latest/download/almari-<target>.tar.gz`,
installs the binaries into `$XDG_BIN_HOME` (default `~/.local/bin`), installs
`almari.desktop`, `almari.svg` and the AppStream metadata under
`$XDG_DATA_HOME` (default `~/.local/share`), rewrites the desktop `Exec=` line
to the absolute install path, and refreshes desktop/icon caches. No `sudo` is
required. Remove the installation with `uninstall.sh` at the repository root.

## GitHub Actions release workflow

`.github/workflows/release.yml` runs on every `v*` tag. It builds the workspace
natively on `ubuntu-24.04` (x86_64) and `ubuntu-24.04-arm` (aarch64) with Rust
stable, GTK 4 development packages and libadwaita 1.5 development packages, runs
the tests, and produces:

- `almari-x86_64-unknown-linux-gnu.tar.gz`
- `almari-aarch64-unknown-linux-gnu.tar.gz`
- `almari_<version>_amd64.deb`, `almari_<version>_arm64.deb`
- `almari-<version>-1.x86_64.rpm`, `almari-<version>-1.aarch64.rpm`

Release tarballs contain the three binaries, `almari.desktop`, `almari.svg`,
`io.github.almari.Almari.metainfo.xml` and `LICENSE` at the archive root. The
workflow installs a pinned nFPM release binary and uses `nfpm.yaml` to package
the staged binaries, then publishes a `SHA256SUMS` asset covering every tarball,
`.deb` and `.rpm` (used by the built-in self-updater to verify downloads).

The `v0.2.0` checksums in `aur/PKGBUILD` (both release tarballs) and
`homebrew/almari.rb` (the tag source archive) are intentional `SKIP` placeholders
until the `v0.2.0` release assets exist. When releasing, replace them with the
digests from the release `SHA256SUMS` asset and the tag source archive.

## Arch Linux AUR — `aur/PKGBUILD`

Binary package `almari-bin` (installs the prebuilt x86_64/aarch64 release
archives):

```bash
cd packaging/aur
makepkg -si
```

Submit the `PKGBUILD` to AUR as `almari-bin`. It depends on `gtk4>=4.12`,
`libadwaita>=1.5`, `glibc` and `gcc-libs`, and installs the binaries, desktop
entry, AppStream metadata, icon and license. `flatpak`, `snapd`, `distrobox`
and `nix` are optional dependencies for their respective providers.

## Fedora / RHEL COPR — `rpm/almari.spec`

Source RPM spec for Fedora COPR (`snehishere/almari`):

```bash
sudo dnf copr enable snehishere/almari
sudo dnf install almari
```

The spec builds the workspace with `cargo build --workspace --release --locked`,
runs the tests with `cargo test --workspace --locked`, installs the binaries and
desktop assets, and validates `almari.desktop` with `desktop-file-validate`.
BuildRequires: `cargo`, `rust`, `gcc`, `pkgconf-pkg-config`,
`pkgconfig(gtk4) >= 4.12`, `pkgconfig(libadwaita-1) >= 1.5` and
`desktop-file-utils`. Because Rust crates are resolved by Cargo at build time,
the COPR build environment must be able to reach crates in `Cargo.lock` (or
use a vendored source tarball).

To build locally against the current checkout:

```bash
rpmbuild -ba packaging/rpm/almari.spec
```

(Adjust `Source0`/topdir or use `spectool -g` after the GitHub tag exists.)

## Debian / Ubuntu — `debian/`

The `debian/` directory is a full debian packaging tree. Copy it to the source
root and build with `dpkg-buildpackage`:

```bash
cp -r packaging/debian .
dpkg-buildpackage -b -us -uc
```

It builds with Cargo via `debian/rules` overrides and stages the binaries,
`almari.desktop`, `almari.svg` and AppStream metadata through
`debian/almari.install`. Requires Rust 1.92+, `libgtk-4-dev >= 4.12` and
`libadwaita-1-dev >= 1.5` (Ubuntu 24.04+, Debian 13+). For a quick
prebuilt-binary `.deb`/`.rpm`, use `nfpm.yaml` (see below).

## nFPM `.deb` and `.rpm` — `nfpm.yaml`

Used by the release workflow after staging binaries into `dist/stage/`:

```bash
mkdir -p dist/stage
cp target/release/almari target/release/almari-tui target/release/almari-gui dist/stage/
NFPM_ARCH=amd64 NFPM_VERSION=0.2.0 nfpm package -f packaging/nfpm.yaml -p deb -t almari_0.2.0_amd64.deb
NFPM_ARCH=amd64 NFPM_VERSION=0.2.0 nfpm package -f packaging/nfpm.yaml -p rpm -t almari-0.2.0-1.x86_64.rpm
```

`NFPM_ARCH` is `amd64` or `arm64`. Package dependencies are declared per
format: `libgtk-4-1 (>= 4.12)`, `libadwaita-1-0 (>= 1.5)`, `libc6 (>= 2.39)`
for Debian, and `gtk4 >= 4.12`, `libadwaita >= 1.5`, `glibc >= 2.39` for RPM.
The glibc floor reflects binaries built on Ubuntu 24.04.

## Flatpak / Flathub note

`flatpak/io.github.almari.Almari.yaml` is a working local Flatpak manifest
targeting `org.gnome.Platform` 49. Because Almari inspects host package
managers (`dnf`, `apt`, `pacman`, `distrobox`, `~/.local/bin`), a sandboxed
Flatpak cannot see host apps by default. For Flathub, add
`--filesystem=host:ro` and `--talk-name=org.freedesktop.Flatpak` so discovery
and actions can run on the host via `flatpak-spawn --host`, and document why
host access is required. Until then, the one-line `install.sh`, COPR, AUR,
`.deb` and `.rpm` are the primary recommended install methods.

## Homebrew on Linux — `homebrew/almari.rb`

A source-build formula template:

- The `sha256` pins the `v0.2.0` tag source archive; it is a `SKIP` placeholder
  until the tag exists — replace it whenever the URL/version changes.
- Homebrew builds are offline; vendor the Cargo crates (or add generated
  resource blocks) before submitting to a tap.
- Installs the binaries, `almari.desktop`, AppStream metadata and `almari.svg`.
