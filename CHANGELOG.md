# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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

[Unreleased]: https://github.com/Snehishere/Almari/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/Snehishere/Almari/releases/tag/v0.1.0
