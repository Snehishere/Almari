# Contributing to Almari

Thanks for your interest in improving Almari! This guide covers how to set up a
development environment, run the test suite, and submit changes.

## Ways to contribute

- **Bug reports** — use the bug report issue form and include the requested details.
- **Feature requests** — open a feature request describing the problem before the solution.
- **Code and documentation** — fix a bug, add a provider, improve packaging, or tighten docs.
- **Testing on other distributions** — live-scan reports from distros other than Fedora are
  especially valuable, since most providers are currently covered only by synthetic fixtures.

## Development setup

### Requirements

- Linux
- Rust **1.92+** (required by `gtk4-rs` 0.11)
- A C compiler and `pkg-config`
- For the GUI only: GTK 4.12+ and libadwaita 1.5+ development packages

```bash
# Fedora
sudo dnf install gcc gcc-c++ pkgconf-pkg-config gtk4-devel libadwaita-devel

# Debian / Ubuntu (24.04+ / Debian 13+)
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev

# Arch / Manjaro
sudo pacman -S --needed base-devel pkgconf gtk4 libadwaita
```

### Build and test

```bash
# Build the whole workspace (GUI, TUI, CLI)
cargo build --workspace

# Build without GTK
cargo build -p almari-cli -p almari-tui

# Run the test suite
cargo test --workspace
```

The core, CLI, and TUI crates build and test without GTK. The GUI crate requires the
GTK/libadwaita development packages listed above.

## Project layout

| Path | Purpose |
| --- | --- |
| `crates/core` | Discovery providers, deduplication, filtering, cache, uninstall planning and verification |
| `crates/cli` | `almari` command-line interface |
| `crates/tui` | `almari-tui` terminal dashboard |
| `crates/gui` | `almari-gui` GNOME application (GTK 4 + libadwaita) |
| `crates/core/tests/fixtures` | Synthetic command-output fixtures used by parser tests |
| `packaging/` | Desktop entry, AppStream metadata, icon, AUR/COPR/Debian/Flatpak/Homebrew recipes, nFPM config |
| `.github/workflows/` | CI and tagged release automation |

## Coding guidelines

- Follow the existing structure and naming in the crate you are editing.
- Run `cargo fmt` and, when available, `cargo clippy --workspace --all-targets` before opening a pull request.
- Keep changes focused. Avoid unrelated refactors in the same pull request.
- Do not commit build artifacts, editor files, or data from your own machine.

### Safety invariants

Almari performs destructive operations, so every change must preserve these guarantees:

- Uninstall commands are prepared and executed as `argv` vectors — **never** through a shell.
- `pkexec` is used only for the single system uninstall command (native package managers and Snap), never for discovery or verification.
- Every frontend shows a dry-run preview (or an explicit warning when none is available) and requires explicit confirmation before removing anything.
- Protected components require typing the exact package ID.
- After a successful uninstall, Almari re-queries only the owning provider to verify removal.

If a change needs to alter one of these behaviors, discuss it in an issue first.

### Provider changes

Most provider coverage lives in unit tests that parse synthetic output:

1. Add or update a fixture under `crates/core/tests/fixtures/`.
2. Add or update the matching parser and scan tests in the provider module.
3. Use synthetic data only — no real usernames, hostnames, package lists, or machine paths.
4. Update the provider table and notes in `README.md` if behavior or commands change.

### Adding a new provider

1. Implement the provider in `crates/core/src/providers/` and follow the pattern of an existing module.
2. Register it in the provider registry and add the corresponding `SourceKind` variant.
3. Add synthetic fixtures and parser/scan tests.
4. Document the provider in `README.md` (supported providers table, discovery notes, limitations).
5. Update `packaging/README.md` if optional runtime dependencies are needed.

### Documentation and packaging

- Update `README.md` and `packaging/README.md` when flags, commands, build requirements, or packaging behavior change.
- Keep all documentation in sync with the code — accurate docs matter more than exhaustive docs.
- Release checksums in `packaging/aur/PKGBUILD` and `packaging/homebrew/almari.rb` are pinned to the published release. Do not bump them manually in unrelated pull requests.

## Commit messages and pull requests

- Use clear, imperative commit messages. Conventional prefixes are preferred:
  `feat:`, `fix:`, `docs:`, `test:`, `refactor:`, `chore:`, optionally scoped
  (for example `fix(uninstall): ...` or `docs(readme): ...`).
- Rebase or merge `main` as needed so your branch is up to date.
- Fill out the pull request template, including how the change was tested.
- Keep each pull request focused on one logical change.
- Make sure CI passes.

## Reporting security issues

Please do **not** report security vulnerabilities through public issues. Follow
[SECURITY.md](SECURITY.md) instead.

## Code of Conduct

This project follows the [Contributor Covenant Code of Conduct](CODE_OF_CONDUCT.md).
By participating, you are expected to uphold it.

## License

By contributing, you agree that your contributions are licensed under the
[MIT License](LICENSE).
