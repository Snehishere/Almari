<p align="center">
  <img src="packaging/almari.svg" alt="Almari logo" width="112" height="112">
</p>

<h1 align="center">Almari</h1>

<p align="center">
  <strong>One inventory for every application on your Linux system — and a safe way to remove them.</strong>
</p>

<p align="center">
  <a href="https://github.com/Snehishere/Almari/actions/workflows/ci.yml"><img src="https://github.com/Snehishere/Almari/actions/workflows/ci.yml/badge.svg" alt="CI status"></a>
  <a href="https://github.com/Snehishere/Almari/releases/latest"><img src="https://img.shields.io/github/v/release/Snehishere/Almari?sort=semver&display_name=tag" alt="Latest release"></a>
  <a href="https://github.com/Snehishere/Almari/releases"><img src="https://img.shields.io/github/downloads/Snehishere/Almari/total" alt="Total downloads"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/Snehishere/Almari" alt="MIT License"></a>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/rust-1.92%2B-orange?logo=rust&logoColor=white" alt="Rust 1.92+"></a>
  <a href="#requirements"><img src="https://img.shields.io/badge/platform-Linux-2ea44f?logo=linux&logoColor=white" alt="Platform: Linux"></a>
  <a href="CONTRIBUTING.md"><img src="https://img.shields.io/badge/PRs-welcome-brightgreen" alt="PRs welcome"></a>
</p>

<p align="center">
  A native GNOME app, a terminal dashboard, and a CLI — one Rust engine that discovers,
  deduplicates, keeps up to date, and safely uninstalls software from
  <strong>17 package sources</strong>.
</p>

---

## Table of Contents

