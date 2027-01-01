# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.3.0] - 2027-01-01

The mise, AppImage and TUI redesign release: Almari adds a new developer-tool
provider, broader AppImage discovery, and a rebuilt terminal dashboard that
shares the GUI's source colors.

### Added

- **mise provider (Issue #9)**: discovers globally configured tools from
  `mise ls --global --installed --json` (falling back to
  `mise ls --installed --json`), skips records marked `installed: false`, prefers
  the active version when several versions are installed, and removes a tool with
  `mise uninstall --all <name>`. Update checks use `mise outdated --global --json`,
  single updates run `mise upgrade <name>` (with a `--dry-run` preview), Update All
  groups tools into `mise upgrade`, and reinstall scripts emit `mise install <id>`.
  The selector accepts `mise`, `mise-en-place` and `rtx`, and `dev` includes mise.
- **AppImage detection (Issue #8)**: scans `~/AppImages` (Gear Lever default),
  `~/Applications` (AppImageLauncher), `~/.local/share/appimages`, `~/.local/bin`
  and top-level `~/Downloads`, plus custom `appimage_dirs` from `config.toml`
  (leading `~/` expanded). Extension matching is case-insensitive
  (`.AppImage`/`.appimage`), symlinks resolving to regular files are followed
  safely, and `.desktop` entries whose `Exec=`/`TryExec=` launches an existing
  `.AppImage` (quoted paths, spaces and `env VAR=val` wrappers handled) are
  attributed to the **AppImage** provider, deduplicated by canonical path while
  preserving display name, description, icon and desktop launcher, and enriched
  with the AppImage binary's file size. Entries pointing at a missing AppImage
  stay flagged as broken/orphaned desktop entries.
- **Redesigned TUI (Superfile-inspired)**: three-pane layout with rounded
  panels (filters sidebar with categories + sources and counts, application list
  with colored source/version columns, update indicators and sizes, inspector),
  a top bar with version, active filter, counts and updates pill, an
  always-visible search bar, a context-aware keycap footer, centered rounded
  modals, and a responsive narrow mode (<100 cols) that collapses the inspector
  into an `Enter`-toggled scrollable Details modal. Navigation stays natural
  (`↑↓` always moves the list, `Tab`/`←→` cycle filters and sources with
  immediate filtering); the sidebar shows a `▼ more` hint when it overflows, the
  Inspector scrolls (wheel / Details modal keys), and mouse click + wheel support
  selects rows and scrolls panes.
- **TUI polish**: source colors derive from the shared `SourceKind::tone()`
  mapping used by the GUI, list rows show only the primary provider label while
  the Details modal notes merged sources, wide Unicode text is measured correctly,
  modals scroll and footers wrap in narrow terminals, and 23 TUI regression tests
  cover the layout across terminal sizes.
- **GUI refinements**: more compact sizing across buttons, rows, cards and
  dialogs; explicit **Copy Uninstall Command** and **Copy Update Command** quick
  actions instead of a single ambiguous copy button; escaped `&` in the
  “User data & config” section title.

### Changed

- `SourceKind::tone()` is the single source of truth for source colors; mise uses
  the purple tone shared with Nix, and the TUI palette mirrors the GUI's Adwaita
  dark colors.
- Developer-toolchain descriptions and docs now include mise (17 providers,
  13 update-aware providers).
- Dependency refresh: sha2 0.11 (with digest hex formatting fixed), plus updated
  GitHub Actions used by the build and release workflows.

### Testing

- 186 core unit tests, 12 provider-parser integration tests over 33 synthetic
  fixtures, 5 CLI tests and 23 TUI tests (including render checks across wide,
  compact and tiny terminals, modal scrolling, footers, overflow hints, mouse
  input and scrolling); the workspace builds with zero warnings.

## [0.2.0] - 2026-12-31

The updates, maintenance and onboarding release: Almari now knows which apps have
updates available, can apply them safely per provider, keeps its own inventory
history, and can update itself.

### Added

- **Update checking** for every provider that supports it: DNF (`dnf check-update`),
  APT (`apt list --upgradable`), Pacman (`pacman -Qu`), Zypper (`zypper list-updates`),
  APK (`apk version -l '<'`), Flatpak (`remote-ls --updates` per installation), Snap
  (`snap refresh --list`), Cargo (`cargo install-update --list`), npm (`npm outdated --json`),
  Homebrew (`brew outdated --json`), pipx (PyPI metadata) and Distrobox containers.
  Checks are read-only with a strict 15 s timeout; apps carry an `UpdateInfo`
  (current → available version, exact update argv, elevation flag).
- **CLI**: `almari updates`, `almari update <uid>`, `almari update --all` (with
  `--dry-run`/`--yes`), global `--updates`, `--pinned`, `--broken` and
  `--sort name|size|date|source` filters, `almari pin` / `almari unpin`,
  `almari snapshot save [--label]` / `almari snapshot list`, `almari diff [snapshot]`,
  `almari export --format json|csv|markdown|script`, `almari changelog`,
  `almari guide`, `almari self-update [--check]`, and `uninstall --purge-data`.
- **TUI**: update badges with available versions, Updates / Pinned / Broken filter
  chips, a dismissible What's New and self-update banner, `u` (update selected),
  `U` (Update All), `p` (pin/unpin), `c` (copy command), `L` (launch), `o` (open data
  folder), `s` (cycle sort), `D` (view diff), `S` (save snapshot), `W` (What's New),
  `?` (Quick Guide), and an opt-in "also remove user data" toggle in the preview.
- **GUI**: first-run Welcome/Quick Guide dialog, one-time What's New dialog, an
  update banner for Almari itself, Check Updates / Update All header buttons, a sort
  dropdown, Updates / Pinned / Orphaned-Broken sidebar categories, per-app update
  banner with Update and Pin actions, quick actions (Launch, Open Data Folder, Copy
  Command), a Preferences dialog, Save Snapshot and View Diff menu items, and an
  uninstall dialog showing the full impact with an unchecked data-cleanup switch.
- **Pinning** (`config.toml`): pinned UIDs are skipped by Update All and shown in a
  dedicated view; pin/unpin works from the CLI, TUI and GUI.
- **Safe auto-update modes** (opt-in): auto-check for app updates on an interval,
  auto-apply for user-space ecosystems only, or including system packages, with
  automatic pre-update snapshots.
- **Almari self-updater**: detects the install method (rpm/dpkg/pacman package,
  Homebrew, or a user-space `~/.local/bin` install), queries the GitHub latest
  release with a 10 s timeout, verifies the downloaded archive against the release
  `SHA256SUMS` before extraction, and atomically replaces user-space binaries or
  prints the exact package-manager upgrade command for system installs.
- **Embedded changelog and What's New**: release notes live in the binary
  (`almari changelog`, the TUI `W` view and the GUI dialog) — no network needed.
- **Quick Guide**: a 4-step onboarding tour (unified list, safe uninstalls, updates
  & pinning, snapshots/diff/export) shown on first run and via `almari guide`.
- **Snapshots & diff**: point-in-time inventory snapshots in the XDG data dir with
  labels, `diff` showing added/removed/upgraded apps, and automatic snapshots before
  auto-updates.
- **Export**: JSON, CSV, grouped Markdown, or an executable POSIX `sh` reinstall
  script (one line per app, shell-quoted, grouped by provider).
- **Uninstall impact**: reverse dependencies and extra packages that would be
  removed are parsed from dry-run output where available, plus leftover user
  data/config path detection with opt-in cleanup that prefers the XDG Trash
  (`trash-put`/`gio trash`) and warns before any permanent deletion.
- **Orphan cleanup**: orphaned `.desktop` entries (missing `Exec` target) and broken
  `~/.local/bin` symlinks are flagged (`--broken`, the Broken views) and cleaned up
  via Trash.
- **Distrobox awareness**: exported apps record their parent container, updates run
  inside the container via `distrobox upgrade <name>`, and quick actions can open a
  shell in the container.
- **Richer metadata**: install dates (rpm/dpkg/pacman), installed sizes, parent
  Distrobox container, data paths, update info and pinning on every `InstalledApp`
  (JSON-compatible with `#[serde(default)]` for older readers).
- **Persistent config and state**: `$XDG_CONFIG_HOME/almari/config.toml` (pins,
  auto-update preferences) and `$XDG_STATE_HOME/almari/state.json` (seen versions,
  tutorial, update-check timestamps).
- **Live snapshot cache schema `v3`** with update metadata; cache files from older
  versions are ignored gracefully.
### Changed

- Cache schema bumped from `v2` to `v3` to carry update metadata.
- The TUI and GUI check for app updates automatically on an interval (default 6 h,
  configurable in Preferences) and can auto-update user-space apps when enabled.

### Security

- Update and self-update commands are built and executed as `argv` vectors without a
  shell; system package updates go through `pkexec` individually, exactly like
  uninstalls.
- Arch Linux batch updates always use `pacman -Syu` — Almari never performs partial
  upgrades (`pacman -Sy <pkg>`), and single-package updates warn about partial
  upgrade risk.
- The self-updater verifies the SHA-256 checksum from the release `SHA256SUMS`
  asset before extracting anything and only replaces user-space binaries; packaged
  installs get the exact native upgrade command instead.
- Leftover user data/config is only removed when explicitly requested, and is moved
  to the XDG Trash when a trash tool is available.

### Testing

- 173 core unit tests, 10 provider-parser integration tests over 10 new synthetic
  fixtures, 5 CLI tests and 5 TUI tests; the workspace builds with zero warnings.

## [0.1.0] - 2026-12-28

First public release of Almari.

### Added

- Core inventory engine covering 16 package sources: DNF, APT, Pacman, Zypper, APK,
  Nix, Flatpak, Snap, AppImage, Distrobox, Cargo, pipx, npm, Homebrew, `~/.local/bin`,
  and standalone XDG `.desktop` entries.
- Parallel, timeout-bounded discovery with per-provider diagnostics and an optional
  snapshot cache in `$XDG_CACHE_HOME/almari`.
- Four-stage deduplication pipeline merging desktop entries with their owning packages,
  plus GUI / CLI / Hybrid / Container classification and hidden system-package filtering.
- Three frontends over the same core engine:
  - `almari-gui` — native GNOME application built with GTK 4 and libadwaita, with source
    badges, live fuzzy search, detail inspector, JSON/CSV export, and keyboard shortcuts.
  - `almari-tui` — keyboard-driven terminal dashboard built with `ratatui`.
  - `almari` — CLI with table and JSON output, filters, provider status, detailed
    `show` view, and a safe `uninstall` flow.
- Safety-first uninstall pipeline: dry-run previews, warnings for large removals and
  source-specific caveats, protected-component detection with typed-name confirmation,
  argv-only command execution, `pkexec` restricted to the single system uninstall
  command, and post-removal verification against the owning provider.
- Universal one-line installer (`install.sh`) and uninstaller (`uninstall.sh`) for
  `x86_64` and `aarch64`, installing binaries, desktop entry, icon, and AppStream metadata.
- Release automation producing `.tar.gz` archives, `.deb` packages, and `.rpm` packages.
- Packaging recipes in `packaging/`: AUR `PKGBUILD`, Fedora COPR spec, Debian packaging
  tree, Flatpak manifest, Homebrew formula, desktop entry, AppStream metadata, and icon.
- Fixture-based test suite: 108 core unit tests and 3 CLI tests using synthetic
  provider output.

### Security

- Uninstall commands are built and executed as `argv` vectors without a shell.
- Elevated execution is scoped to the single system uninstall command; protected
  components require typing the exact package ID before removal.

[Unreleased]: https://github.com/Snehishere/Almari/compare/v0.3.0...HEAD
[0.3.0]: https://github.com/Snehishere/Almari/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/Snehishere/Almari/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/Snehishere/Almari/releases/tag/v0.1.0
