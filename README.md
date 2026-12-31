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
  deduplicates, and safely uninstalls software from <strong>16 package sources</strong>.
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

## Demo

A quick tour of the GUI, TUI, and CLI:

https://github.com/user-attachments/assets/7a2c0bd7-df7c-4a24-b2c8-e34ca8007b28

## Install

### Quick install

Works on every Linux distribution — GUI, TUI, and CLI, with no `sudo` required:

```bash
curl -fsSL https://raw.githubusercontent.com/Snehishere/Almari/main/install.sh | sh
```

The installer detects `x86_64` or `aarch64`, downloads the matching latest release
archive, and installs:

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

| Format | Installation |
| --- | --- |
| **Debian / Ubuntu** | Download the `.deb` from [Releases](https://github.com/Snehishere/Almari/releases/latest) and run `sudo apt install ./almari_*_amd64.deb` (use `_arm64.deb` on ARM64). |
| **Fedora / RHEL** | Download the `.rpm` from [Releases](https://github.com/Snehishere/Almari/releases/latest) and run `sudo dnf install ./almari-*.rpm`. |
| **Release archives** | Prebuilt `almari-x86_64-unknown-linux-gnu.tar.gz` and `almari-aarch64-unknown-linux-gnu.tar.gz` archives are attached to every release. |
| **From source** | See [Building from source](#building-from-source), or run `packaging/install-local.sh target/release`. |
| **Packaging recipes** | AUR `PKGBUILD`, Fedora COPR spec, Debian packaging tree, Flatpak manifest, and Homebrew formula live in [`packaging/`](packaging/README.md). |

### Uninstall

To remove an installation created by `install.sh`:

```bash
curl -fsSL https://raw.githubusercontent.com/Snehishere/Almari/main/uninstall.sh | sh
```

## Frontends

Almari is a Rust workspace that discovers installed GUI and CLI applications across
16 package sources, merges duplicates into a single canonical list, and ships three
frontends over the same core engine:

| Binary | Interface | Description |
| --- | --- | --- |
| `almari-gui` | **GNOME app** (GTK 4 + libadwaita) | Native Adwaita window with real app icons, source badges, sidebar filters, live fuzzy search, detail inspector, dry-run uninstall dialog, typed confirmation for protected components, keyboard shortcuts, and JSON/CSV export. |
| `almari-tui` | **Terminal dashboard** (`ratatui` + `crossterm`) | Keyboard-driven list + detail pane, fuzzy search, filter chips, dry-run preview modal, typed confirmation for protected apps, background scans. |
| `almari` | **CLI** (`clap`) | Human-readable tables and `--json` output, filters, provider status, detailed `show`, and a safe `uninstall` flow with `--dry-run`. |

## Highlights

- **16 providers**: DNF (RPM), APT (DEB), Pacman, Zypper, APK, Nix, Flatpak, Snap,
  AppImage, Distrobox, Cargo, pipx, npm, Homebrew, `~/.local/bin`, and standalone
  XDG `.desktop` entries.
- **Parallel, timeout-bounded discovery** (`rayon`): every subprocess has a strict
  timeout, so a locked package database or hung network mount never freezes a scan.
- **4-stage deduplication**: Flatpak/Snap desktop-entry merge → native executable
  ownership lookup → normalized-name fallback → GUI/CLI/Other classification. Each
  application appears once, wearing all of its sources (e.g. `Flatpak + Desktop entry`).
- **One canonical model**: `InstalledApp`, `AppType { Gui, Cli, Hybrid, Container }`,
  `SourceKind` (16 variants), `UninstallPlan`, `UninstallResult`.
- **Rich details**: versions, descriptions, install locations, icons, source
  provenance, and optional installed sizes reported by Flatpak, shown in the CLI
  `show` view, TUI inspector, and GUI list/detail pane.
- **Safety-first uninstall**: dry-run simulation first, warnings when more than 3
  additional packages would be removed, protected-component detection with
  typed-name confirmation, `pkexec` only for the single system uninstall command
  (argv vectors only — never a shell), source-specific caveat warnings, and
  post-removal verification that re-queries only the owning provider.
- **Fixture-tested parsers**: 108 core unit tests and 3 CLI tests run against
  synthetic fixtures covering every provider output format — no real host data in
  tests.

## Repository layout

```text
almari/
├── Cargo.toml                  # workspace: core, cli, tui, gui
├── install.sh                  # one-line universal installer (GUI + TUI + CLI)
├── uninstall.sh                # removes an install.sh installation
├── .github/
│   ├── workflows/ci.yml        # build + test on pushes and pull requests
│   ├── workflows/release.yml   # tagged releases: tarballs + .deb + .rpm
│   ├── ISSUE_TEMPLATE/         # bug report and feature request forms
│   └── PULL_REQUEST_TEMPLATE.md
├── crates/
│   ├── core/                   # discovery, dedupe, safety and uninstall engine
│   │   ├── src/
│   │   │   ├── lib.rs          # public API: scan_all(), scan_with_cache(), ScanReport
│   │   │   ├── model.rs        # InstalledApp, AppType, SourceKind, UninstallPlan/Result
│   │   │   ├── exec.rs         # CommandRunner trait, SystemRunner, strict timeouts
│   │   │   ├── desktop.rs      # XDG .desktop parser + icon resolver
│   │   │   ├── dedupe.rs       # 4-stage merge pipeline
│   │   │   ├── filter.rs       # shared filter/search/fuzzy logic for all frontends
│   │   │   ├── cache.rs        # optional snapshot cache in XDG_CACHE_HOME
│   │   │   ├── uninstall.rs    # plan builder, protected check, execution + verification
│   │   │   └── providers/      # one module per ecosystem + registry
│   │   └── tests/fixtures/     # 21 synthetic parser fixtures
│   ├── cli/src/main.rs         # `almari`
│   ├── tui/src/main.rs         # `almari-tui`
│   └── gui/
│       ├── assets/             # Almari SVG app icon
│       └── src/{main,view,style}.rs   # `almari-gui`
├── packaging/                  # nFPM, AUR, COPR/RPM, Debian, Flatpak, Homebrew, desktop/AppStream/icon
│   ├── almari.desktop          # XDG desktop entry (Exec=almari-gui)
│   ├── almari.svg              # scalable app icon
│   ├── nfpm.yaml               # .deb / .rpm package definition for CI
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
5. **Verification** — after a successful exit, Almari re-queries only the owning
   provider to confirm the application disappeared, and reports the result.

**Almari never uninstalls anything without an explicit confirmation.** Dry-run previews
(`--dry-run`, the TUI/GUI preview dialogs) never modify the system.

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

almari sources               # provider availability, counts, timing, errors
almari show dnf:bash         # every known field for one application
almari uninstall flatpak:com.rafaelmardojai.Blanket --dry-run
almari uninstall dnf:some-tool            # preview, then y/N confirmation
almari uninstall dnf:bash --confirm-name bash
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
- `--source` and `--type` accept multiple values and apply to `list`, `sources`,
  `show` and `uninstall`.

### TUI

| Key | Action |
| --- | --- |
| `↑`/`k`, `↓`/`j` | Move selection |
| `PgUp`/`PgDn`, `Home`/`End` (`g`/`G`) | Jump |
| `Tab` / `→`/`l`, `Shift-Tab` / `←`/`h` | Next / previous filter chip |
| `1`–`9` | Jump directly to a filter chip (All, GUI, CLI, Hybrid, Flatpak, Native, Dev tools, Distrobox, Other) |
| `/` | Edit live fuzzy search (`Enter`/`Esc` leave editing, `Ctrl+U` clear while editing) |
| `Esc` | Clear the active search |
| `u` or `Delete` | Build dry-run preview and open the confirmation modal |
| `r` or `F5` | Rescan all providers |
| `?` or `F1` | Help & shortcuts |
| `q`, `Ctrl+C` | Quit |
| In preview: `Enter` | Confirm and run (protected apps require typing the package ID first) |
| In preview: `Esc` | Cancel — nothing changes |

The TUI restores the terminal around the uninstall command so `pkexec` password
prompts work normally.

### GUI

A native GNOME (Adwaita) application; dark and light styles follow the system theme.

- **Header bar**: sidebar toggle, window title or search entry, refresh button,
  search toggle, main menu (Rescan, Export as JSON…, Export as CSV…, Keyboard
  Shortcuts, About Almari, Quit).
- **Sidebar**: category filters (All applications, GUI applications, Command-line
  tools, Hybrid, Containers, Other / System) with live counts, then every source
  with records (DNF, Local bin, Desktop entry, Flatpak, …), plus a footer with
  provider count, scan duration, record count and scan time.
- **Application list**: real XDG/Flatpak icons (with category fallbacks and initials),
  name, source badges, type, version and installed size when reported. Single click
  inspects, double-click or `Enter` opens the uninstall preview. Live fuzzy search
  scores matches across names, IDs, descriptions, versions and origins.
- **Detail pane**: identity, badges (including *Protected* when applicable),
  description, every field (package ID, version, installed size, type, origin,
  executable, desktop file, icon, sources, UID), and the planned uninstall command
  (plus dry-run command when the provider supports one) with a copy button.
- **Uninstall dialog**: dry-run preview with status and output, warnings and
  protected-component card, the packages that would be removed (with the target
  marked), the exact planned command, and Cancel / Uninstall buttons. Protected
  components require typing the package ID before the destructive button enables.
- **Export**: writes the current filtered view as JSON or CSV via the native file
  dialog.
- **Toasts**: scan completion, export status, uninstall result.

| Shortcut | Action |
| --- | --- |
| `Ctrl+F` | Focus search |
| `F5` / `Ctrl+R` | Rescan |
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

- `crates/core`: 108 tests, covering every provider parser against 21 synthetic
  fixtures in `crates/core/tests/fixtures/`, scope-aware Flatpak commands, provider
  fallbacks (zypper/pacman dry-run, Flatpak columns, Homebrew leaves, desktop
  overrides), the 4-stage dedupe pipeline with partial ownership data,
  protected-package detection, dry-run planning and source warnings with mock
  command runners, filters/fuzzy search, and cache snapshots with provider reports.
- `crates/cli`: argument parsing and filter-builder tests.

The live scan has been verified on Fedora 45 (dnf5, Flatpak, Distrobox, local
binaries, desktop entries); all other providers are implemented from their
documented command output and covered by fixture tests. Nothing in the committed
tests or fixtures depends on the host's real usernames or installed apps.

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
  Homebrew, Local bin and Desktop entry removals; the preview shows the exact argv
  and a warning instead.
- **`Other / System` packages** (`is_other`) are hidden by default to keep the main
  list clean; use `--all` (CLI) or the *Other / System* filter (TUI/GUI) to see them.
- **GUI build requirements**: GTK 4.12+ and libadwaita 1.5+. The CLI/TUI/core build
  without either. The release workflow builds on Ubuntu 24.04 (GTK 4.14,
  libadwaita 1.5), so tarballs require glibc 2.39+ and those GTK/libadwaita
  versions; the GUI's shortcut dialog is built from Adwaita 1.5 widgets so no
  newer libadwaita is needed.
- **Packaging manifests**: the `v0.1.0` AUR checksums and Homebrew source
  archive `sha256` are pinned to the published release assets/tag. Refresh them
  when releasing a new version. Offline builds (Homebrew/Flatpak) still need
  vendored Cargo crates where noted in
  [`packaging/README.md`](packaging/README.md). The Fedora COPR spec builds with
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