- [Demo](#demo)
- [Install](#install)
  - [Quick install](#quick-install)
  - [Native packages](#native-packages)
  - [Uninstall](#uninstall)
- [Frontends](#frontends)
- [Highlights](#highlights)
- [Repository layout](#repository-layout)
- [Supported providers](#supported-providers)
- [How it works](#how-it-works)
  - [Discovery](#discovery)
  - [Deduplication](#deduplication)
  - [Updates](#updates)
  - [Safety model](#safety-model)
- [Building from source](#building-from-source)
  - [Requirements](#requirements)
  - [Build](#build)
  - [Building against a custom GTK sysroot](#building-against-a-custom-gtk-sysroot)
- [Usage](#usage)
  - [CLI](#cli)
  - [TUI](#tui)
  - [GUI](#gui)
- [Testing](#testing)
- [Known limitations](#known-limitations)
- [Contributing](#contributing)
- [Security](#security)
- [License](#license)
- [Star History](#star-history)

## Demo

A quick tour of the GUI, TUI, and CLI:

https://github.com/user-attachments/assets/7a2c0bd7-df7c-4a24-b2c8-e34ca8007b28

## Install

### Quick install

Works on every Linux distribution — GUI, TUI, and CLI, with no `sudo` required:

```bash
curl -fsSL https://github.com/Snehishere/Almari/releases/latest/download/install.sh | sh
```

The installer detects `x86_64` or `aarch64` and glibc or musl, downloads the
matching latest release archive, and installs:

- `almari-gui`, `almari-tui`, and `almari` into `~/.local/bin` (or `$XDG_BIN_HOME`)
- the desktop entry, icon, and AppStream metadata into `~/.local/share` (or `$XDG_DATA_HOME`)
- refreshed desktop and icon caches

After installation, open your app launcher and search for **Almari**, or run
`almari` / `almari-tui`.

> [!NOTE]
> The GUI needs GTK 4.12+ and libadwaita 1.5+ on the host (Ubuntu 24.04+, Debian 13+,
> Fedora 40+, current Arch and openSUSE). The CLI, TUI, and core engine have no GTK
> dependency.

### Native packages

Prebuilt **v0.3.0** packages for every supported distribution and architecture are
attached to the [v0.3.0 release](https://github.com/Snehishere/Almari/releases/tag/v0.3.0)
(release notes: [`CHANGELOG.md`](CHANGELOG.md#030---2027-01-01)):

| Distribution | Architecture | Download | Install |
| --- | --- | --- | --- |
| **Debian / Ubuntu / Mint / Pop!_OS** | x86_64 | [`almari_0.3.0_amd64.deb`](https://github.com/Snehishere/Almari/releases/download/v0.3.0/almari_0.3.0_amd64.deb) | `sudo apt install ./almari_0.3.0_amd64.deb` |
| **Debian / Ubuntu / Mint / Pop!_OS** | arm64 | [`almari_0.3.0_arm64.deb`](https://github.com/Snehishere/Almari/releases/download/v0.3.0/almari_0.3.0_arm64.deb) | `sudo apt install ./almari_0.3.0_arm64.deb` |
| **Fedora / RHEL / Rocky / AlmaLinux** | x86_64 | [`almari-0.3.0-1.x86_64.rpm`](https://github.com/Snehishere/Almari/releases/download/v0.3.0/almari-0.3.0-1.x86_64.rpm) | `sudo dnf install ./almari-0.3.0-1.x86_64.rpm` |
| **Fedora / RHEL / Rocky / AlmaLinux** | aarch64 | [`almari-0.3.0-1.aarch64.rpm`](https://github.com/Snehishere/Almari/releases/download/v0.3.0/almari-0.3.0-1.aarch64.rpm) | `sudo dnf install ./almari-0.3.0-1.aarch64.rpm` |
| **openSUSE Tumbleweed / Leap 16+** | x86_64 | [`almari-0.3.0-1.opensuse.x86_64.rpm`](https://github.com/Snehishere/Almari/releases/download/v0.3.0/almari-0.3.0-1.opensuse.x86_64.rpm) | `sudo zypper install ./almari-0.3.0-1.opensuse.x86_64.rpm` |
| **openSUSE Tumbleweed / Leap 16+** | aarch64 | [`almari-0.3.0-1.opensuse.aarch64.rpm`](https://github.com/Snehishere/Almari/releases/download/v0.3.0/almari-0.3.0-1.opensuse.aarch64.rpm) | `sudo zypper install ./almari-0.3.0-1.opensuse.aarch64.rpm` |
| **Arch Linux / Manjaro / EndeavourOS** | x86_64 | [`almari-0.3.0-1.x86_64.pkg.tar.zst`](https://github.com/Snehishere/Almari/releases/download/v0.3.0/almari-0.3.0-1.x86_64.pkg.tar.zst) | `sudo pacman -U ./almari-0.3.0-1.x86_64.pkg.tar.zst` |
| **Arch Linux / Manjaro / EndeavourOS** | aarch64 | [`almari-0.3.0-1.aarch64.pkg.tar.zst`](https://github.com/Snehishere/Almari/releases/download/v0.3.0/almari-0.3.0-1.aarch64.pkg.tar.zst) | `sudo pacman -U ./almari-0.3.0-1.aarch64.pkg.tar.zst` |
| **Alpine Linux** | x86_64 | [`almari-0.3.0-r0-x86_64.apk`](https://github.com/Snehishere/Almari/releases/download/v0.3.0/almari-0.3.0-r0-x86_64.apk) | `sudo apk add --allow-untrusted ./almari-0.3.0-r0-x86_64.apk` |
| **Alpine Linux** | aarch64 | [`almari-0.3.0-r0-aarch64.apk`](https://github.com/Snehishere/Almari/releases/download/v0.3.0/almari-0.3.0-r0-aarch64.apk) | `sudo apk add --allow-untrusted ./almari-0.3.0-r0-aarch64.apk` |
| **Generic Linux archive** (glibc 2.39+) | x86_64 | [`almari-x86_64-unknown-linux-gnu.tar.gz`](https://github.com/Snehishere/Almari/releases/download/v0.3.0/almari-x86_64-unknown-linux-gnu.tar.gz) | `tar -xzf almari-x86_64-unknown-linux-gnu.tar.gz` then run `./almari-gui`, `./almari-tui` or `./almari` |
| **Generic Linux archive** (glibc 2.39+) | aarch64 | [`almari-aarch64-unknown-linux-gnu.tar.gz`](https://github.com/Snehishere/Almari/releases/download/v0.3.0/almari-aarch64-unknown-linux-gnu.tar.gz) | `tar -xzf almari-aarch64-unknown-linux-gnu.tar.gz` then run `./almari-gui`, `./almari-tui` or `./almari` |
| **Generic Linux archive** (musl) | x86_64 | [`almari-x86_64-unknown-linux-musl.tar.gz`](https://github.com/Snehishere/Almari/releases/download/v0.3.0/almari-x86_64-unknown-linux-musl.tar.gz) | `tar -xzf almari-x86_64-unknown-linux-musl.tar.gz` then run `./almari-gui`, `./almari-tui` or `./almari` |
| **Generic Linux archive** (musl) | aarch64 | [`almari-aarch64-unknown-linux-musl.tar.gz`](https://github.com/Snehishere/Almari/releases/download/v0.3.0/almari-aarch64-unknown-linux-musl.tar.gz) | `tar -xzf almari-aarch64-unknown-linux-musl.tar.gz` then run `./almari-gui`, `./almari-tui` or `./almari` |
| **Installer scripts** | all | [`install.sh`](https://github.com/Snehishere/Almari/releases/latest/download/install.sh) / [`uninstall.sh`](https://github.com/Snehishere/Almari/releases/latest/download/uninstall.sh) | always downloads the latest release |
| **Checksums** | all | [`SHA256SUMS`](https://github.com/Snehishere/Almari/releases/download/v0.3.0/SHA256SUMS) | `sha256sum -c SHA256SUMS` |

The `.deb`, `.rpm`, openSUSE `.rpm`, Arch `.pkg.tar.zst` and Alpine `.apk` packages
install `almari`, `almari-tui`, `almari-gui`, the desktop entry, icon, AppStream
metadata and license system-wide. The generic archives contain the three binaries
plus the desktop assets and `LICENSE` at the archive root; `install.sh` (above)
detects your architecture and glibc/musl, downloads the matching latest archive,
and installs everything under `$XDG_BIN_HOME` / `$XDG_DATA_HOME`. The GUI binary
needs GTK 4.12+ and libadwaita 1.5+ on the host; the CLI, TUI and core engine have
no GTK dependency. glibc binaries are built on Ubuntu 24.04 and require glibc
2.39+; musl binaries and `.apk` packages are built natively on Alpine.

Distribution-specific options for v0.3.0:

- **Arch Linux / Manjaro / EndeavourOS** — install the `.pkg.tar.zst` above, use
  the AUR `almari-bin` (`packaging/aur/PKGBUILD`), or use the generic archive.
- **Fedora / RHEL** — COPR repository: `sudo dnf copr enable snehishere/almari && sudo dnf install almari`,
  or install the RPM above directly.
- **openSUSE Tumbleweed / Leap 16+** — install the openSUSE RPM above.
- **Alpine Linux** — install the `.apk` above, use the musl archive, or run `install.sh`.
- **NixOS and other distributions** — use the generic archive (or `install.sh`) with
  GTK 4.12+/libadwaita 1.5+ installed, or [build from source](#building-from-source).
- **Homebrew on Linux** — formula template in `packaging/homebrew/almari.rb`
  (source build; see [`packaging/README.md`](packaging/README.md)).
- **Flatpak** — local manifest `packaging/flatpak/io.github.almari.Almari.yaml`
  (host-access notes in [`packaging/README.md`](packaging/README.md)).
- **From source** — see [Building from source](#building-from-source), or run
  `packaging/install-local.sh target/release`.
- **Packaging recipes** — AUR `PKGBUILD`, Fedora COPR spec, Debian packaging tree,
  Arch and Alpine build recipes, openSUSE nFPM config, Flatpak manifest, and
  Homebrew formula live in [`packaging/`](packaging/README.md).

Every release also publishes a `SHA256SUMS` asset covering the tarballs, `.deb`,
`.rpm`, Arch and Alpine packages, plus `install.sh` and `uninstall.sh` — the
built-in self-updater (`almari self-update`) verifies downloads against it before
replacing user-space binaries.

### Uninstall

To remove an installation created by `install.sh`:

```bash
curl -fsSL https://github.com/Snehishere/Almari/releases/latest/download/uninstall.sh | sh
```

## Frontends

Almari is a Rust workspace that discovers installed GUI and CLI applications across
17 package sources, merges duplicates into a single canonical list, and ships three
frontends over the same core engine:

| Binary | Interface | Description |
| --- | --- | --- |
| `almari-gui` | **GNOME app** (GTK 4 + libadwaita) | Native Adwaita window with real app icons, source badges, sidebar filters (incl. *Updates available*, *Pinned*, *Orphaned / Broken*), live fuzzy search, detail inspector with quick actions, update banners, dry-run uninstall dialog with typed confirmation for protected components, Check Updates / Update All, snapshots & diff, Preferences, a first-run Quick Guide and What's New dialogs, and JSON/CSV/Markdown/reinstall-script export. |
| `almari-tui` | **Terminal dashboard** (`ratatui` + `crossterm`) | Keyboard-driven list + detail pane, fuzzy search, filter chips, update badges and a dismissible Almari-update banner, dry-run preview modal with an opt-in data-cleanup toggle, typed confirmation for protected apps, pinning, snapshots, diff, What's New and the Quick Guide, background scans. |
| `almari` | **CLI** (`clap`) | Human-readable tables and `--json` output, filters (`--updates`, `--pinned`, `--broken`, `--sort`), provider status, detailed `show`, safe `uninstall` with `--dry-run` and `--purge-data`, `updates`, `update`, `pin`/`unpin`, `snapshot`, `diff`, `export`, `changelog`, `guide` and `self-update`. |

## Highlights

- **17 providers**: DNF (RPM), APT (DEB), Pacman, Zypper, APK, Nix, Flatpak, Snap,
  AppImage, Distrobox, Cargo, pipx, npm, Homebrew, mise, `~/.local/bin`, and
  standalone XDG `.desktop` entries.
- **Parallel, timeout-bounded discovery** (`rayon`): every subprocess has a strict
  timeout, so a locked package database or hung network mount never freezes a scan.
- **4-stage deduplication**: Flatpak/Snap desktop-entry merge → native executable
  ownership lookup → normalized-name fallback → GUI/CLI/Other classification. Each
  application appears once, wearing all of its sources (e.g. `Flatpak + Desktop entry`).
- **One canonical model**: `InstalledApp`, `AppType { Gui, Cli, Hybrid, Container }`,
  `SourceKind` (17 variants), `UninstallPlan`, `UninstallResult`, `UpdateInfo`.
- **Update aware**: read-only update checks for 13 providers, per-app and grouped
  *Update All* commands, pinning to skip apps, and opt-in background auto-updates.
  Arch Linux batch updates always run a full `pacman -Syu` — never a partial upgrade.
- **Self-updater**: detects how Almari was installed, verifies the SHA-256 checksum
  from the release `SHA256SUMS` before extracting, atomically replaces user-space
  binaries, and prints the exact package-manager command for packaged installs.
- **Rich details**: versions, descriptions, install locations, icons, source
  provenance, install dates, installed sizes, leftover data paths, update info and
  pin state — shown in the CLI `show` view, TUI inspector, and GUI list/detail pane.
- **Safety-first uninstall**: dry-run simulation first, reverse-dependency impact
  preview, warnings when more than 3 additional packages would be removed,
  protected-component detection with typed-name confirmation, `pkexec` only for the
  single system uninstall command (argv vectors only — never a shell),
  source-specific caveat warnings, opt-in leftover-data cleanup via the XDG Trash,
  and post-removal verification that re-queries only the owning provider.
- **Inventory history**: labeled point-in-time snapshots with diff
  (+ added, − removed, ↑ upgraded) and export as JSON, CSV, Markdown, or an
  executable reinstall shell script.
- **Built-in onboarding**: a 4-step Quick Guide, embedded offline release notes
  (`almari changelog`, What's New dialogs), and orphaned `.desktop`/broken
  `~/.local/bin` symlink detection with Trash-based cleanup.
- **Fixture-tested parsers**: 186 core unit tests, 12 provider-parser integration
  tests, 5 CLI tests and 23 TUI tests (including `TestBackend` render checks across
  wide, compact and tiny terminals, column alignment, wide Unicode text, modal
  scrolling, multi-row footers, sidebar overflow hints, mouse clicks/wheel and
  scrolling) run against synthetic fixtures covering every provider output
  format — no real host data in tests.

## Repository layout

```text
almari/
├── Cargo.toml                  # workspace: core, cli, tui, gui
├── install.sh                  # one-line universal installer (GUI + TUI + CLI)
├── uninstall.sh                # removes an install.sh installation
├── .github/
│   ├── workflows/ci.yml        # build + test on pushes and pull requests
│   ├── workflows/release.yml   # tagged releases: all distro packages + installer scripts
│   ├── ISSUE_TEMPLATE/         # bug report and feature request forms
│   └── PULL_REQUEST_TEMPLATE.md
├── crates/
│   ├── core/                   # discovery, dedupe, updates, safety and uninstall engine
│   │   ├── src/
│   │   │   ├── lib.rs          # public API: scan_all(), scan_with_cache(), ScanReport
│   │   │   ├── model.rs        # InstalledApp, AppType, SourceKind, UninstallPlan/Result
│   │   │   ├── exec.rs         # CommandRunner trait, SystemRunner, strict timeouts
│   │   │   ├── desktop.rs      # XDG .desktop parser + icon resolver
│   │   │   ├── dedupe.rs       # 4-stage merge pipeline
│   │   │   ├── filter.rs       # shared filter/search/fuzzy/sort logic for all frontends
│   │   │   ├── cache.rs        # optional snapshot cache in XDG_CACHE_HOME (schema v3)
│   │   │   ├── update.rs       # update specs, read-only checks, Update All planning
│   │   │   ├── self_update.rs  # Almari self-updater with SHA-256 verification
│   │   │   ├── uninstall.rs    # plan builder, impact, protected check, execution + verification
│   │   │   ├── data_paths.rs   # leftover user data/config path detection
│   │   │   ├── snapshot.rs     # inventory snapshots + diff engine
│   │   │   ├── export.rs       # JSON / CSV / Markdown / reinstall script export
│   │   │   ├── config.rs       # pins + auto-update prefs in XDG config
│   │   │   ├── state.rs        # seen versions, tutorial, update-check timestamps
│   │   │   ├── changelog.rs    # embedded release notes for What's New
│   │   │   ├── guide.rs        # built-in 4-step Quick Guide
│   │   │   └── providers/      # one module per ecosystem + registry
│   │   └── tests/              # provider update-parser tests + 33 synthetic fixtures
│   ├── cli/src/main.rs         # `almari`
│   ├── tui/src/main.rs         # `almari-tui`
│   └── gui/
│       ├── assets/             # Almari SVG app icon
│       └── src/{main,view,style}.rs   # `almari-gui`
├── packaging/                  # nFPM, AUR, COPR/RPM, Arch, Alpine, Debian, Flatpak, Homebrew, assets
│   ├── almari.desktop          # XDG desktop entry (Exec=almari-gui)
│   ├── almari.svg              # scalable app icon
│   ├── nfpm.yaml               # .deb / Fedora .rpm package definition for CI
│   ├── nfpm-suse.yaml          # openSUSE .rpm package definition for CI
│   ├── arch/build-package.sh   # Arch .pkg.tar.zst builder for CI
│   ├── alpine/APKBUILD         # Alpine .apk recipe for CI
│   ├── aur/PKGBUILD            # Arch AUR almari-bin
│   ├── rpm/almari.spec         # Fedora COPR / RPM spec
│   └── debian/                 # full Debian packaging tree
├── CONTRIBUTING.md
├── CODE_OF_CONDUCT.md
├── SECURITY.md
├── CHANGELOG.md
├── LICENSE
└── README.md
```

## Supported providers

Every provider is queried only when its tool/data directory is present; missing tools
are simply reported as unavailable in `almari sources`. The same binary therefore
runs on any Linux distribution.

| Source | Selector | Systems / ecosystems | Uninstall command | Dry-run preview |
| --- | --- | --- | --- | --- |
| DNF | `dnf` | Fedora, RHEL, Alma, Rocky, … | `pkexec dnf remove -y <id>` | `dnf remove --setopt=tsflags=test <id>`, falling back to `dnf remove --assumeno <id>` (a refused full preview still yields the removal list) |
| APT | `apt` | Debian, Ubuntu, Mint, Pop!_OS, … | `pkexec apt-get remove -y <id>` | `apt-get remove -s <id>` |
| Pacman | `pacman` | Arch, Manjaro, EndeavourOS, CachyOS, … | `pkexec pacman -Rns <id>` | `pacman -Rns --print --print-format %n <id>` |
| Zypper | `zypper` | openSUSE Tumbleweed / Leap | `pkexec zypper remove -y <id>` | `zypper --non-interactive remove --dry-run <id>` |
| APK | `apk` | Alpine Linux | `pkexec apk del <id>` | `apk del -s <id>` |
| Nix | `nix` | Nix profile / NixOS user packages | `nix profile remove <selector>` / `nix-env -e <name>` | — |
| Flatpak | `flatpak` | All distributions | `flatpak uninstall -y --system\|--user [--installation=<name>] <id>` | — |
| Snap | `snap` | Distributions with snapd | `pkexec snap remove <id>` | — |
| AppImage | `appimage` | Portable AppImages in user dirs | `gio trash <path>` (moves to XDG trash; falls back to `rm --` with a warning) | — |
| Distrobox | `distrobox` | Containers + exported launchers | `distrobox rm -f <container>` (host side) or `gio trash` for exported launchers/wrappers | — |
| Cargo | `cargo` | `cargo install` packages | `cargo uninstall <name>` | — |
| pipx | `pipx` | pipx virtual environments | `pipx uninstall <venv>` | — |
| npm | `npm` | Global npm packages | `npm uninstall -g <name>` | — |
| Homebrew | `homebrew` | Homebrew on Linux | `brew uninstall <name>` | — |
| mise | `mise` | mise global toolchains (formerly rtx) | `mise uninstall --all <name>` | — |
| Local bin | `localbin` | `~/.local/bin` executables | `gio trash <path>` (falls back to `rm --` with a warning) | — |
| Desktop entry | `desktoponly` | Standalone `~/.local/share/applications/*.desktop` entries not owned by another source | — (no owning package) | — |

Source selector groups accepted by `--source` / `-s`: `native`, `universal`, `dev`,
`local`, `containers`, `desktop`, `all`.

## How it works

### Discovery

`scan_all()` runs every available provider in parallel with `rayon`. Each provider
returns `InstalledApp` records built from the *explicitly installed* views of its
ecosystem (no libraries or dependencies), with a stable `uid` of the form
`<source>:<id>` (e.g. `dnf:bash`, `flatpak:com.rafaelmardojai.Blanket`).
A `ScanReport` carries the merged apps, per-provider diagnostics and timings.

Provider-specific discovery notes:

- **Flatpak** queries `name,application,version,origin,installation,size,description`
  (falling back automatically to the original 5-column query on older Flatpak
  releases), so apps carry installed size and description. System installations use
  the canonical UID `flatpak:<app-id>`; user and custom installations append
  `@<installation>` (e.g. `flatpak:com.example.App@user`,
  `flatpak:org.example.App@fedora`). The same app installed in two installations is
  kept as two distinct records; removing one never hides the other. Custom
  installations uninstall with `--installation=<name>`.
- **Snap** filters infrastructure snaps (`snapd`, `snapd-desktop-integration`,
  `core*`/`bare` bases, `gnome-*`/`mesa-*` runtime content, `kde-frameworks-*`,
  `gtk-common-themes`) and surfaces meaningful notes such as `classic` or
  `disabled` in the origin detail.
- **npm** derives the global bin directory from npm's reported library path
  (`<prefix>/lib/node_modules` → `<prefix>/bin`), handling system prefixes and NVM.
- **Homebrew** discovers explicitly installed top-level formulae via
  `brew leaves --installed-on-request` and joins versions from `brew list --versions`,
  falling back to `--formula` and then plain `--versions` on older Homebrew releases.
- **mise** reads globally configured tools from `mise ls --global --installed --json`
  (falling back to `mise ls --installed --json` on older releases), skips records
  marked `installed: false`, prefers the active version when several versions are
  installed, and uninstalls the whole tool with `mise uninstall --all <name>`.
- **Distrobox** exported CLI wrappers live in a `distrobox:cli:<file>` UID
  namespace so an exported wrapper named like its container never collides with
  the container record.
- **Desktop entries** honor `OnlyShowIn` / `NotShowIn` when `XDG_CURRENT_DESKTOP` is
  set; unreadable or malformed higher-priority files do not shadow valid entries,
  while valid `Hidden=true`/`NoDisplay=true` overrides still do.

### Deduplication

1. **Exact ID match (Flatpak / Snap)** — a `.desktop` file whose basename starts with
   a Flatpak/Snap app ID contributes its display name, icon and comment to that app,
   and the standalone desktop record is dropped.
2. **Executable path ownership (native packages)** — all unique `Exec=` binaries are
   batched into a single ownership query per native manager (`rpm -qf`, `dpkg -S`,
   `pacman -Qo`), merging the desktop entry with its owning package.
3. **Normalized-name fallback** — remaining desktop entries are matched against
   user-installed packages by normalized executable basename.
4. **CLI vs Other classification** — packages with no desktop entry and no
   user-facing executable are flagged `is_other` and hidden from the default views
   (shown only with `--all` in the CLI or the *Other / System* chip in the TUI/GUI).

### Updates

Update checks are read-only queries of each provider's "what is upgradable?" view
with a strict 15 s timeout — nothing is ever installed by a check. Providers without
an upgradable view (Nix, AppImage, `~/.local/bin`, desktop entries) are skipped.

| Source | Update check | Update command (per app) |
| --- | --- | --- |
| DNF | `dnf check-update -q` | `pkexec dnf upgrade -y <id>` |
| APT | `apt list --upgradable` | `pkexec apt-get install --only-upgrade -y <id>` |
| Pacman | `pacman -Qu` | `pkexec pacman -S --needed --noconfirm <id>` (single, with a partial-upgrade warning) |
| Zypper | `zypper --non-interactive list-updates` | `pkexec zypper --non-interactive update <id>` |
| APK | `apk version -l '<'` | `pkexec apk upgrade <id>` |
| Flatpak | `flatpak remote-ls --updates` per installation | `flatpak update -y [--system\|--user\|--installation=<name>] <id>` |
| Snap | `snap refresh --list` | `pkexec snap refresh <id>` |
| Cargo | `cargo install-update --list` | `cargo install <name>` |
| pipx | `pipx list --json` + PyPI metadata | `pipx upgrade <venv>` |
| npm | `npm outdated --json` (global) | `npm update -g <name>` |
| Homebrew | `brew outdated --json` | `brew upgrade <name>` |
| mise | `mise outdated --global --json` | `mise upgrade <name>` |
| Distrobox | per-container package check | `distrobox upgrade <container>` |

**Update All** groups apps by provider into one command per group (e.g. a single
`pkexec dnf upgrade -y …` for all native Fedora apps) and skips pinned UIDs. On
Arch Linux the group command is always a full `pacman -Syu` — Almari never runs
partial upgrades (`pacman -Sy <pkg>`) — and single-package pacman updates carry an
explicit partial-upgrade warning.

Pinning and automatic behaviour live in `$XDG_CONFIG_HOME/almari/config.toml`:
`pinned_uids` plus `auto_check_updates` (default on, every 6 h),
`auto_update_userspace` / `auto_update_system` (default off) and
`auto_check_self_update` / `auto_self_update` for Almari itself. Automatic updates
save a snapshot first. Launch-tracking state (seen versions, tutorial, last check
timestamps) lives in `$XDG_STATE_HOME/almari/state.json`.

**Self-update** (`almari self-update`, the GUI banner and Preferences) detects how
Almari was installed — `rpm -qf` / `dpkg -S` / `pacman -Qo` ownership, a Homebrew
prefix, or a user-space `~/.local/bin` install — then either prints the exact
package-manager upgrade command (packaged installs are never overwritten) or
downloads the latest GitHub release archive after verifying its SHA-256 checksum
against the release `SHA256SUMS` asset, and atomically replaces the user-space
binaries and refreshes the desktop entry/icon caches.

### Safety model

Every uninstall goes through the same pipeline in all three frontends:

1. **Plan (`build_uninstall_plan`)** — runs the provider's uninstall simulation
   when available and parses the packages that would be removed. A failure never
   aborts: the preview records the error and shows the exact planned command.
2. **Warnings** — removal of more than 3 additional packages, protected system
   components (desktop shells, display managers, `systemd`, `sudo`, `polkit`, network
   and audio stacks, kernels, …), and protected packages appearing as dependencies
   of the preview all produce explicit warnings and raise the protection level.
   Source-specific caveats are surfaced too: no dry-run preview available, a
   Distrobox export removes only the launcher/wrapper (not the app inside the
   container), moving files without a trash tool would permanently delete them,
   AppImages are single user files, local binaries are unmanaged, and a dry-run that
   could not be generated is called out explicitly. Nix uninstalls run without
   `pkexec` (user profile).
3. **Typed confirmation** — protected plans require typing the exact package ID.
   The GUI/TUI gate the confirm button on an exact match; the CLI accepts
   `--confirm-name <ID>` or asks interactively.
4. **Execution** — executes the prepared `argv` vector directly; no shell is
   involved. The command is escalated through `pkexec` only when the source
   requires it (native package managers and Snap), and only for that single command.
   The same rules govern update and self-update commands.
5. **Verification** — after a successful exit, Almari re-queries only the owning
   provider to confirm the application disappeared, and reports the result.

**Almari never uninstalls anything without an explicit confirmation.** Dry-run previews
(`--dry-run`, the TUI/GUI preview dialogs) never modify the system.

**Data cleanup is always opt-in.** Uninstalls list the leftover user data/config
paths they would remove, but only delete them when you explicitly tick
"Also remove user data/config" (TUI `Tab` toggle, GUI switch, CLI `--purge-data`) —
and even then files are moved to the XDG Trash (`trash-put`/`gio trash`) whenever a
trash tool is available, with a clear warning when a permanent `rm` fallback is used.

## Building from source

### Requirements

- Linux, Rust **1.92+** (required by `gtk4-rs` 0.11), a C compiler and `pkg-config`.
- For the GUI only: **GTK 4.12+** and **libadwaita 1.5+** development packages.
  The core engine, CLI and TUI do **not** need GTK.

```bash
# Fedora
sudo dnf install gcc gcc-c++ pkgconf-pkg-config gtk4-devel libadwaita-devel

# Debian / Ubuntu (Ubuntu 24.04+ and Debian 13+ ship libadwaita 1.5+)
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev

# Arch / Manjaro
sudo pacman -S --needed base-devel pkgconf gtk4 libadwaita
```

### Build

Build everything:

```bash
cargo build --release --workspace
# binaries: target/release/{almari,almari-tui,almari-gui}
```

Build without the GUI (no GTK needed):

```bash
cargo build --release -p almari-cli -p almari-tui
```

Install for the current user and appear in the GNOME app grid:

```bash
packaging/install-local.sh target/release
```

### Building against a custom GTK sysroot

If your distribution's GTK is older than 4.12 / libadwaita older than 1.5, build the
GUI against a newer sysroot and point `pkg-config` at it:

```bash
export PATH="$HOME/.cargo/bin:$PATH"
S=/path/to/gtk-sysroot
export PKG_CONFIG_PATH=/path/to/extra-pkgconfig:$S/usr/lib64/pkgconfig
export PKG_CONFIG_SYSROOT_DIR=$S
export LIBRARY_PATH=/path/to/link-shims:$S/usr/lib64
cargo build -p almari-gui
```

On a current distribution none of this is necessary — a plain `cargo build --release`
works.

## Usage

### CLI

```bash
almari                       # table of user-facing applications
almari --json                # full JSON array of InstalledApp
almari --type gui            # GUI applications (includes GUI + CLI hybrids)
almari --type cli            # command-line tools (includes hybrids)
almari --source flatpak,snap # filter by source or group (native, universal, dev, …)
almari --search "video player"
almari --all                 # include hidden system/meta packages
almari --cache 300           # reuse an inventory snapshot up to 5 minutes old
almari --updates             # only apps with an available update
almari --pinned              # only apps pinned in the Almari config
almari --broken              # only orphaned .desktop entries / broken local symlinks
almari --sort size           # sort by name, size, date or source

almari sources               # provider availability, counts, timing, errors
almari show dnf:bash         # every known field for one application
almari uninstall flatpak:com.rafaelmardojai.Blanket --dry-run
almari uninstall dnf:some-tool            # preview, then y/N confirmation
almari uninstall dnf:bash --confirm-name bash
almari uninstall dnf:some-tool --purge-data   # also move leftover data to Trash

almari updates               # check every provider, print a summary table
almari update dnf:some-tool  # update one application (preview + confirmation)
almari update --all          # update every unpinned app, grouped by provider
almari update --all --dry-run    # print the grouped commands without running them
almari pin dnf:some-tool     # pin: Update All will skip it
almari unpin dnf:some-tool

almari snapshot save --label baseline   # snapshot the current inventory
almari snapshot list                    # saved snapshots, newest first
almari diff baseline         # diff a snapshot (default: latest) against now
almari export --format markdown         # json | csv | markdown | script
almari export --format script --output reinstall.sh

almari changelog             # embedded What's New release notes (offline)
almari guide                 # the built-in quick-start guide
almari self-update --check   # check GitHub for a newer Almari release
almari self-update           # verify + apply (user-space) or print the upgrade command
```

Notes:

- `--cache <seconds>` uses `$XDG_CACHE_HOME/almari/inventory.json` when it is at
  most that old; otherwise a live scan runs and refreshes it. Snapshots store both
  the apps and the per-provider diagnostics, so cache hits keep `almari sources`
  and provider counts accurate. `--cache 0` forces a live scan. The TUI and GUI
  always run live scans.
- `uninstall` always prints the dry-run preview first. `--yes` skips the yes/no
  prompt only for non-protected apps; protected components still need
  `--confirm-name` (or interactive typing).
- `update <uid>` and `update --all` print the exact commands first; `--yes` skips
  the confirmation, `--dry-run` prints commands only. Pinned apps are always
  skipped by `--all`.
- `--source`, `--type`, `--updates`, `--pinned`, `--broken` and `--sort` apply to
  `list`, `updates`, `update`, `snapshot save`, `diff` and `export`.
- `diff` matches snapshots by filename, label or substring and shows
  **+ added**, **− removed** and **↑ upgraded** applications.

### TUI

The terminal dashboard uses a clean three-pane layout with rounded panels
(filters sidebar · application list · inspector), a top bar with the Almari
version, active filter, app counts and an updates-available pill, an
always-visible search bar, and a context-aware keycap footer. Navigation stays
direct: arrows always move the app list, `Tab`/`←→` cycle through the sidebar
filters (categories, then sources), and `Enter` opens a scrollable Details
modal. Terminals narrower than 100 columns hide the right-hand inspector and
rely on the Details modal.

| Key | Action |
| --- | --- |
| `↑`/`k`, `↓`/`j` | Move selection in the application list |
| `PgUp`/`PgDn`, `Home`/`End` (`g`/`G`) | Jump in the application list |
| `Tab` / `→`/`l`, `Shift+Tab` / `←`/`h` | Next / previous filter — cycles through categories, then every source, applying immediately |
| `1`–`9`, `e`, `P`, `b` | Jump to a category (All … Other / System, **U**pdates, **P**inned, **B**roken) |
| `/` | Focus the live fuzzy search bar (`Enter`/`Esc` leave, `Ctrl+U` clear while editing) |
| `Esc` | Close the Details modal, clear the search, or dismiss the banner |
| `Enter` | Open the scrollable Details modal (`↑↓`/`PgUp`/`PgDn` scroll, `Esc` closes) |
| `s` | Cycle sort order (name → size → install date → source) |
| `u` | Update the selected application (confirm modal with the exact command) |
| `U` | Update All (skips pinned apps, grouped by provider) |
| `R` | Re-check updates in the background |
| `p` | Pin / unpin the selected application |
| `c` | Copy the update or uninstall command (the status line says which) |
| `L` | Launch the selected GUI application |
| `o` | Open the selected app's data/config folder |
| `D` | Diff the latest snapshot against the current inventory |
| `S` | Save a snapshot of the current inventory |
| `W` | What's New release notes |
| `?` | Quick Guide (first run) / shortcut help (`F1`) |
| `d`, `x` or `Delete` | Build the dry-run uninstall preview and open the confirmation modal |
| `r` or `F5` | Rescan all providers |
| `q`, `Ctrl+C` | Quit |
| In preview: `Enter` | Confirm and run (protected apps require typing the package ID first) |
| In preview: `Tab` | Toggle "Also remove user data/config" (off by default; moved to Trash) |
| In preview: `Esc` | Cancel — nothing changes |
| Mouse | Click a sidebar filter or app row to select it; the wheel scrolls the sidebar, list or Inspector under the pointer |

The sidebar lists categories (All, GUI, CLI, Hybrid, Flatpak, Native, Dev tools,
Distrobox, Other / System, Updates, Pinned, Broken) and every **source** present
in the inventory (Flatpak, DNF, AppImage, Distrobox, …) with right-aligned item
counts and color-coded dots. When it overflows, a `▼ more · Tab` hint marks
entries below and cycling with `Tab`/`←→` scrolls them into view. Each list row
shows the name (with pinned/broken markers), a subtle description when space
allows, the source as colored text, a colored version column (`↑ 1.2.3` in
orange when an update is available, matching the GUI) and the right-aligned size; only the selected
row is highlighted. The Inspector shows the selected app's full details and
scrolls with the mouse wheel (with a `1-15/24` range in its title when content
overflows). All modals (uninstall preview, Update, Update All, snapshots/diff,
help, Details and the Quick Guide) are centered floating panels with rounded
accent borders, and the bottom keycap bar updates its hints for search mode and
open modals. The palette uses theme-safe defaults with colored source/type
accents and standard Unicode symbols. The TUI opens with the Quick Guide on
first run, shows a dismissible What's New / Almari-update banner, auto-checks
updates on an interval, and restores the terminal around uninstall/update
commands so `pkexec` password prompts work normally.

### GUI

A native GNOME (Adwaita) application; dark and light styles follow the system theme.

- **First run & upgrades**: a 4-card Welcome / Quick Guide `AdwDialog` on first
  launch, a one-time "What's New in Almari v0.3.0" dialog after upgrading, and a
  dismissible top banner when a newer Almari release is available (with
  *Update Almari* for user-space installs or *View Command* otherwise).
- **Header bar**: sidebar toggle, window title or search entry, **Check Updates**
  and **Update All** buttons, a **Sort** dropdown (name, size, install date,
  source), refresh button, search toggle, and a main menu with Rescan,
  Save Snapshot, View Diff, Export as JSON…, Export as CSV…, Export Reinstall
  Script…, Preferences, What's New, Quick Guide, Keyboard Shortcuts, About Almari
  and Quit.
- **Sidebar**: category filters with live counts — All applications, **Updates
  available**, **Pinned**, **Orphaned / Broken**, GUI applications, Command-line
  tools, Hybrid, Containers, Other / System — then every source with records
  (DNF, Local bin, Desktop entry, Flatpak, …), plus a footer with provider count,
  scan duration, record count and scan time.
- **Application list**: real XDG/Flatpak icons (with category fallbacks and initials),
  name, source badges, type, version, installed size and an **update badge**
  (`3.2.1 → 3.3.0`) when an update is available. Single click inspects,
  double-click or `Enter` opens the uninstall preview. Live fuzzy search scores
  matches across names, IDs, descriptions, versions and origins.
- **Detail pane**: identity, badges (including *Protected* and *Pinned*), an
  **Update available** banner with *Update* and *Pin* buttons, description, every
  field (package ID, version, install date, installed size, type, origin,
  executable, desktop file, icon, sources, UID, parent Distrobox container,
  leftover data paths), quick actions (**Launch**, **Open Data Folder**,
  **Copy Uninstall Command**, and **Copy Update Command** when an update is
  available), and the planned uninstall command (plus dry-run command when the
  provider supports one) with a copy button.
- **Uninstall dialog**: dry-run preview with status and output, warnings and
  protected-component card, the packages that would be removed including reverse
  dependencies (with the target marked), the exact planned command, an
  **"Also remove user data/config"** switch (off by default; enabled paths are
  moved to Trash), and Cancel / Uninstall buttons. Protected components require
  typing the package ID before the destructive button enables.
- **Preferences** (Ctrl+comma or the menu): auto-check for updates and the check
  interval, opt-in auto-update of user-space apps and system packages, Almari
  self-update checks and application, and automatic pre-update snapshots.
- **Export**: writes the current filtered view as JSON, CSV, Markdown or a
  reinstall shell script via the native file dialog.
- **Toasts**: scan completion, update results, export status, uninstall result.

| Shortcut | Action |
| --- | --- |
| `Ctrl+F` | Focus search |
| `F5` / `Ctrl+R` | Rescan |
| `Ctrl+U` | Check for updates |
| `Ctrl+Shift+U` | Update All |
| `Ctrl+S` | Save snapshot |
| `Ctrl+D` | View snapshot diff |
| `Ctrl+comma` | Preferences |
| `F9` | Toggle sidebar |
| `Ctrl+Delete` | Uninstall preview for the selected app |
| `Ctrl+E` | Export visible apps as JSON |
| `Ctrl+Shift+E` | Export visible apps as CSV |
| `F1` | Keyboard shortcuts |
| `Ctrl+Q` | Quit |
| `↑`/`↓`, `Enter`, `Esc` | Navigate, open preview, close search/dialog |

## Testing

```bash
cargo test --workspace
```

- `crates/core` — 186 unit tests plus 12 integration tests in
  `crates/core/tests/update_parsers.rs`: every provider parser against 33 synthetic
  fixtures in `crates/core/tests/fixtures/`, per-provider update-check parsers
  (dnf, apt, pacman, zypper, apk, flatpak, snap, cargo install-update, npm, Homebrew, mise),
  scope-aware Flatpak commands, provider fallbacks (zypper/pacman dry-run, Flatpak
  columns, Homebrew leaves, desktop overrides), the 4-stage dedupe pipeline with
  partial ownership data, protected-package detection, dry-run planning, uninstall
  impact/reverse dependencies and source warnings with mock command runners,
  opt-in leftover-data cleanup, filters/fuzzy search/sorting, config and state
  persistence, snapshots and diff, exports (JSON/CSV/Markdown/reinstall script),
  self-update version comparison/SHA-256 verification/install-method detection,
  broken `.desktop`/symlink detection, and cache snapshots with provider reports.
- `crates/cli`: 5 tests covering argument parsing (global flags, uninstall options,
  v0.3.0 subcommands and flags), filter building and sort validation.
- `crates/tui`: 23 tests covering the Updates/Pinned/Broken chip filters, sort
  cycling, v0.3.0 detail metadata/update rendering, update-plan lines with the Arch
  partial-upgrade warning, data-path selection, sidebar source filtering and
  filter/source cycling, primary-provider-only cells and GUI-matched source colors,
  `TestBackend` render checks across wide (200×50/140×40), compact (80×24/60×20)
  and tiny terminals, column alignment and wide Unicode text, scrollable
  Help/Guide/Details/Preview/Update All modals, banner truncation, multi-row
  contextual footers, the sidebar overflow hint, mouse clicks and wheel scrolling.
- `crates/gui`: `cargo check`/`cargo build` with no unit tests (UI logic lives in
  the core library).

The live scan has been verified on Fedora 45 (dnf5, Flatpak, Distrobox, local
binaries, desktop entries, update checks via dnf and Flatpak); all other providers
are implemented from their documented command output and covered by fixture tests.
Nothing in the committed tests or fixtures depends on the host's real usernames
or installed apps.

CI runs the same workspace build and test suite on every push and pull request; see
[`.github/workflows/ci.yml`](.github/workflows/ci.yml).

## Known limitations

- **Flatpak** uninstall uses `flatpak uninstall -y` and offers no dry-run simulation;
  the preview dialog shows the exact command and a warning instead. User and custom
  installation records use scope-qualified UIDs (`flatpak:<id>@user`,
  `flatpak:<id>@<installation>`); system records keep `flatpak:<id>`.
- **dnf5 dry runs**: the test-mode `dnf remove --setopt=tsflags=test` requires root
  on dnf5; Almari falls back to `dnf remove --assumeno`, which prints the complete
  transaction preview and then aborts with exit code 1. That refusal is accepted as a
  successful preview only when packages were parsed. Protected packages are still
  refused by DNF itself and surface as a failed preview with the explanation.
- **Distrobox container removal** runs `distrobox rm -f <container>` on the host
  (rather than inside the container); exported GUI launchers/wrappers remove only
  the launcher file (with an explicit warning that the app inside the container
  remains), and AppImages/local binaries are moved to the XDG trash with
  `trash-put`/`gio trash` (falling back to `rm --` with a permanent-deletion
  warning).
- **No dry-run** exists for Flatpak, Snap, Nix, Distrobox, AppImage, Cargo, pipx, npm,
  Homebrew, mise, Local bin and Desktop entry removals; the preview shows the exact argv
  and a warning instead.
- **`Other / System` packages** (`is_other`) are hidden by default to keep the main
  list clean; use `--all` (CLI) or the *Other / System* filter (TUI/GUI) to see them.
- **GUI build requirements**: GTK 4.12+ and libadwaita 1.5+. The CLI/TUI/core build
  without either. The release workflow builds on Ubuntu 24.04 (GTK 4.14,
  libadwaita 1.5), so tarballs require glibc 2.39+ and those GTK/libadwaita
  versions; the GUI's shortcut dialog is built from Adwaita 1.5 widgets so no
  newer libadwaita is needed.
- **Update checks and updates** are available for DNF, APT, Pacman, Zypper, APK,
  Flatpak, Snap, Cargo, pipx, npm, Homebrew, mise and Distrobox. Nix, AppImage,
  `~/.local/bin` and standalone desktop entries have no updater view, so they are
  reported without an update badge. Every check is read-only and timeout-bounded;
  a provider whose tool or network is unavailable simply contributes no updates
  plus a warning. On Arch Linux, single-package pacman updates are allowed but
  carry a partial-upgrade warning, and batch updates always run `pacman -Syu`.
- **Self-update** replaces binaries only for user-space installs (for example
  `install.sh` / `~/.local/bin`); rpm, dpkg, pacman and Homebrew installs are never
  overwritten — Almari prints the exact native upgrade command instead. Downloads
  are verified against the release `SHA256SUMS` asset before extraction.
- **Leftover data cleanup** only removes paths Almari recognizes as the app's own
  user data/config directories, only when explicitly enabled, and prefers moving
  them to the XDG Trash (`trash-put`/`gio trash`); a permanent `rm` fallback is
  used only when no trash tool exists and is called out in the result.
- **Packaging manifests**: the `v0.3.0` AUR checksums and Homebrew source archive
  `sha256` are `SKIP` placeholders until the v0.3.0 release is published. Replace
  them with the digests from the release `SHA256SUMS` asset and tag archive.
  Offline builds (Homebrew/Flatpak) still need vendored Cargo crates where noted
  in [`packaging/README.md`](packaging/README.md).
  The Fedora COPR spec builds with
  `cargo build --locked`, so the COPR build environment needs access to the
  crates in `Cargo.lock` (or a vendor tarball).

## Contributing

Contributions are welcome — bug reports, provider fixes, documentation improvements,
and packaging help are all appreciated.

- Read [CONTRIBUTING.md](CONTRIBUTING.md) for development setup, coding guidelines,
  and the pull request checklist.
- Use the [issue templates](https://github.com/Snehishere/Almari/issues/new/choose)
  to report bugs or request features.
- By participating in this project, you agree to follow the
  [Code of Conduct](CODE_OF_CONDUCT.md).

## Security

Please do **not** report security vulnerabilities through public issues. See
[SECURITY.md](SECURITY.md) for the supported versions and the private reporting
process.

## License

Almari is free and open source software, released under the [MIT License](LICENSE).

## Star History

<a href="https://www.star-history.com/?repos=Snehishere%2FAlmari&type=date&legend=top-left">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=Snehishere/Almari&type=date&theme=dark&legend=top-left" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=Snehishere/Almari&type=date&legend=top-left" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=Snehishere/Almari&type=date&legend=top-left" />
 </picture>
</a>
